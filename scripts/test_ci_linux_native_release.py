"""Linux release assembly and native-format workflow contracts."""

import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


class NativeAssets(unittest.TestCase):
    def setUp(self):
        work = self.enterContext(tempfile.TemporaryDirectory())
        self.bundle = Path(work) / "bundle"
        self.out = Path(work) / "release"
        self.out.mkdir()
        self.rpm = self.bundle / "rpm/Float DAW-1.0.0-1.x86_64.rpm"
        self.appimage = self.bundle / "appimage/Float DAW_1.0.0_amd64.AppImage"
        for package in (self.rpm, self.appimage):
            package.parent.mkdir(parents=True)
            package.write_bytes(package.name.encode())
        self.appimage.chmod(0o755)

    def collect(self):
        return subprocess.run(
            [
                "bash",
                str(ROOT / "scripts/collect-linux-native.sh"),
                str(self.bundle),
                str(self.out),
            ],
            capture_output=True,
            text=True,
            check=False,
        )

    def test_native_assets_use_release_safe_names_in_verifiable_checksums(self):
        result = self.collect()
        self.assertEqual(result.returncode, 0, result.stderr)
        for package in (self.rpm, self.appimage):
            staged = self.out / package.name.replace(" ", ".")
            self.assertEqual(staged.read_bytes(), package.read_bytes())
            self.assertEqual(staged.stat().st_mode, package.stat().st_mode)
            subprocess.run(
                ["sha256sum", "--check", staged.name + ".sha256"],
                cwd=self.out,
                check=True,
            )

    def test_missing_or_ambiguous_inputs_do_not_stage_an_incomplete_pair(self):
        for ambiguous in (False, True):
            with self.subTest(ambiguous=ambiguous):
                if ambiguous:
                    self.appimage.write_bytes(b"appimage")
                    self.appimage.with_name("stale.AppImage").touch()
                else:
                    self.appimage.unlink()
                result = self.collect()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("exactly one AppImage", result.stderr)
                self.assertEqual(list(self.out.iterdir()), [])


class NativePayload(unittest.TestCase):
    def setUp(self):
        self.prefix = (
            Path(self.enterContext(tempfile.TemporaryDirectory())) / "App Dir/usr"
        )
        self.binaries = self.prefix / "bin"
        self.binaries.mkdir(parents=True)
        for name in (
            "float-desktop",
            "float-headless",
            "floatctl",
            "float-plugin-host",
            "float-vst3-scanner",
            "float-mp3-encoder",
        ):
            path = self.binaries / name
            path.write_text("placeholder for a packaged executable")
            path.chmod(0o755)
        self.resources = self.prefix / "lib/Float DAW"
        for name in (
            "LICENSE",
            "NOTICE",
            "third-party-notices/lucide.txt",
            "third-party/lame/COPYING.LGPLv2.1",
            "third-party/alac/LICENSE-MIT",
            "third-party/alac/LICENSE-APACHE",
            "factory/demos/kaleido/demo.json",
            "factory/instruments/piano_mid.flac",
            "factory/demos/kaleido/stems/Piano.m4a",
        ):
            path = self.resources / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("placeholder for a packaged resource")

    def check(self):
        return subprocess.run(
            [
                "bash",
                str(ROOT / "scripts/verify-linux-native-payload.sh"),
                "--layout",
                str(self.prefix),
            ],
            capture_output=True,
            text=True,
            check=False,
        )

    def test_packaged_layout_requires_executable_helpers_and_nonempty_resources(self):
        result = self.check()
        self.assertEqual(result.returncode, 0, result.stderr)
        scanner = self.binaries / "float-vst3-scanner"
        scanner.chmod(0o644)
        result = self.check()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("float-vst3-scanner", result.stderr)
        scanner.chmod(0o755)
        self.resources.joinpath("factory/instruments/piano_mid.flac").write_bytes(b"")
        result = self.check()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("factory/instruments/piano_mid.flac", result.stderr)


class NativeReleaseWorkflow(unittest.TestCase):
    def test_both_native_formats_are_verified_before_linux_uploads(self):
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        linux = workflow.split("\n  linux-portable:\n", 1)[1]
        checks = linux.split("uses: actions/upload-artifact", 1)[0]
        for command in (
            "bash scripts/prepare-linuxdeploy-plugins.sh",
            "bun run bundle --bundles deb,rpm,appimage",
            "bash scripts/release-linux.sh",
            "bash scripts/collect-linux-native.sh",
            "registry.fedoraproject.org/fedora:44",
            "verify-linux-rpm.sh",
            "verify-linux-appimage.sh",
            "sha256sum --check",
        ):
            self.assertIn(command, checks)
        publish = linux.split("name: Upload to draft release", 1)[1]
        for extension in ("*.deb", "*.tar.gz", "*.rpm", "*.AppImage", "*.sha256"):
            self.assertIn(extension, publish)


if __name__ == "__main__":
    unittest.main()
