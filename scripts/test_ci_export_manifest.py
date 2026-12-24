"""Keep the Windows/macOS platform contracts in the local runner after leaving Actions."""

import os
from pathlib import Path
import platform
import shutil
import subprocess
import unittest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/local_platform_checks.sh"


def _find_bash():
    if os.name == "nt":
        git = shutil.which("git")
        if git:
            try:
                exec_path = subprocess.check_output(
                    [git, "--exec-path"], text=True, timeout=5
                ).strip()
                git_root = Path(exec_path).parents[2]
                candidate = git_root / "bin" / "bash.exe"
                if candidate.is_file():
                    return str(candidate)
            except (OSError, IndexError, subprocess.SubprocessError):
                pass
        program_files_bash = Path(r"C:\Program Files\Git\bin\bash.exe")
        if program_files_bash.is_file():
            return str(program_files_bash)
    return "bash"


class LocalPlatformChecksTests(unittest.TestCase):
    def dry_run(self, *args):
        script_arg = SCRIPT.relative_to(ROOT).as_posix()
        env = dict(os.environ, FLOAT_WINDOWS_HOST="windows-host",
                   FLOAT_WINDOWS_REPO=r"C:\\work\\floatdaw",
                   FLOAT_WINDOWS_WORKTREE=r"C:\\work\\floatdaw-platform-check")
        return subprocess.run([_find_bash(), script_arg, "--dry-run", *args], cwd=ROOT, env=env,
                              capture_output=True, text=True, timeout=30, check=True).stdout

    def test_windows_requires_explicit_host_and_paths(self):
        script_arg = SCRIPT.relative_to(ROOT).as_posix()
        env = {k: v for k, v in os.environ.items() if not k.startswith("FLOAT_WINDOWS_")}
        result = subprocess.run([_find_bash(), script_arg, "--windows-only", "--dry-run"], cwd=ROOT,
                                env=env, capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 2, result.stderr)
        for name in ("FLOAT_WINDOWS_HOST", "FLOAT_WINDOWS_REPO", "FLOAT_WINDOWS_WORKTREE"):
            with self.subTest(name=name):
                self.assertIn(name, result.stderr)

    def test_windows_executes_export_manifest_and_native_regressions(self):
        out = self.dry_run("--windows-only", "--ref", "HEAD")
        sha = subprocess.run(["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True,
                             text=True, check=True).stdout.strip()
        self.assertIn(f"$sha = '{sha}'", out)
        self.assertNotIn("==> macOS", out)
        for command in (
            "cargo check -p float-desktop -p float-runtime -p float-tools -p float-plugin -p float-plugin-sandbox --bins",
            "cargo test -p float-runtime --lib acp::executable::tests::"
            "windows_npm_can_start_in_a_login_terminal -- --exact --ignored --test-threads=1",
            "cargo test -p float-engine --lib service::export_artifact_provenance_tests -- --test-threads=1",
            # External CLAP discovery loads a real library in a child process (ADR-0142).
            "cargo build -p float-self-clap",
            "cargo test -p float-plugin --test clap_scanner -- --test-threads=1",
            "cargo test -p float-clap-host-adapter -- --test-threads=1",
            "cargo test -p float-plugin-sandbox --test clap_child -- --test-threads=1",
        ):
            with self.subTest(command=command):
                self.assertIn("{ " + command + " }", out)
        # Real input injection needs the signed-in desktop session, not the ssh session.
        self.assertIn("Invoke-DesktopStep 'cargo test -p float-plugin-sandbox --lib "
                      "native_editor::windows_computer::tests::"
                      "input_is_local_unicode_capable_and_rejects_foreign_focus -- --exact "
                      "--test-threads=1'", out)
        self.assertIn("/IT /RU", out)
        degrade = ("$env:STEINBERG_VST3_SDK_DIR = 'missing-vst3-sdk-for-degrade-test'\n"
                   "Invoke-Step 'cargo test -p float-vst3 --lib native_callback_degrade_tests::"
                   "native_callbacks_reject_without_sdk_and_preserve_dimensions -- --exact'")
        self.assertIn(degrade, out)
        self.assertNotIn("continue-on-error", out)

    def test_windows_never_overwrites_uncommitted_remote_state(self):
        out = self.dry_run("--windows-only")
        self.assertIn("refusing to touch uncommitted changes", out)
        self.assertIn("worktree add --detach", out)
        self.assertNotIn("reset --hard", out)
        self.assertNotIn("clean -", out)
        self.assertNotIn("stash", out)
        self.assertLess(out.index("status --porcelain"), out.index("checkout --quiet --detach"))

    @unittest.skipUnless(platform.system() == "Darwin", "macOS-only runner path")
    def test_macos_runs_desktop_transport_check(self):
        out = self.dry_run()
        self.assertIn("==> macOS: cargo check -p float-desktop -p float-runtime -p float-tools -p float-plugin "
                      "-p float-plugin-sandbox --bins", out)
        # Linux-only CI cannot run the AppKit fixture, so this script is where it runs.
        self.assertIn("==> macOS: cargo test -p float-plugin-sandbox --test mac_appkit_lifecycle", out)
        self.assertNotIn("windows", out)


if __name__ == "__main__":
    unittest.main()
