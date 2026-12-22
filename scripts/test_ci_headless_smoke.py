"""Contracts for the two-binary headless acceptance path."""
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import verify_installed_headless as verify


class SmokeTests(unittest.TestCase):
    def test_smoke_is_opt_in_and_defaults_to_headless(self):
        common = ['--install-root', 'bin', '--output', 'out']
        self.assertFalse(verify.parse_args(common).headless_smoke)
        smoke = verify.parse_args(common + ['--headless-smoke'])
        self.assertTrue(smoke.headless_smoke)
        self.assertEqual(smoke.expect_runtime, 'float-headless')
        old = verify.parse_args(common + ['--headless-smoke', '--expect-runtime', 'float-desktop'])
        self.assertEqual(old.expect_runtime, 'float-desktop')

    def test_wrong_runtime_is_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            expected = Path(tmp) / 'float-headless'
            other = Path(tmp) / 'float-desktop'
            expected.touch()
            other.touch()
            with patch.object(verify, 'process_executable', return_value=other):
                with self.assertRaisesRegex(RuntimeError, 'runtime mismatch'):
                    verify.verify_runtime(123, expected)
                expected.unlink()
                with self.assertRaisesRegex(RuntimeError, 'runtime mismatch'):
                    verify.verify_runtime(123, expected)
