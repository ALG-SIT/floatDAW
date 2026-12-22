"""Regression tests for conservative CI lane selection (stdlib only)."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import ci_changes


class SelectionTests(unittest.TestCase):
    def test_shared_runtime_keeps_all_desktop_lanes(self):
        for path in ('crates/float-runtime/src/session.rs', 'crates/float-runtime/src/bin/float-headless.rs'):
            self.assertEqual(ci_changes.select_lanes([path]), set(ci_changes.ALL_LANES))

    def test_lane_map_and_uncertain_paths(self):
        self.assertEqual(ci_changes.select_lanes(['apps/desktop/src/App.tsx']), {'frontend', 'browser'})
        self.assertEqual(ci_changes.select_lanes(['training/model.py']), {'training', 'rust'})
        self.assertEqual(ci_changes.select_lanes(['crates/float-core/src/lib.rs']),
                         {'rust', 'backend', 'miri'})
        self.assertEqual(ci_changes.select_lanes(['README.md', 'docs/report.md']), set())
        for paths in ([], ['Cargo.lock'], ['training/requirements.txt'], ['crates/float-core/Cargo.toml'], ['training/build.py'],
                      ['scripts/build.sh'], ['.github/workflows/ci.yml'],
                      ['src/deleted.rs'], ['docs/../src.md'], ['/README.md']):
            with self.subTest(paths=paths):
                self.assertEqual(ci_changes.select_lanes(paths), ci_changes.ALL_LANES)

    def test_event_modes(self):
        self.assertEqual(ci_changes.event_mode('pull_request', {'action': 'opened', 'pull_request': {'draft': True}}), 'draft')
        self.assertEqual(ci_changes.event_mode('pull_request', {'action': 'synchronize', 'pull_request': {'draft': True}}), 'draft')
        self.assertEqual(ci_changes.event_mode('pull_request', {'action': 'ready_for_review', 'pull_request': {'draft': False}}), 'full')
        self.assertEqual(ci_changes.event_mode('push', {'ref': 'refs/heads/main'}), 'full')
        self.assertEqual(ci_changes.event_mode('workflow_dispatch', {}), 'full')
        self.assertEqual(ci_changes.event_mode('schedule', {}), 'full')
        with self.assertRaises(ValueError):
            ci_changes.event_mode('repository_dispatch', {})

    def test_frontend_browser_backend_training_and_unknown_lanes(self):
        self.assertEqual(ci_changes.select_lanes(['apps/desktop/src/theme.css']), {'frontend', 'browser'})
        self.assertEqual(ci_changes.select_lanes(['crates/float-engine/src/lib.rs']),
                         {'rust', 'backend', 'miri'})
        self.assertIn('miri', ci_changes.select_lanes(['crates/float-native-bridge/src/lib.rs']))
        self.assertEqual(ci_changes.select_lanes(['training/train.py']), {'training', 'rust'})
        self.assertEqual(ci_changes.select_lanes(['scripts/build.sh']), ci_changes.ALL_LANES)

    def test_platform_lane_is_retired_to_local_checks(self):
        # macOS/Windows run via scripts/local_platform_checks.sh, never as an Actions lane.
        self.assertNotIn('platform', ci_changes.ALL_LANES)
        self.assertNotIn('platform', ci_changes.select_lanes(['crates/float-plugin-sandbox/src/lib.rs']))

    def test_selector_event_matrix_outputs(self):
        cases = [
            ('pull_request', {'action': 'opened', 'pull_request': {'draft': True}}, ['apps/desktop/src/App.tsx'], 'draft', 'browser,frontend'),
            ('pull_request', {'action': 'ready_for_review', 'pull_request': {'draft': False}}, ['crates/float-core/src/lib.rs'], 'full', 'backend,miri,rust'),
            ('push', {'ref': 'refs/heads/main'}, ['training/train.py'], 'full', 'rust,training'),
            ('workflow_dispatch', {}, [], 'full', 'backend,browser,frontend,miri,rust,training'),
            ('schedule', {}, [], 'full', 'backend,browser,frontend,miri,rust,training'),
            ('pull_request', {'pull_request': {'draft': False}}, ['docs/guide.md'], 'full', ''),
            ('pull_request', {'pull_request': {'draft': False}}, ['unknown/tool.cfg'], 'full', 'backend,browser,frontend,miri,rust,training'),
        ]
        for name, event, paths, mode, lanes in cases:
            with self.subTest(event=name, paths=paths), tempfile.TemporaryDirectory() as directory:
                event_path = Path(directory) / 'event.json'; output = Path(directory) / 'output'
                event_path.write_text(json.dumps(event))
                with patch.dict(os.environ, GITHUB_EVENT_NAME=name, GITHUB_EVENT_PATH=str(event_path), GITHUB_OUTPUT=str(output)), \
                     patch('ci_changes.changed_entries', return_value=[('A', [path]) for path in paths]):
                    ci_changes.main()
                values = dict(line.split('=', 1) for line in output.read_text().splitlines())
                self.assertEqual(values['mode'], mode)
                self.assertEqual(values['lanes'], lanes)

    def test_real_git_diff_and_untrusted_diff_fail_closed(self):
        with tempfile.TemporaryDirectory() as directory:
            def git(*args):
                return subprocess.check_output(['git', *args], cwd=directory).decode().strip()
            git('init', '-q')
            path = Path(directory) / 'README.md'
            path.write_text('doc\n')
            git('add', '-A')
            git('-c', 'user.name=CI Test', '-c', 'user.email=ci@example.invalid', 'commit', '-qm', 'base')
            base = git('rev-parse', 'HEAD')
            (Path(directory) / 'src').mkdir()
            (Path(directory) / 'src/a.rs').write_text('code\n')
            git('add', '-A')
            git('-c', 'user.name=CI Test', '-c', 'user.email=ci@example.invalid', 'commit', '-qm', 'code')
            head = git('rev-parse', 'HEAD')
            paths = ci_changes.changed_paths('push', {'before': base, 'after': head}, directory)
            self.assertEqual(ci_changes.select_lanes(paths), ci_changes.ALL_LANES)
            with self.assertRaises((ValueError, subprocess.CalledProcessError)):
                ci_changes.changed_paths('push', {'before': 'a' * 40, 'after': 'b' * 40}, directory)
            target = Path(directory) / 'src/a.rs'; target.unlink()
            git('add', '-A')
            git('-c', 'user.name=CI Test', '-c', 'user.email=ci@example.invalid', 'commit', '-qm', 'delete')
            deleted = git('rev-parse', 'HEAD')
            deletion_entries = ci_changes.changed_entries('push', {'before': head, 'after': deleted}, directory)
            self.assertEqual(deletion_entries[0][0], 'D')
            self.assertEqual(ci_changes.select_lanes(['src/a.rs'], ['D']), ci_changes.ALL_LANES)
            source = Path(directory) / 'src/b.rs'; source.write_text('same payload\n')
            git('add', '-A')
            git('-c', 'user.name=CI Test', '-c', 'user.email=ci@example.invalid', 'commit', '-qm', 'add rename source')
            before_rename = git('rev-parse', 'HEAD')
            destination = Path(directory) / 'docs/b.md'; destination.parent.mkdir(exist_ok=True)
            source.rename(destination)
            git('add', '-A')
            git('-c', 'user.name=CI Test', '-c', 'user.email=ci@example.invalid', 'commit', '-qm', 'rename')
            renamed = git('rev-parse', 'HEAD')
            rename_entries = ci_changes.changed_entries('push', {'before': before_rename, 'after': renamed}, directory)
            self.assertTrue(rename_entries[0][0].startswith('R'))
            self.assertEqual(ci_changes.select_lanes(rename_entries[0][1], [rename_entries[0][0]]), ci_changes.ALL_LANES)

    def test_unavailable_git_objects_preserve_known_draft_mode(self):
        with tempfile.TemporaryDirectory() as directory:
            subprocess.run(['git', 'init', '-q', directory], check=True)
            event = {'action': 'synchronize', 'pull_request': {'draft': True,
                     'base': {'sha': 'a' * 40}, 'head': {'sha': 'b' * 40}}}
            event_path = Path(directory) / 'event.json'
            output = Path(directory) / 'output'
            event_path.write_text(json.dumps(event))
            result = subprocess.run(
                [os.sys.executable, '-B', str(Path(ci_changes.__file__).resolve())],
                cwd=directory, capture_output=True, text=True,
                env={**os.environ, 'GITHUB_EVENT_NAME': 'pull_request',
                     'GITHUB_EVENT_PATH': str(event_path), 'GITHUB_OUTPUT': str(output)},
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            values = dict(line.split('=', 1) for line in output.read_text().splitlines())
            self.assertEqual(values['mode'], 'draft')
            self.assertEqual(set(values['lanes'].split(',')), ci_changes.ALL_LANES)

    def test_safe_docs_are_ignored_in_mixed_diffs_and_all_crates_get_miri(self):
        self.assertEqual(ci_changes.select_lanes(['apps/desktop/src/App.tsx', 'docs/guide.md']),
                         {'frontend', 'browser'})
        self.assertEqual(ci_changes.select_lanes(['crates/float-media/src/lib.rs']),
                         {'rust', 'backend', 'miri'})
        self.assertEqual(ci_changes.select_lanes(['crates/float-persist/src/lib.rs']),
                         {'rust', 'backend', 'miri'})

    def test_legacy_docs_selector_is_conservative(self):
        self.assertTrue(ci_changes.docs_only(['README.md', 'docs/a b\nc.md']))
        self.assertFalse(ci_changes.docs_only(['docs/build.sh']))


if __name__ == '__main__':
    unittest.main()
