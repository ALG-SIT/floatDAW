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
from unittest.mock import patch


SCRIPT = Path(__file__).with_name('verify_plugin_instrument_matrix.py')
SPEC = importlib.util.spec_from_file_location('verify_plugin_instrument_matrix', SCRIPT)
matrix = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(matrix)
HOST_SPEC = importlib.util.spec_from_file_location(
    'verify_plugin_host', Path(__file__).with_name('verify_plugin_host.py'))
host = importlib.util.module_from_spec(HOST_SPEC)
HOST_SPEC.loader.exec_module(host)


class MatrixScriptTests(unittest.TestCase):
    @staticmethod
    def _cleanup_child(process):
        if process.poll() is None:
            process.kill()
        process.wait(timeout=2)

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

    def test_unavailable_matrix_rows_fail_while_disabled_rows_are_allowed(self):
        self.assertFalse(matrix.matrix_passed({
            'scan_status': {'phase': 'ready'},
            'summary': {'pass': 1},
            'results': [{'status': 'pass'}, {'status': 'unavailable'}],
        }))
        self.assertTrue(matrix.matrix_passed({
            'scan_status': {'phase': 'ready'},
            'summary': {'pass': 1, 'disabled': 1},
            'results': [{'status': 'pass'}, {'status': 'disabled'}],
        }))

    def test_process_group_zombies_do_not_count_as_live_processes(self):
        with patch.object(matrix.os, 'killpg'), patch.object(
                matrix.subprocess, 'run',
                return_value=subprocess.CompletedProcess(
                    ['ps'], 0, stdout='4242 Z\n', stderr='')):
            self.assertFalse(matrix.process_group_exists(4242))

    def test_process_group_with_a_live_member_still_exists(self):
        with patch.object(matrix.os, 'killpg'), patch.object(
                matrix.subprocess, 'run',
                return_value=subprocess.CompletedProcess(
                    ['ps'], 0, stdout='4242 Z\n4242 S\n', stderr='')):
            self.assertTrue(matrix.process_group_exists(4242))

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

    def test_normal_case_return_cleans_private_process_group_residue(self):
        with tempfile.TemporaryDirectory() as temp:
            pid_path = Path(temp) / 'grandchild.pid'
            child_code = (
                'import os,pathlib,signal,sys,time; '
                'signal.signal(signal.SIGTERM, signal.SIG_IGN); '
                'pathlib.Path(sys.argv[1]).write_text(str(os.getpid())); time.sleep(60)'
            )
            parent_code = '\n'.join([
                'import pathlib, subprocess, sys, time',
                f'subprocess.Popen([sys.executable, "-c", {child_code!r}, sys.argv[1]], '
                'stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)',
                'deadline = time.monotonic() + 5',
                'while not pathlib.Path(sys.argv[1]).exists() and time.monotonic() < deadline:',
                '    time.sleep(0.01)',
            ])
            with self.assertRaisesRegex(RuntimeError, 'left a process'):
                matrix.run_case(
                    [sys.executable, '-c', parent_code, str(pid_path)],
                    env={}, timeout=5, termination_grace=0.2,
                )
            grandchild_pid = int(pid_path.read_text())
            self.assertFalse(matrix.process_is_running(grandchild_pid))

    def test_scan_failure_still_reaps_successfully_launched_runtime(self):
        with tempfile.TemporaryDirectory() as temp:
            ready_path = Path(temp) / 'runtime-ready'
            runtime_code = (
                'import pathlib,signal,sys,time; '
                'signal.signal(signal.SIGTERM, signal.SIG_IGN); '
                'pathlib.Path(sys.argv[1]).write_text("ready"); time.sleep(60)'
            )
            runtime = subprocess.Popen(
                [sys.executable, '-c', runtime_code, str(ready_path)],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            )
            self.addCleanup(self._cleanup_child, runtime)
            deadline = time.monotonic() + 5
            while not ready_path.exists() and time.monotonic() < deadline:
                time.sleep(0.01)
            self.assertTrue(ready_path.exists())

            def command(argv, *, env, timeout):
                if argv[-1] == 'shutdown':
                    return {'acknowledged': True}
                raise RuntimeError('catalog scan failed')

            with patch.object(matrix, 'launch_catalog_runtime',
                              return_value={'pid': runtime.pid}), \
                    patch.object(matrix, 'run', side_effect=command):
                with self.assertRaisesRegex(RuntimeError, 'catalog scan failed'):
                    matrix.run_catalog_scan(
                        'floatctl', Path(temp) / 'scan.floatproj', {}, 3,
                        exit_timeout=0.1, termination_grace=0.1,
                    )

            self.assertFalse(matrix.process_is_running(runtime.pid))
            runtime.wait(timeout=2)

    def test_shutdown_ack_waits_for_slow_runtime_exit_before_reuse(self):
        with tempfile.TemporaryDirectory() as temp:
            ready_path = Path(temp) / 'runtime-ready'
            runtime_code = (
                'import pathlib,signal,sys,time; '
                'signal.signal(signal.SIGTERM, lambda *_: (time.sleep(0.2), sys.exit(0))); '
                'pathlib.Path(sys.argv[1]).write_text("ready"); time.sleep(60)'
            )
            runtime = subprocess.Popen(
                [sys.executable, '-c', runtime_code, str(ready_path)],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            )
            self.addCleanup(self._cleanup_child, runtime)
            deadline = time.monotonic() + 5
            while not ready_path.exists() and time.monotonic() < deadline:
                time.sleep(0.01)
            self.assertTrue(ready_path.exists())

            def acknowledged_shutdown(argv, *, env, timeout):
                os.kill(runtime.pid, signal.SIGTERM)
                return {'acknowledged': True}

            with patch.object(matrix, 'run', side_effect=acknowledged_shutdown):
                matrix.shutdown_catalog_runtime(
                    'floatctl', Path(temp) / 'scan.floatproj', {}, runtime.pid,
                    exit_timeout=1, termination_grace=0.1,
                )

            self.assertFalse(matrix.process_is_running(runtime.pid))
            runtime.wait(timeout=2)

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
