#!/usr/bin/env python3
"""Evaluate required CI jobs and create successful-run evidence."""
from dataclasses import dataclass
import json
import os
from pathlib import Path
import re
import sys


@dataclass(frozen=True)
class Verdict:
    ok: bool
    summary: str


def required_jobs(lanes, mode='full'):
    jobs = {'selector'}
    if mode == 'draft':
        if 'frontend' in lanes:
            jobs.add('frontend')
        if 'rust' in lanes:
            jobs.add('rust-fmt')
        return jobs
    mapping = {'frontend': {'frontend'}, 'browser': {'frontend', 'browser-ui'},
               'rust': {'rust-fmt', 'rust-clippy', 'rust-test'},
               'backend': {'rust-fmt', 'rust-clippy', 'backend'},
               'platform': {'rust-fmt', 'rust-clippy', 'platform-build'},
               'miri': {'rust-fmt', 'rust-clippy', 'miri'},
               'training': {'rust-fmt', 'rust-clippy', 'rust-test', 'training'}}
    for lane in lanes:
        jobs.update(mapping[lane])
    return jobs


def expected_jobs(lanes, mode, results, reuse_output=False, event_name=''):
    if reuse_output and event_name == 'push' and mode == 'full' and results.get('evidence-lookup') == 'success':
        return {'selector', 'evidence-lookup'}
    return required_jobs(lanes, mode)


def evaluate(expected, results, mode='full'):
    missing = sorted(job for job in expected if results.get(job) != 'success')
    if missing:
        return Verdict(False, f"CI gate failed ({mode}): required jobs not successful: {', '.join(missing)}")
    return Verdict(True, f"CI gate passed ({mode}); required jobs: {', '.join(sorted(expected))}")


def main():
    lane_value = os.environ.get('CI_LANES', '')
    raw_lanes = lane_value.split(',') if lane_value else []
    lanes = set(raw_lanes)
    mode = os.environ.get('CI_MODE', 'full')
    results = {name: value.get('result') if isinstance(value, dict) else value
               for name, value in json.loads(os.environ['CI_JOB_RESULTS']).items()}
    event_name = os.environ.get('GITHUB_EVENT_NAME', '')
    reuse = os.environ.get('CI_REUSE') == 'true' and event_name == 'push' and os.environ.get('GITHUB_REF') == 'refs/heads/main'
    known_lanes = {'frontend', 'browser', 'rust', 'backend', 'platform', 'miri', 'training'}
    if mode not in {'full', 'draft'} or not lanes <= known_lanes or len(raw_lanes) != len(lanes):
        print('CI gate rejected an unknown mode or malformed lane manifest.', file=sys.stderr)
        return 1
    expected = expected_jobs(lanes, mode, results, reuse, event_name)
    verdict = evaluate(expected, results, mode)
    print(verdict.summary)
    summary = os.environ.get('GITHUB_STEP_SUMMARY')
    if summary:
        with open(summary, 'a', encoding='utf-8') as stream:
            stream.write('## ' + verdict.summary + '\n')
    if not verdict.ok:
        return 1
    if mode == 'full' and event_name == 'pull_request' and os.environ.get('GITHUB_EVENT_ACTION') != 'converted_to_draft':
        tree, policy = os.environ['CI_TREE'], os.environ['CI_POLICY']
        if not re.fullmatch(r'[0-9a-f]{40}', tree) or not re.fullmatch(r'[0-9a-f]{64}', policy):
            print('CI gate cannot create evidence without a valid tree and policy fingerprint.', file=sys.stderr)
            return 1
        names = {'selector': 'Select required CI lanes', 'frontend': 'Frontend build and unit tests',
                 'browser-ui': 'Mocked browser UI tests', 'rust-fmt': 'Rust formatting preflight',
                 'rust-clippy': 'Rust Clippy prerequisite', 'rust-test': 'Rust workspace tests',
                 'training': 'Python training and Rust ONNX contracts', 'backend': 'Headless backend acceptance',
                 'miri': 'Miri shared-cell gate', 'platform-build': 'Platform build and native contracts'}
        manifest = {names[job] for job in expected if job in names}
        manifest.add('CI gate')
        if 'platform-build' in expected:
            manifest.remove('Platform build and native contracts')
            manifest.update(('Platform build and native contracts (macos-latest)',
                             'Platform build and native contracts (windows-latest)'))
        evidence = {'version': 2, 'tree': tree, 'policy': policy,
                    'lanes': sorted(lanes), 'mode': mode, 'draft': os.environ.get('CI_DRAFT') == 'true',
                    'repo': os.environ['GITHUB_REPOSITORY'], 'head_sha': os.environ['CI_HEAD_SHA'],
                    'run_id': int(os.environ['GITHUB_RUN_ID']), 'run_attempt': int(os.environ['GITHUB_RUN_ATTEMPT']),
                    'jobs': sorted(manifest)}
        Path(os.environ['CI_EVIDENCE_FILE']).write_text(json.dumps(evidence, sort_keys=True) + '\n', encoding='utf-8')
    return 0


if __name__ == '__main__':
    sys.exit(main())
