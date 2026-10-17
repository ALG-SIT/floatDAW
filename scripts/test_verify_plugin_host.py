import importlib.util
from pathlib import Path
import subprocess
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location(
    "verify_plugin_host", Path(__file__).with_name("verify_plugin_host.py"))
verify_plugin_host = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(verify_plugin_host)


class VerifyPluginHostPresetTests(unittest.TestCase):
    def test_project_save_after_plugin_state_change_uses_restore_timeout(self):
        calls = []

        def call(method, params=None, timeout=verify_plugin_host.DEFAULT_CALL_TIMEOUT_SECONDS):
            calls.append((method, params, timeout))
            return {"saved": True}

        result = verify_plugin_host.save_project_after_plugin_state_change(call)

        self.assertEqual(result, {"saved": True})
        self.assertEqual(calls, [(
            "save_project", None, verify_plugin_host.PLUGIN_STATE_TIMEOUT_SECONDS
        )])

    def test_explicit_preset_id_loads_directly_with_restore_timeout(self):
        calls = []

        def call(method, params=None, timeout=verify_plugin_host.DEFAULT_CALL_TIMEOUT_SECONDS):
            calls.append((method, params, timeout))
            return {"loaded": True}

        search, loaded = verify_plugin_host.load_requested_preset(
            call,
            "instance-1",
            "vst3:class-id",
            23,
            preset_id="preset-outside-first-page",
        )

        self.assertIsNone(search)
        self.assertEqual(loaded, {"loaded": True})
        self.assertEqual(len(calls), 1)
        method, params, timeout = calls[0]
        self.assertEqual(method, "agent_call")
        self.assertEqual(params["method"], "load_plugin_preset")
        self.assertEqual(params["params"]["preset_id"], "preset-outside-first-page")
        self.assertEqual(params["params"]["expected_revision"], 23)
        self.assertEqual(timeout, verify_plugin_host.PLUGIN_STATE_TIMEOUT_SECONDS)
        self.assertGreater(timeout, 90)


class VerifyPluginHostLaunchTests(unittest.TestCase):
    class FakeProcess:
        pid = 1234

        def __init__(self, stdout='', returncode=0, timeout=False):
            self.stdout = stdout
            self.returncode = returncode
            self.timeout = timeout
            self.timeouts = []
            self.killed = False

        def communicate(self, timeout=None):
            self.timeouts.append(timeout)
            if self.timeout and len(self.timeouts) == 1:
                raise subprocess.TimeoutExpired('floatctl launch', timeout)
            return self.stdout, None

        def poll(self):
            return self.returncode if not self.timeout or self.killed else None

        def kill(self):
            self.killed = True
            self.returncode = -9

        def wait(self):
            return self.returncode

    def test_launch_uses_restore_bound_and_records_owned_runtime(self):
        process = self.FakeProcess('{"pid": 9876}')
        with patch.object(verify_plugin_host.subprocess, 'Popen', return_value=process):
            discovery = verify_plugin_host.launch_runtime(['floatctl', 'launch'], {}, None)

        self.assertEqual(process.timeouts, [verify_plugin_host.PLUGIN_STATE_TIMEOUT_SECONDS])
        self.assertEqual(discovery, {'pid': 9876})

    def test_launch_timeout_cleans_runtime_descendants_and_launcher(self):
        process = self.FakeProcess(timeout=True)
        cleaned = []
        with patch.object(verify_plugin_host.subprocess, 'Popen', return_value=process):
            with self.assertRaises(subprocess.TimeoutExpired):
                verify_plugin_host.launch_runtime(
                    ['floatctl', 'launch'], {}, None,
                    cleanup_descendants=lambda pid: cleaned.append(pid),
                )

        self.assertEqual(cleaned, [process.pid])
        self.assertTrue(process.killed)
        self.assertEqual(process.timeouts, [
            verify_plugin_host.PLUGIN_STATE_TIMEOUT_SECONDS, 5
        ])

    def test_launch_failure_cleans_runtime_descendants(self):
        process = self.FakeProcess('{"pid": 9876}', returncode=2)
        cleaned = []
        with patch.object(verify_plugin_host.subprocess, 'Popen', return_value=process):
            with self.assertRaisesRegex(RuntimeError, 'status 2'):
                verify_plugin_host.launch_runtime(
                    ['floatctl', 'launch'], {}, None,
                    cleanup_descendants=lambda pid: cleaned.append(pid),
                )

        self.assertEqual(cleaned, [process.pid, 9876])
        self.assertFalse(process.killed)

    def test_query_lists_then_loads_first_compatible_result(self):
        calls = []

        def call(method, params=None, timeout=verify_plugin_host.DEFAULT_CALL_TIMEOUT_SECONDS):
            calls.append((method, params, timeout))
            if params["method"] == "list_plugin_presets":
                return {"presets": [
                    {"preset_id": "other-plugin", "plugin_id": "vst3:other"},
                    {"preset_id": "first-match", "plugin_id": "VST3:CLASS-ID"},
                ]}
            return {"loaded": True}

        search, _ = verify_plugin_host.load_requested_preset(
            call,
            "instance-2",
            "vst3:class-id",
            42,
            preset_query="warm pad",
        )

        self.assertEqual(len(calls), 2)
        self.assertEqual(calls[0][1]["method"], "list_plugin_presets")
        self.assertEqual(calls[0][1]["params"]["query"], "warm pad")
        self.assertEqual(calls[0][1]["params"]["limit"], 10)
        self.assertEqual(calls[0][2], verify_plugin_host.DEFAULT_CALL_TIMEOUT_SECONDS)
        self.assertEqual(calls[1][1]["params"]["preset_id"], "first-match")
        self.assertEqual(calls[1][2], verify_plugin_host.PLUGIN_STATE_TIMEOUT_SECONDS)
        self.assertEqual(search["presets"][1]["preset_id"], "first-match")

    def test_query_without_compatible_preset_does_not_attempt_load(self):
        calls = []

        def call(method, params=None, timeout=verify_plugin_host.DEFAULT_CALL_TIMEOUT_SECONDS):
            calls.append((method, params, timeout))
            return {"presets": [{"preset_id": "other-plugin", "plugin_id": "vst3:other"}]}

        with self.assertRaisesRegex(RuntimeError, "no existing compatible preset"):
            verify_plugin_host.load_requested_preset(
                call, "instance-3", "vst3:class-id", 5, preset_query="warm"
            )
        self.assertEqual(len(calls), 1)


if __name__ == "__main__":
    unittest.main()
