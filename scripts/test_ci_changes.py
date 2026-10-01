"""Regression tests for conservative CI selection (stdlib only)."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import ci_changes


class SelectionTests(unittest.TestCase):
    def test_documentation(self):
        self.assertTrue(ci_changes.docs_only(['README.md', 'docs/report.md', 'docs/a b\nc.md']))

    def test_other_inputs_need_full_ci(self):
        for paths in ([], ['crates/lib.rs'], ['apps/README.md'], ['docs/config.json'],
                      ['docs/build.sh'], ['.github/workflows/ci.yml'], ['Cargo.lock'],
                      ['scripts/ci_changes.py'], ['docs/../src.md'], ['/README.md']):
            with self.subTest(paths=paths):
                self.assertFalse(ci_changes.docs_only(paths))

    def test_failures_and_empty_diff_run_all_gates(self):
        for name, event in [('push', {}), ('workflow_dispatch', {}),
                            ('push', {'before': '0' * 40, 'after': 'a' * 40}),
                            ('push', {'before': 'a' * 40, 'after': 'b' * 40})]:
            with self.subTest(event=event), tempfile.TemporaryDirectory() as directory:
                event_path = Path(directory) / 'event.json'
                output = Path(directory) / 'output'
                event_path.write_text(json.dumps(event))
                with patch.dict(os.environ, GITHUB_EVENT_NAME=name,
                                GITHUB_EVENT_PATH=str(event_path), GITHUB_OUTPUT=str(output)):
                    ci_changes.main()
                self.assertEqual(output.read_text(), 'run_full=true\n')
        with patch('ci_changes.changed_paths', return_value=[]), tempfile.TemporaryDirectory() as directory:
            event_path = Path(directory) / 'event.json'
            event_path.write_text('{}')
            output = Path(directory) / 'output'
            with patch.dict(os.environ, GITHUB_EVENT_NAME='push', GITHUB_EVENT_PATH=str(event_path),
                            GITHUB_OUTPUT=str(output)):
                ci_changes.main()
            self.assertEqual(output.read_text(), 'run_full=true\n')

    def test_selector_writes_docs_only_output(self):
        with tempfile.TemporaryDirectory() as directory:
            event_path = Path(directory) / 'event.json'
            event_path.write_text('{}')
            output = Path(directory) / 'output'
            with patch.dict(os.environ, GITHUB_EVENT_NAME='push', GITHUB_EVENT_PATH=str(event_path),
                            GITHUB_OUTPUT=str(output)), patch('ci_changes.changed_paths',
                                                             return_value=['docs/report.md']):
                ci_changes.main()
            self.assertEqual(output.read_text(), 'run_full=false\n')

    def test_invalid_event_file_runs_full_ci(self):
        for content in ('{', 'null'):
            with tempfile.TemporaryDirectory() as directory:
                event_path = Path(directory) / 'event.json'
                event_path.write_text(content)
                output = Path(directory) / 'output'
                with patch.dict(os.environ, GITHUB_EVENT_NAME='push', GITHUB_EVENT_PATH=str(event_path),
                                GITHUB_OUTPUT=str(output)):
                    ci_changes.main()
                self.assertEqual(output.read_text(), 'run_full=true\n')

    def test_git_rename_deletion_and_pr_merge_base(self):
        with tempfile.TemporaryDirectory() as directory:
            def git(*args):
                return subprocess.check_output(['git', *args], cwd=directory).decode().strip()
            def commit():
                git('add', '-A')
                git('-c', 'user.name=CI Test', '-c', 'user.email=ci@example.invalid',
                    'commit', '-qm', 'fixture')
                return git('rev-parse', 'HEAD')
            git('init', '-q')
            source = Path(directory) / 'code.rs'
            source.write_text('code\n')
            base = commit()
            git('checkout', '-qb', 'feature')
            docs = Path(directory) / 'docs'
            docs.mkdir()
            source.rename(docs / 'moved.md')
            head = commit()
            paths = ci_changes.changed_paths('push', {'before': base, 'after': head}, directory)
            self.assertEqual(set(paths), {'code.rs', 'docs/moved.md'})
            self.assertFalse(ci_changes.docs_only(paths))
            # A later base-branch code change must not masquerade as a PR change.
            git('checkout', '-qb', 'base', base)
            (Path(directory) / 'unrelated.rs').write_text('base branch\n')
            newer_base = commit()
            event = {'pull_request': {'base': {'sha': newer_base}, 'head': {'sha': head}}}
            self.assertEqual(set(ci_changes.changed_paths('pull_request', event, directory)), set(paths))
            git('checkout', '-q', 'feature')
            (docs / 'moved.md').unlink()
            deleted = commit()
            self.assertTrue(ci_changes.docs_only(ci_changes.changed_paths(
                'push', {'before': head, 'after': deleted}, directory)))
            unusual = 'docs/a b\nc.md'
            (Path(directory) / unusual).write_text('documentation\n')
            documented = commit()
            self.assertEqual(ci_changes.changed_paths(
                'push', {'before': deleted, 'after': documented}, directory), [unusual])
            self.assertFalse(ci_changes.docs_only(ci_changes.changed_paths(
                'push', {'before': documented, 'after': documented}, directory)))


if __name__ == '__main__':
    unittest.main()
