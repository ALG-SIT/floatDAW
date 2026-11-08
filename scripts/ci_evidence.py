#!/usr/bin/env python3
"""Read bounded GitHub Actions artifacts and fail closed on evidence uncertainty."""
import hashlib
import io
import json
import os
import re
import sys
from pathlib import Path
from urllib.parse import urlparse
import urllib.request
import zipfile

MAX_RESPONSE = 1_000_000
MAX_CANDIDATES = 20
MAX_ARTIFACT = 1_000_000
MAX_JOBS = 100
KNOWN_LANES = {'frontend', 'browser', 'rust', 'backend', 'miri', 'training'}
JOB_NAMES = {
    'selector': 'Select required CI lanes', 'frontend': 'Frontend build and unit tests',
    'browser-ui': 'Mocked browser UI tests', 'rust-fmt': 'Rust formatting preflight',
    'rust-clippy': 'Rust Clippy prerequisite', 'rust-test': 'Rust workspace tests',
    'training': 'Python training and Rust ONNX contracts', 'backend': 'Headless backend acceptance',
    'miri': 'Miri shared-cell gate', 'gate': 'CI gate',
}
# macOS/Windows checks run locally (scripts/local_platform_checks.sh), not on Actions.
# Evidence from older runs may still list the retired 'platform' lane; it is skipped,
# never trusted, and must not abort the scan of newer candidates.


def policy_fingerprint(root=None):
    root = Path(root or Path(__file__).resolve().parents[1])
    digest = hashlib.sha256()
    names = ['.github/workflows/ci.yml', 'scripts/ci_changes.py', 'scripts/ci_gate.py',
             'scripts/ci_evidence.py', 'AGENTS.md', 'docs/ci_cost_policy.md']
    names.extend(path.relative_to(root).as_posix() for path in sorted((root / 'scripts').glob('test_ci*.py')))
    for name in names:
        data = (root / name).read_bytes()
        digest.update(name.encode() + b'\0' + len(data).to_bytes(8, 'big') + data)
    return digest.hexdigest()


def evidence_matches(value, tree, policy, required_lanes, *, repo=None, head_sha=None,
                     run_id=None, run_attempt=None, jobs=None):
    if (not isinstance(value, dict) or value.get('version') != 2 or type(value.get('version')) is not int
            or value.get('mode') != 'full' or value.get('draft') is not False):
        return False
    source = value.get('head_sha')
    recorded_jobs = value.get('jobs')
    lanes = value.get('lanes')
    return (value.get('tree') == tree and value.get('policy') == policy
            and isinstance(tree, str) and re.fullmatch(r'[0-9a-f]{40}', tree)
            and isinstance(policy, str) and re.fullmatch(r'[0-9a-f]{64}', policy)
            and isinstance(lanes, list) and all(isinstance(x, str) for x in lanes)
            and len(lanes) == len(set(lanes)) and set(lanes) <= KNOWN_LANES
            and set(required_lanes) <= set(lanes)
            and isinstance(value.get('repo'), str) and value.get('repo') == repo
            and isinstance(source, str) and re.fullmatch(r'[0-9a-f]{40}', source) and source == head_sha
            and type(value.get('run_id')) is int and value.get('run_id') == run_id
            and type(value.get('run_attempt')) is int and value.get('run_attempt') == run_attempt
            and isinstance(recorded_jobs, list) and recorded_jobs == jobs)


def _required_names(lanes, mode):
    from ci_gate import required_jobs
    logical = required_jobs(set(lanes), mode)
    names = {JOB_NAMES[job] for job in logical if job in JOB_NAMES}
    return names | {'CI gate'}


def _known_lane_list(lanes):
    return (isinstance(lanes, list) and all(isinstance(lane, str) for lane in lanes)
            and len(lanes) == len(set(lanes)) and set(lanes) <= KNOWN_LANES)


def jobs_satisfy_manifest(jobs, lanes, mode):
    if not _known_lane_list(lanes) or not isinstance(jobs, list) or len(jobs) > MAX_JOBS:
        return False
    conclusions = {}
    for job in jobs:
        if not isinstance(job, dict) or not isinstance(job.get('name'), str):
            return False
        name = job['name']
        if name in conclusions:
            return False
        conclusions[name] = job.get('conclusion')
    required = _required_names(lanes, mode)
    return all(conclusions.get(name) == 'success' for name in required)


def valid_artifact_url(url, api_url, repo, artifact_id):
    expected = f'{api_url.rstrip("/")}/repos/{repo}/actions/artifacts/{artifact_id}/zip'
    return isinstance(url, str) and url == expected and urlparse(url).scheme == 'https'


class SafeRedirectHandler(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        old, new = urlparse(req.full_url), urlparse(newurl)
        if new.scheme != 'https' or not new.hostname:
            raise urllib.error.HTTPError(newurl, code, 'HTTPS redirect required', headers, fp)
        redirected = super().redirect_request(req, fp, code, msg, headers, newurl)
        if redirected is None:
            return None
        if old.scheme != new.scheme or old.hostname != new.hostname or old.port != new.port:
            redirected.remove_header('Authorization')
            redirected.unredirected_hdrs.pop('Authorization', None)
        return redirected


def fetch_bytes(url, token=None):
    headers = {'Accept': 'application/vnd.github+json', 'X-GitHub-Api-Version': '2022-11-28'}
    if token:
        headers['Authorization'] = 'Bearer ' + token
    request = urllib.request.Request(url, headers=headers)
    opener = urllib.request.build_opener(SafeRedirectHandler())
    with opener.open(request, timeout=10) as response:
        length = response.headers.get('Content-Length')
        if length and int(length) > MAX_RESPONSE:
            raise ValueError('GitHub response exceeds limit')
        data = response.read(MAX_RESPONSE + 1)
    if len(data) > MAX_RESPONSE:
        raise ValueError('GitHub API response exceeds limit')
    return data


def fetch_json(url):
    return json.loads(fetch_bytes(url, os.environ.get('GH_TOKEN') or os.environ.get('GITHUB_TOKEN')))


def _artifact_evidence(data):
    if len(data) > MAX_ARTIFACT:
        return None
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        entries = [entry for entry in archive.infolist() if entry.filename == 'ci-evidence.json']
        if len(entries) != 1 or entries[0].file_size > 16_384:
            return None
        return json.loads(archive.read(entries[0]))


def _api_url(value):
    parsed = urlparse(value)
    if parsed.scheme != 'https' or not parsed.netloc or parsed.query or parsed.fragment:
        raise ValueError('invalid GitHub API URL')
    return value.rstrip('/')


def find_reusable_evidence(tree, policy, required_lanes, api_url=None, repo=None, token=None):
    """Trust evidence only after matching its source commit and completed API job attempt."""
    try:
        repo = repo or os.environ['GITHUB_REPOSITORY']
        if not re.fullmatch(r'[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+', repo):
            return False
        api_url = _api_url(api_url or os.environ.get('GITHUB_API_URL', 'https://api.github.com'))
        root = f'{api_url}/repos/{repo}'
        runs = fetch_json(f'{root}/actions/workflows/ci.yml/runs?event=pull_request&status=completed&per_page={MAX_CANDIDATES}')
        candidates = runs.get('workflow_runs', [])
        if not isinstance(candidates, list) or len(candidates) > MAX_CANDIDATES:
            return False
        checked_artifacts = 0
        for run in candidates:
            if not isinstance(run, dict):
                continue
            rid, attempt, head = run.get('id'), run.get('run_attempt'), run.get('head_sha')
            head_repo = run.get('head_repository')
            repository = run.get('repository')
            if (run.get('event') != 'pull_request' or run.get('status') != 'completed'
                    or run.get('conclusion') != 'success' or not isinstance(run.get('path'), str)
                    or run['path'].split('@', 1)[0] != '.github/workflows/ci.yml'
                    or not isinstance(rid, int) or type(rid) is bool or not isinstance(attempt, int) or attempt < 1
                    or not isinstance(head, str) or not re.fullmatch(r'[0-9a-f]{40}', head)
                    or not isinstance(head_repo, dict) or head_repo.get('full_name', '').lower() != repo.lower()
                    or type(head_repo.get('id')) is not int
                    or not isinstance(repository, dict) or repository.get('full_name', '').lower() != repo.lower()
                    or type(repository.get('id')) is not int):
                continue
            commit = fetch_json(f'{root}/commits/{head}')
            tree_obj = commit.get('commit', {}).get('tree', {})
            if not isinstance(tree_obj, dict) or tree_obj.get('sha') != tree:
                continue
            job_data = fetch_json(f'{root}/actions/runs/{rid}/attempts/{attempt}/jobs?per_page={MAX_JOBS}')
            jobs = job_data.get('jobs')
            artifacts_data = fetch_json(f'{root}/actions/runs/{rid}/artifacts?per_page=20')
            artifacts = artifacts_data.get('artifacts', [])
            if not isinstance(artifacts, list) or len(artifacts) > 20:
                continue
            for artifact in artifacts:
                if not isinstance(artifact, dict) or artifact.get('name') != 'ci-validation-evidence' or artifact.get('expired') is True:
                    continue
                checked_artifacts += 1
                if checked_artifacts > MAX_CANDIDATES:
                    return False
                aid = artifact.get('id')
                linkage = artifact.get('workflow_run')
                if (not isinstance(aid, int) or type(aid) is bool or type(artifact.get('expired')) is not bool
                        or artifact.get('expired') is not False or not isinstance(artifact.get('size_in_bytes'), int)
                        or artifact['size_in_bytes'] < 1 or artifact['size_in_bytes'] > MAX_ARTIFACT
                        or not isinstance(linkage, dict)
                        or linkage.get('id') != rid or linkage.get('head_sha') != head
                        or linkage.get('repository_id') != repository['id']
                        or linkage.get('head_repository_id') != head_repo['id']
                        or not valid_artifact_url(artifact.get('archive_download_url'), api_url, repo, aid)):
                    continue
                evidence = _artifact_evidence(fetch_bytes(artifact['archive_download_url'], token or os.environ.get('GH_TOKEN') or os.environ.get('GITHUB_TOKEN')))
                if not isinstance(evidence, dict):
                    continue
                lanes = evidence.get('lanes')
                if (not _known_lane_list(lanes) or evidence.get('jobs') != sorted(_required_names(lanes, 'full'))
                        or not jobs_satisfy_manifest(jobs, lanes, 'full')):
                    continue
                if evidence_matches(evidence, tree, policy, required_lanes, repo=repo, head_sha=head,
                                    run_id=rid, run_attempt=attempt, jobs=evidence.get('jobs')):
                    return True
        return False
    except Exception:
        return False


if __name__ == '__main__':
    if sys.argv[1:] == ['--fingerprint']:
        print(policy_fingerprint())
        raise SystemExit(0)
    lanes = set(filter(None, os.environ.get('CI_LANES', '').split(',')))
    reusable = find_reusable_evidence(os.environ.get('CI_TREE', ''), policy_fingerprint(), lanes)
    with open(os.environ['GITHUB_OUTPUT'], 'a', encoding='utf-8') as output:
        output.write('reuse=' + str(reusable).lower() + '\n')
    print('Reusable successful PR evidence found.' if reusable else 'No trusted exact-tree evidence; run selected validation.')
