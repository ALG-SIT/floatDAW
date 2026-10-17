"""Regression tests for the installed plug-in matrix's safety gates."""
import importlib.util
import os
from pathlib import Path
import plistlib
import signal
import subprocess
import sys
import tempfile
import time
import unittest


SCRIPT = Path(__file__).with_name('verify_plugin_instrument_matrix.py')
SPEC = importlib.util.spec_from_file_location('verify_plugin_instrument_matrix', SCRIPT)
matrix = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(matrix)
HOST_SPEC = importlib.util.spec_from_file_location(
    'verify_plugin_host', Path(__file__).with_name('verify_plugin_host.py'))
host = importlib.util.module_from_spec(HOST_SPEC)
HOST_SPEC.loader.exec_module(host)


class MatrixScriptTests(unittest.TestCase):
    def test_select_candidates_excludes_non_external_and_unusable_and_limits_after_filter(self):
        plugins = [
            {'id': 'builtin:inst', 'backend': 'built_in', 'role': 'instrument', 'available': True, 'enabled': True, 'name': 'built-in'},
            {'id': 'vst3:effect', 'backend': 'vst3', 'role': 'effect', 'available': True, 'enabled': True, 'name': 'effect'},
            {'id': 'au:disabled', 'backend': 'au', 'role': 'instrument', 'available': True, 'enabled': False, 'name': 'disabled'},
            {'id': 'vst3:unavailable', 'backend': 'vst3', 'role': 'instrument', 'available': False, 'enabled': True, 'name': 'unavailable'},
            {'id': 'vst3:z', 'backend': 'vst3', 'role': 'instrument', 'available': True, 'enabled': True, 'name': 'Zulu'},
            {'id': 'au:a', 'backend': 'au', 'role': 'instrument', 'available': True, 'enabled': True, 'name': 'Alpha'},
        ]
        eligible, unavailable = matrix.select_candidates(plugins, limit=1)
        self.assertEqual([plugin['id'] for plugin in eligible], ['au:a'])
        self.assertEqual({plugin['id'] for plugin in unavailable}, {'au:disabled', 'vst3:unavailable'})

    def test_matrix_requires_a_completed_catalog_scan_even_when_rows_are_empty_or_pass(self):
        self.assertFalse(matrix.matrix_passed({
            'scan_status': {'phase': 'failed'}, 'summary': {}, 'results': [],
        }))
        self.assertFalse(matrix.matrix_passed({
            'scan_status': {'phase': 'failed'}, 'summary': {'pass': 2},
            'results': [{'status': 'pass'}, {'status': 'pass'}],
        }))
        self.assertFalse(matrix.matrix_passed({
            'scan_status': {'phase': 'scanning'}, 'summary': {}, 'results': [],
        }))
        self.assertTrue(matrix.matrix_passed({
            'scan_status': {'phase': 'ready'}, 'summary': {'pass': 1},
            'results': [{'status': 'pass'}],
        }))

    def test_vendor_does_not_infer_company_from_bundle_identifier(self):
        with tempfile.TemporaryDirectory() as temp:
            bundle = Path(temp) / 'Example.vst3'
            plist = bundle / 'Contents' / 'Info.plist'
            plist.parent.mkdir(parents=True)
            plist.write_bytes(plistlib.dumps({'CFBundleIdentifier': 'com.example.product',
                                              'CFBundleDisplayName': 'Example Product'}))
            self.assertIsNone(matrix.bundle_vendor({'bundle_path': str(bundle)}))
            plist.write_bytes(plistlib.dumps({'manufacturer': 'Example Audio Ltd.',
                                              'CFBundleIdentifier': 'com.example.product'}))
            self.assertEqual(matrix.bundle_vendor({'bundle_path': str(bundle)}), 'Example Audio Ltd.')

    def test_timed_out_case_process_is_terminated(self):
        with self.assertRaises(subprocess.TimeoutExpired):
            matrix.run_case([sys.executable, '-c', 'import time; time.sleep(10)'], env={}, timeout=0.1)

    def test_timed_out_case_kills_term_ignoring_pipe_closed_grandchild(self):
        with tempfile.TemporaryDirectory() as temp:
            pid_path = Path(temp) / 'grandchild.pid'
            child_code = (
                'import os,pathlib,signal,sys,time; '
                'signal.signal(signal.SIGTERM, signal.SIG_IGN); '
                'pathlib.Path(sys.argv[1]).write_text(str(os.getpid())); time.sleep(60)'
            )
            parent_code = '\n'.join([
                'import pathlib, subprocess, sys, time',
                f'child = subprocess.Popen([sys.executable, "-c", {child_code!r}, sys.argv[1]], '
                'stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)',
                'deadline = time.monotonic() + 5',
                'while not pathlib.Path(sys.argv[1]).exists() and time.monotonic() < deadline:',
                '    time.sleep(0.01)',
                'time.sleep(60)',
            ])
            with self.assertRaises(subprocess.TimeoutExpired):
                matrix.run_case(
                    [sys.executable, '-c', parent_code, str(pid_path)],
                    env={}, timeout=1, termination_grace=0.2,
                )

            grandchild_pid = int(pid_path.read_text())
            try:
                deadline = time.monotonic() + 2
                while time.monotonic() < deadline:
                    state = subprocess.run(
                        ['ps', '-o', 'stat=', '-p', str(grandchild_pid)],
                        text=True, capture_output=True, check=False,
                    ).stdout.strip()
                    if not state or state.startswith('Z'):
                        break
                    time.sleep(0.05)
                self.assertTrue(
                    not state or state.startswith('Z'),
                    f'SIGTERM-ignoring grandchild remained alive with state {state!r}',
                )
            finally:
                try:
                    os.kill(grandchild_pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass

    def test_realtime_classification_rejects_silence_and_plugin_underruns(self):
        base = {'non_finite': 0, 'dropped_samples': 0, 'peak': 0.2, 'rms': 0.03,
                'xrun_delta': 0}
        healthy = {'status': 'available', 'underruns': 4}
        passed = host.classify_realtime_capture(dict(base), healthy, dict(healthy))
        self.assertTrue(passed['passed'])
        silent = host.classify_realtime_capture({**base, 'peak': 0.0}, healthy, dict(healthy))
        self.assertFalse(silent['audio_passed'])
        underrun = host.classify_realtime_capture(dict(base), healthy,
                                                   {'status': 'available', 'underruns': 5})
        self.assertTrue(underrun['audio_passed'])
        self.assertFalse(underrun['performance_passed'])
        self.assertFalse(underrun['passed'])


if __name__ == '__main__':
    unittest.main()
