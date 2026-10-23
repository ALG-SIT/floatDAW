"""CI toolchain-selection regression tests (stdlib only)."""
import re
import unittest
from pathlib import Path


class MiriToolchainTests(unittest.TestCase):
    def test_miri_invocation_explicitly_selects_installed_nightly(self):
        workflow = (Path(__file__).resolve().parents[1] / ".github/workflows/ci.yml").read_text()
        job = re.search(r"(?ms)^  miri:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)", workflow)
        self.assertIsNotNone(job, "Miri must remain a required CI job")
        body = job.group(1)
        installed = re.search(r"toolchain: (nightly-[0-9-]+)", body)
        self.assertIsNotNone(installed, "The Miri nightly must be pinned")
        expected = f"cargo +{installed.group(1)} miri test "
        self.assertIn(expected, body, "rust-toolchain.toml overrides the default; invoke the installed Miri nightly explicitly")
        self.assertNotIn("run: cargo miri test ", body)


if __name__ == "__main__":
    unittest.main()
