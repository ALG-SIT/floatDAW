#!/usr/bin/env python3
"""Skip expensive CI only when a trustworthy diff contains Markdown docs alone."""
import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import sys


def docs_only(paths):
    """Unknown, empty, nested non-doc and non-Markdown paths need full CI."""
    return bool(paths) and all(
        path.endswith('.md')
        and '..' not in PurePosixPath(path).parts
        and not path.startswith('/')
        and (path.startswith('docs/') or '/' not in path)
        for path in paths
    )


def changed_paths(event_name, event, cwd=None):
    """PRs compare the merge base; pushes include every commit in the push."""
    if event_name == 'pull_request':
        base = event['pull_request']['base']['sha']
        head = event['pull_request']['head']['sha']
        separator = '...'
    elif event_name == 'push':
        base, head = event['before'], event['after']
        separator = '..'
    else:
        raise ValueError('unsupported event')
    for sha in (base, head):
        if not isinstance(sha, str) or not re.fullmatch(r'[0-9a-fA-F]{40}', sha) or sha == '0' * 40:
            raise ValueError('missing or invalid commit')
    result = subprocess.run(
        ['git', 'diff', '--no-renames', '--name-only', '-z', base + separator + head, '--'],
        cwd=cwd, check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )
    return [os.fsdecode(path) for path in result.stdout.split(b'\0') if path]


def main():
    run_full = True
    try:
        event = json.loads(Path(os.environ['GITHUB_EVENT_PATH']).read_text())
        run_full = not docs_only(changed_paths(os.environ['GITHUB_EVENT_NAME'], event))
    except (KeyError, TypeError, ValueError, OSError, subprocess.CalledProcessError):
        print('Could not establish a documentation-only diff; running all CI gates.', file=sys.stderr)
    value = str(run_full).lower()
    print('run_full=' + value)
    with open(os.environ['GITHUB_OUTPUT'], 'a', encoding='utf-8') as output:
        output.write('run_full=' + value + '\n')


if __name__ == '__main__':
    main()
