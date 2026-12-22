#!/usr/bin/env python3
"""Select independent CI lanes from a trustworthy event diff."""
import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import sys

ALL_LANES = {'frontend', 'browser', 'rust', 'backend', 'miri', 'training'}


def event_mode(event_name, event):
    if event_name in ('workflow_dispatch', 'schedule'):
        return 'full'
    if event_name == 'push':
        return 'full'
    if event_name == 'pull_request':
        pull = event.get('pull_request') or {}
        return 'draft' if pull.get('draft') is True else 'full'
    raise ValueError('unsupported event')


def docs_only(paths):
    return bool(paths) and all(
        path.endswith('.md') and '..' not in PurePosixPath(path).parts
        and not path.startswith('/') and (path.startswith('docs/') or '/' not in path)
        for path in paths
    )


def select_lanes(paths, statuses=None):
    """Return required lane names; unknown paths and structural git changes select all."""
    if not paths or (statuses and any(status.startswith(('R', 'C', 'D', 'T', 'U')) for status in statuses)):
        return set(ALL_LANES)
    if docs_only(paths):
        return set()
    lanes = set()
    for raw in paths:
        path = raw.replace('\\', '/')
        if path.startswith('/') or '..' in PurePosixPath(path).parts:
            return set(ALL_LANES)
        if docs_only([path]):
            continue
        filename = PurePosixPath(path).name
        if (filename in {'Cargo.toml', 'Cargo.lock', 'build.rs', 'package.json', 'package-lock.json',
                         'requirements.txt', 'pyproject.toml', 'setup.py', 'setup.cfg', 'tox.ini',
                         'Dockerfile', 'Makefile', 'CMakeLists.txt', 'justfile'}
                or filename.startswith('build.')
                or filename.endswith(('.lock', '.mk'))):
            return set(ALL_LANES)
        if path.startswith('apps/desktop/src/') or path.startswith('apps/desktop/playwright/'):
            lanes.update(('frontend', 'browser'))
        elif path.startswith('apps/desktop/public/') or path == 'apps/desktop/index.html':
            lanes.update(('frontend', 'browser'))
        elif path.startswith(('apps/desktop/e2e/', 'crates/float-runtime/')):
            return set(ALL_LANES)
        elif path.startswith(('training/', 'apps/ml-worker/')):
            lanes.update(('training', 'rust'))
        elif path.startswith('crates/'):
            lanes.update(('rust', 'backend'))
            lanes.add('miri')
        elif path.startswith('apps/desktop/src-tauri/'):
            return set(ALL_LANES)
        elif path in ('apps/desktop/package.json', 'apps/desktop/package-lock.json'):
            return set(ALL_LANES)
        else:
            # Workflow, build, dependency, tooling, and unfamiliar paths fail closed.
            return set(ALL_LANES)
    return lanes or set(ALL_LANES)


def _valid_sha(sha):
    return isinstance(sha, str) and re.fullmatch(r'[0-9a-fA-F]{40}', sha) and sha != '0' * 40


def changed_entries(event_name, event, cwd=None):
    """Return (status, paths) tuples; deletions and renames remain explicit."""
    if event_name == 'pull_request':
        base, head, separator = event['pull_request']['base']['sha'], event['pull_request']['head']['sha'], '...'
    elif event_name == 'push':
        base, head, separator = event['before'], event['after'], '..'
    else:
        raise ValueError('unsupported event')
    if not _valid_sha(base) or not _valid_sha(head):
        raise ValueError('missing or invalid commit')
    result = subprocess.run(['git', 'diff', '--name-status', '-z', base + separator + head, '--'],
                            cwd=cwd, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    fields = result.stdout.split(b'\0')
    if fields and fields[-1] == b'':
        fields.pop()
    entries = []
    index = 0
    while index < len(fields):
        status = os.fsdecode(fields[index]); index += 1
        count = 2 if status.startswith(('R', 'C')) else 1
        names = [os.fsdecode(p) for p in fields[index:index + count]]
        if len(names) != count:
            raise ValueError('malformed git diff output')
        index += count
        entries.append((status, names))
    return entries


def changed_paths(event_name, event, cwd=None):
    return [path for _, paths in changed_entries(event_name, event, cwd) for path in paths]


def main():
    event_name = os.environ.get('GITHUB_EVENT_NAME', '')
    lanes = set(ALL_LANES)
    mode = 'full'
    try:
        event = json.loads(Path(os.environ['GITHUB_EVENT_PATH']).read_text())
        mode = event_mode(event_name, event)
        if event_name in ('workflow_dispatch', 'schedule'):
            lanes = set(ALL_LANES)
        else:
            entries = changed_entries(event_name, event)
            statuses = [status for status, _ in entries]
            paths = [path for _, group in entries for path in group]
            lanes = select_lanes(paths, statuses)
    except (KeyError, TypeError, ValueError, OSError, AttributeError, subprocess.CalledProcessError):
        print('Could not establish a trustworthy diff; selecting every CI lane.', file=sys.stderr)
        lanes = set(ALL_LANES)
    output = Path(os.environ['GITHUB_OUTPUT'])
    output.write_text('mode=' + mode + '\n' + 'lanes=' + ','.join(sorted(lanes)) + '\n' +
                      ''.join(f'lane_{lane}={str(lane in lanes).lower()}\n' for lane in sorted(ALL_LANES)), encoding='utf-8')
    print('mode=' + mode + ' lanes=' + ','.join(sorted(lanes)))


if __name__ == '__main__':
    main()
