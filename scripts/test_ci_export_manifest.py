"""Keep Windows export publication/recovery covered by the platform gate."""

from pathlib import Path
import unittest


class WindowsExportManifestGateTests(unittest.TestCase):
    def test_windows_executes_export_manifest_regressions(self):
        workflow = (Path(__file__).resolve().parents[1] / ".github/workflows/ci.yml").read_text()
        platform_job = workflow.split("  platform-build:\n", 1)[1].split("\n  miri:\n", 1)[0]
        self.assertIn("    timeout-minutes: 45\n", platform_job)
        step = "      - name: Verify Windows export manifest publication and recovery\n"
        self.assertIn(step, platform_job)
        body = platform_job.split(step, 1)[1].split("\n      - name:", 1)[0]
        self.assertIn("if: runner.os == 'Windows'", body)
        self.assertIn("cargo test -p float-engine --lib service::export_artifact_provenance_tests -- --test-threads=1", body)
        self.assertNotIn("--ignored", body)
        self.assertNotIn("continue-on-error", body)


if __name__ == "__main__":
    unittest.main()
