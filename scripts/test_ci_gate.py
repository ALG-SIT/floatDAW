"""Expected-versus-result CI aggregate gate tests."""
import json
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import ci_gate


class GateTests(unittest.TestCase):
    def test_failed_or_skipped_required_job_fails(self):
        expected = {'selector', 'frontend', 'browser'}
        for result in ('failure', 'cancelled', 'skipped'):
            with self.subTest(result=result):
                self.assertFalse(ci_gate.evaluate(expected, {'selector': 'success', 'frontend': 'success', 'browser': result}).ok)

    def test_intentionally_unselected_jobs_are_accepted(self):
        verdict = ci_gate.evaluate({'selector', 'frontend'}, {'selector': 'success', 'frontend': 'success', 'rust': 'skipped'})
        self.assertTrue(verdict.ok)

    def test_lane_manifest_includes_prerequisite_jobs(self):
        self.assertTrue({'rust-fmt', 'rust-clippy', 'backend'} <= ci_gate.required_jobs({'backend'}))
        self.assertTrue({'frontend', 'browser-ui'} <= ci_gate.required_jobs({'browser'}))
        self.assertTrue({'rust-test', 'training'} <= ci_gate.required_jobs({'training'}))

    def test_platform_jobs_are_never_required_on_actions(self):
        every = ci_gate.required_jobs({'frontend', 'browser', 'rust', 'backend', 'miri', 'training'})
        self.assertNotIn('platform-build', every)
        with self.assertRaises(KeyError):
            ci_gate.required_jobs({'platform'})

    def test_selector_failure_and_draft_summary(self):
        self.assertFalse(ci_gate.evaluate({'selector'}, {'selector': 'failure'}).ok)
        verdict = ci_gate.evaluate({'selector', 'frontend'}, {'selector': 'success', 'frontend': 'success'}, mode='draft')
        self.assertTrue(verdict.ok)
        self.assertIn('draft', verdict.summary.lower())

    def test_main_reuse_is_only_allowed_for_successful_main_push_lookup(self):
        base = {'CI_LANES': 'frontend', 'CI_MODE': 'full', 'CI_JOB_RESULTS': json.dumps({
            'selector': {'result': 'success'}, 'evidence-lookup': {'result': 'success'}}),
            'CI_REUSE': 'true', 'GITHUB_EVENT_NAME': 'workflow_dispatch',
            'GITHUB_REF': 'refs/heads/main'}
        with patch.dict(os.environ, base), patch('ci_gate.evaluate') as evaluate:
            evaluate.return_value = ci_gate.Verdict(False, 'expected selected work')
            self.assertEqual(ci_gate.main(), 1)
            self.assertIn('frontend', evaluate.call_args.args[0])
        base.update(GITHUB_EVENT_NAME='push', GITHUB_REF='refs/heads/main')
        with patch.dict(os.environ, base), patch('ci_gate.evaluate') as evaluate:
            evaluate.return_value = ci_gate.Verdict(True, 'ok')
            self.assertEqual(ci_gate.main(), 0)
            self.assertEqual(evaluate.call_args.args[0], {'selector', 'evidence-lookup'})

    def test_main_writes_run_bound_exact_job_manifest_for_ready_pr(self):
        with tempfile.TemporaryDirectory() as directory:
            path = str(Path(directory) / 'ci-evidence.json')
            results = {name: {'result': 'success'} for name in
                       ('selector', 'frontend', 'browser-ui')}
            env = {'CI_LANES': 'browser,frontend', 'CI_MODE': 'full',
                   'CI_JOB_RESULTS': json.dumps(results), 'CI_REUSE': 'false',
                   'GITHUB_EVENT_NAME': 'pull_request', 'GITHUB_EVENT_ACTION': 'ready_for_review',
                   'CI_TREE': 'a' * 40, 'CI_POLICY': 'b' * 64, 'CI_DRAFT': 'false',
                   'CI_HEAD_SHA': 'c' * 40, 'GITHUB_REPOSITORY': 'owner/repo',
                   'GITHUB_RUN_ID': '17', 'GITHUB_RUN_ATTEMPT': '2',
                   'CI_EVIDENCE_FILE': path}
            with patch.dict(os.environ, env):
                self.assertEqual(ci_gate.main(), 0)
            value = json.loads(Path(path).read_text())
            self.assertEqual(value['run_id'], 17)
            self.assertEqual(value['run_attempt'], 2)
            self.assertEqual(value['head_sha'], 'c' * 40)
            self.assertEqual(value['jobs'], ['CI gate', 'Frontend build and unit tests',
                                             'Mocked browser UI tests', 'Select required CI lanes'])

    def test_main_fails_selector_and_malformed_manifests(self):
        env = {'CI_LANES': 'frontend', 'CI_MODE': 'full', 'CI_JOB_RESULTS': json.dumps({'selector': {'result': 'failure'}}),
               'CI_REUSE': 'false', 'GITHUB_EVENT_NAME': 'pull_request'}
        with patch.dict(os.environ, env):
            self.assertEqual(ci_gate.main(), 1)
        for lanes, mode in [('frontend,frontend', 'full'), ('bogus', 'full'), ('platform', 'full'),
                            ('frontend', 'unknown')]:
            env.update(CI_LANES=lanes, CI_MODE=mode, CI_JOB_RESULTS='{}')
            with patch.dict(os.environ, env):
                self.assertEqual(ci_gate.main(), 1)

    def test_reuse_requires_successful_evidence_lookup_result(self):
        full_jobs = ci_gate.required_jobs({'frontend'}, 'full')
        self.assertIn('frontend', full_jobs)
        self.assertEqual(ci_gate.expected_jobs({'frontend'}, 'full', {'evidence-lookup': 'success'}, True, 'push'),
                         {'selector', 'evidence-lookup'})
        # A reuse output cannot erase a failed lookup job or the required lane checks.
        self.assertEqual(ci_gate.expected_jobs({'frontend'}, 'full', {'evidence-lookup': 'failure'}, True, 'push'), full_jobs)
        self.assertEqual(ci_gate.expected_jobs({'frontend'}, 'full', {'evidence-lookup': 'success'}, True, 'workflow_dispatch'), full_jobs)
        verdict = ci_gate.evaluate({'selector', 'evidence-lookup'},
                                   {'selector': 'success', 'evidence-lookup': 'failure'})
        self.assertFalse(verdict.ok)


if __name__ == '__main__':
    unittest.main()
