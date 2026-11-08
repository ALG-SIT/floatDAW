"""Fail-closed exact-tree evidence lookup tests."""
import io
import json
import unittest
import zipfile
from unittest.mock import patch

import ci_evidence


class EvidenceTests(unittest.TestCase):
    def test_policy_fingerprint_is_versioned_policy_material_digest(self):
        self.assertRegex(ci_evidence.policy_fingerprint(), r'^[0-9a-f]{64}$')

    def test_exact_tree_policy_and_required_lanes(self):
        jobs = ['CI gate', 'Select required CI lanes']
        good = {'version': 2, 'tree': 'a' * 40, 'policy': 'b' * 64, 'mode': 'full', 'draft': False,
                'lanes': ['backend', 'browser', 'frontend', 'miri', 'rust', 'training'],
                'repo': 'owner/repo', 'head_sha': 'c' * 40, 'run_id': 7, 'run_attempt': 1, 'jobs': jobs}
        args = dict(repo='owner/repo', head_sha='c' * 40, run_id=7, run_attempt=1, jobs=jobs)
        self.assertTrue(ci_evidence.evidence_matches(good, 'a' * 40, 'b' * 64, {'rust', 'miri'}, **args))
        self.assertFalse(ci_evidence.evidence_matches(good, 'c' * 40, 'b' * 64, {'rust'}, **args))
        self.assertFalse(ci_evidence.evidence_matches(good, 'a' * 40, 'c' * 64, {'rust'}, **args))
        without_backend = dict(good, lanes=['frontend', 'browser', 'rust', 'miri', 'training'])
        self.assertFalse(ci_evidence.evidence_matches(without_backend, 'a' * 40, 'b' * 64, {'backend'}, **args))

    def test_forged_missing_stale_and_oversized_evidence_rejected(self):
        for value in (None, {}, {'version': 0}, {'version': True, 'tree': 'a' * 40, 'policy': 'b' * 64,
                      'mode': 'full', 'draft': False, 'lanes': ['rust']},
                      {'version': 1, 'tree': 'x', 'policy': 'b' * 64, 'lanes': []},
                      {'version': 1, 'tree': 'a' * 40, 'policy': 'b' * 64, 'mode': 'full', 'draft': False, 'lanes': ['bogus'] * 1000}):
            self.assertFalse(ci_evidence.evidence_matches(value, 'a' * 40, 'b' * 64, {'rust'}))

    def test_evidence_is_bound_to_source_run_attempt_and_job_manifest(self):
        value = {'version': 2, 'tree': 'a' * 40, 'policy': 'b' * 64, 'mode': 'full', 'draft': False,
                 'lanes': ['frontend'], 'repo': 'owner/repo', 'head_sha': 'c' * 40,
                 'run_id': 7, 'run_attempt': 2, 'jobs': ['CI gate', 'Frontend build and unit tests', 'Select required CI lanes']}
        self.assertTrue(ci_evidence.evidence_matches(value, 'a' * 40, 'b' * 64, {'frontend'},
                                                      repo='owner/repo', head_sha='c' * 40, run_id=7,
                                                      run_attempt=2, jobs=value['jobs']))
        self.assertFalse(ci_evidence.evidence_matches(value, 'a' * 40, 'b' * 64, {'frontend'},
                                                       repo='owner/repo', head_sha='d' * 40, run_id=7,
                                                       run_attempt=2, jobs=value['jobs']))
        self.assertFalse(ci_evidence.evidence_matches(value, 'a' * 40, 'b' * 64, {'frontend'},
                                                       repo='owner/repo', head_sha='c' * 40, run_id=8,
                                                       run_attempt=2, jobs=value['jobs']))
        self.assertFalse(ci_evidence.evidence_matches(value, 'a' * 40, 'b' * 64, {'frontend'},
                                                       repo='owner/repo', head_sha='c' * 40, run_id=7,
                                                       run_attempt=1, jobs=value['jobs']))

    def test_partial_or_missing_required_api_jobs_reject_candidate(self):
        expected = ['Select required CI lanes', 'CI gate', 'Rust formatting preflight',
                    'Rust Clippy prerequisite', 'Rust workspace tests', 'Miri shared-cell gate']
        jobs = [{'name': name, 'conclusion': 'success'} for name in expected]
        self.assertTrue(ci_evidence.jobs_satisfy_manifest(jobs, ['rust', 'miri'], 'full'))
        self.assertFalse(ci_evidence.jobs_satisfy_manifest(jobs[:-1], ['rust', 'miri'], 'full'))
        jobs[-1] = dict(jobs[-1], conclusion='skipped')
        self.assertFalse(ci_evidence.jobs_satisfy_manifest(jobs, ['rust', 'miri'], 'full'))

    def test_retired_platform_lane_is_rejected_without_raising(self):
        self.assertNotIn('platform', ci_evidence.KNOWN_LANES)
        jobs = [{'name': name, 'conclusion': 'success'} for name in
                ('Select required CI lanes', 'CI gate', 'Platform build and native contracts (macos-latest)')]
        self.assertFalse(ci_evidence.jobs_satisfy_manifest(jobs, ['platform'], 'full'))
        self.assertFalse(ci_evidence.jobs_satisfy_manifest(jobs, ['bogus'], 'full'))
        self.assertFalse(ci_evidence.jobs_satisfy_manifest(jobs, 'rust', 'full'))

    def test_artifact_url_must_match_exact_repo_endpoint(self):
        self.assertTrue(ci_evidence.valid_artifact_url('https://api.github.com/repos/owner/repo/actions/artifacts/9/zip', 'https://api.github.com', 'owner/repo', 9))
        self.assertFalse(ci_evidence.valid_artifact_url('https://api.github.com.evil/repos/owner/repo/actions/artifacts/9/zip', 'https://api.github.com', 'owner/repo', 9))
        self.assertFalse(ci_evidence.valid_artifact_url('https://api.github.com/repos/other/repo/actions/artifacts/9/zip', 'https://api.github.com', 'owner/repo', 9))

    def test_api_lookup_errors_never_reuse(self):
        with patch.object(ci_evidence, 'fetch_json', side_effect=OSError('offline')):
            self.assertFalse(ci_evidence.find_reusable_evidence('a' * 40, 'b' * 64, {'rust'}, repo='owner/repo'))

    def test_pr_json_cannot_override_source_tree_identity(self):
        run = {'event': 'pull_request', 'status': 'completed', 'conclusion': 'success', 'id': 7,
               'run_attempt': 1, 'path': '.github/workflows/ci.yml', 'head_sha': 'c' * 40,
               'repository': {'id': 101, 'full_name': 'owner/repo'},
               'head_repository': {'id': 101, 'full_name': 'owner/repo'}}
        lanes = ['frontend']
        jobs = sorted(ci_evidence._required_names(lanes, 'full'))
        forged = {'version': 2, 'tree': 'a' * 40, 'policy': 'b' * 64, 'mode': 'full', 'draft': False,
                  'lanes': lanes, 'repo': 'owner/repo', 'head_sha': 'c' * 40,
                  'run_id': 7, 'run_attempt': 1, 'jobs': jobs}
        artifact = {'artifacts': [{'id': 9, 'name': 'ci-validation-evidence', 'expired': False,
                    'size_in_bytes': 100, 'archive_download_url':
                    'https://api.github.com/repos/owner/repo/actions/artifacts/9/zip',
                    'workflow_run': {'id': 7, 'head_sha': 'c' * 40,
                                     'repository_id': 101, 'head_repository_id': 101}}]}
        def reply(url):
            if '/workflows/ci.yml/runs?' in url:
                return {'workflow_runs': [run]}
            if '/commits/' in url:
                return {'commit': {'tree': {'sha': 'd' * 40}}}
            if '/attempts/1/jobs?' in url:
                return {'jobs': [{'name': name, 'conclusion': 'success'} for name in jobs]}
            if '/artifacts?' in url:
                return artifact
            raise AssertionError(url)
        with patch.object(ci_evidence, 'fetch_json', side_effect=reply) as fetch, \
             patch.object(ci_evidence, 'fetch_bytes', return_value=b'forged') as download, \
             patch.object(ci_evidence, '_artifact_evidence', return_value=forged):
            self.assertFalse(ci_evidence.find_reusable_evidence('a' * 40, 'b' * 64, {'frontend'}, repo='owner/repo'))
            self.assertEqual(fetch.call_count, 2)
            self.assertIn('/commits/' + 'c' * 40, fetch.call_args_list[1].args[0])
            download.assert_not_called()

    def test_cross_origin_redirect_drops_authorization_and_http_is_rejected(self):
        from urllib.request import Request
        handler = ci_evidence.SafeRedirectHandler()
        request = Request('https://api.github.com/start', headers={'Authorization': 'Bearer test-secret'})
        redirected = handler.redirect_request(request, None, 302, 'Found', {}, 'https://storage.example/file')
        self.assertNotIn('Authorization', redirected.headers)
        self.assertNotIn('Authorization', redirected.unredirected_hdrs)
        with self.assertRaises(Exception):
            handler.redirect_request(request, None, 302, 'Found', {}, 'http://storage.example/file')

    def test_api_accepts_only_fully_bound_successful_attempt(self):
        tree, policy, head = 'a' * 40, 'b' * 64, 'c' * 40
        lanes = ['browser', 'frontend']
        jobs = sorted(ci_evidence._required_names(lanes, 'full'))
        run = {'event': 'pull_request', 'status': 'completed', 'conclusion': 'success', 'id': 17,
               'run_attempt': 3, 'path': '.github/workflows/ci.yml@refs/pull/2/merge',
               'head_sha': head, 'repository': {'id': 101, 'full_name': 'owner/repo'},
               'head_repository': {'id': 101, 'full_name': 'owner/repo'}}
        value = {'version': 2, 'tree': tree, 'policy': policy, 'mode': 'full', 'draft': False,
                 'lanes': lanes, 'repo': 'owner/repo', 'head_sha': head, 'run_id': 17,
                 'run_attempt': 3, 'jobs': jobs}
        archive = io.BytesIO()
        with zipfile.ZipFile(archive, 'w') as zipped:
            zipped.writestr('ci-evidence.json', json.dumps(value))
        def reply(url):
            if '/workflows/ci.yml/runs?' in url:
                return {'workflow_runs': [run]}
            if '/commits/' in url:
                return {'commit': {'tree': {'sha': tree}}}
            if '/attempts/3/jobs?' in url:
                return {'jobs': [{'name': name, 'conclusion': 'success'} for name in jobs]}
            if '/artifacts?' in url:
                return {'artifacts': [{'id': 99, 'name': 'ci-validation-evidence', 'expired': False,
                        'size_in_bytes': len(archive.getvalue()),
                        'archive_download_url': 'https://api.github.com/repos/owner/repo/actions/artifacts/99/zip',
                        'workflow_run': {'id': 17, 'head_sha': head,
                                         'repository_id': 101, 'head_repository_id': 101}}]}
            raise AssertionError(url)
        with patch.object(ci_evidence, 'fetch_json', side_effect=reply), \
             patch.object(ci_evidence, 'fetch_bytes', return_value=archive.getvalue()):
            self.assertTrue(ci_evidence.find_reusable_evidence(tree, policy, {'frontend'}, repo='owner/repo'))

    def test_legacy_platform_evidence_does_not_abort_scan_of_newer_runs(self):
        """Old artifacts listing the retired platform lane are skipped; a later PR run without it is reused."""
        tree, policy, head = 'a' * 40, 'b' * 64, 'c' * 40
        new_lanes = ['backend', 'miri', 'rust']
        new_jobs = sorted(ci_evidence._required_names(new_lanes, 'full'))
        legacy_jobs = sorted(new_jobs + ['Platform build and native contracts (macos-latest)',
                                         'Platform build and native contracts (windows-latest)'])
        def run(rid):
            return {'event': 'pull_request', 'status': 'completed', 'conclusion': 'success', 'id': rid,
                    'run_attempt': 1, 'path': '.github/workflows/ci.yml', 'head_sha': head,
                    'repository': {'id': 101, 'full_name': 'owner/repo'},
                    'head_repository': {'id': 101, 'full_name': 'owner/repo'}}
        def evidence(rid, lanes, jobs):
            return {'version': 2, 'tree': tree, 'policy': policy, 'mode': 'full', 'draft': False,
                    'lanes': lanes, 'repo': 'owner/repo', 'head_sha': head, 'run_id': rid,
                    'run_attempt': 1, 'jobs': jobs}
        bodies = {}
        for rid, value in ((1, evidence(1, new_lanes + ['platform'], legacy_jobs)),
                           (2, evidence(2, new_lanes, new_jobs))):
            archive = io.BytesIO()
            with zipfile.ZipFile(archive, 'w') as zipped:
                zipped.writestr('ci-evidence.json', json.dumps(value))
            bodies[rid] = archive.getvalue()
        def reply(url):
            if '/workflows/ci.yml/runs?' in url:
                return {'workflow_runs': [run(1), run(2)]}
            if '/commits/' in url:
                return {'commit': {'tree': {'sha': tree}}}
            rid = int(url.split('/runs/')[1].split('/')[0])
            if '/attempts/1/jobs?' in url:
                names = legacy_jobs if rid == 1 else new_jobs
                return {'jobs': [{'name': name, 'conclusion': 'success'} for name in names]}
            if '/artifacts?' in url:
                return {'artifacts': [{'id': 50 + rid, 'name': 'ci-validation-evidence', 'expired': False,
                        'size_in_bytes': len(bodies[rid]),
                        'archive_download_url': f'https://api.github.com/repos/owner/repo/actions/artifacts/{50 + rid}/zip',
                        'workflow_run': {'id': rid, 'head_sha': head,
                                         'repository_id': 101, 'head_repository_id': 101}}]}
            raise AssertionError(url)
        def download(url, token=None):
            return bodies[int(url.rsplit('/', 2)[-2]) - 50]
        with patch.object(ci_evidence, 'fetch_json', side_effect=reply), \
             patch.object(ci_evidence, 'fetch_bytes', side_effect=download) as fetched:
            self.assertTrue(ci_evidence.find_reusable_evidence(tree, policy, {'rust', 'backend', 'miri'},
                                                               repo='owner/repo'))
            self.assertEqual(fetched.call_count, 2)
        with patch.object(ci_evidence, 'fetch_json', side_effect=reply), \
             patch.object(ci_evidence, 'fetch_bytes', side_effect=lambda url, token=None: bodies[1]):
            self.assertFalse(ci_evidence.find_reusable_evidence(tree, policy, {'rust'}, repo='owner/repo'))

    def test_artifact_download_candidates_are_bounded(self):
        runs = {'workflow_runs': [
            {'event': 'pull_request', 'status': 'completed', 'conclusion': 'success', 'id': index,
             'run_attempt': 1, 'path': '.github/workflows/ci.yml', 'head_sha': 'c' * 40,
             'repository': {'id': 101, 'full_name': 'owner/repo'},
             'head_repository': {'id': 101, 'full_name': 'owner/repo'}} for index in range(1, 3)]}
        jobs = {'jobs': [{'name': name, 'conclusion': 'success'} for name in
                         ('Select required CI lanes', 'Frontend build and unit tests',
                          'Mocked browser UI tests', 'CI gate')]}
        def reply(url):
            if '/workflows/ci.yml/runs?' in url:
                return runs
            if '/commits/' in url:
                return {'commit': {'tree': {'sha': 'a' * 40}}}
            if '/attempts/1/jobs?' in url:
                return jobs
            run_id = int(url.split('/runs/')[1].split('/')[0])
            if '/artifacts?' in url:
                artifacts = [{'id': aid, 'name': 'ci-validation-evidence', 'expired': False,
                              'size_in_bytes': 500, 'archive_download_url':
                              f'https://api.github.com/repos/owner/repo/actions/artifacts/{aid}/zip',
                              'workflow_run': {'id': run_id, 'head_sha': 'c' * 40,
                                               'repository_id': 101, 'head_repository_id': 101}}
                             for aid in range(1, 12)]
                return {'artifacts': artifacts}
            raise AssertionError(url)
        with patch.object(ci_evidence, 'fetch_json', side_effect=reply), \
             patch.object(ci_evidence, 'fetch_bytes', return_value=b'archive') as download, \
             patch.object(ci_evidence, '_artifact_evidence', return_value=None):
            self.assertFalse(ci_evidence.find_reusable_evidence('a' * 40, 'b' * 64, {'frontend'}, repo='owner/repo'))
            self.assertEqual(download.call_count, ci_evidence.MAX_CANDIDATES)



if __name__ == '__main__':
    unittest.main()
