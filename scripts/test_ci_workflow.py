"""Deterministic wiring contracts for the CI workflow."""
from pathlib import Path
import re
import unittest


WORKFLOW = (Path(__file__).resolve().parents[1] / '.github/workflows/ci.yml').read_text()


class WorkflowWiringTests(unittest.TestCase):
    def test_required_event_surface_and_stable_gate(self):
        for text in ('ready_for_review', 'converted_to_draft', 'workflow_dispatch:', 'name: CI gate', 'always()', 'cancel-in-progress: true'):
            self.assertIn(text, WORKFLOW)
        self.assertNotIn('paths:', WORKFLOW)

    def test_preflight_dependencies_and_ui_isolation(self):
        self.assertIn('needs: [selector, evidence-lookup, frontend]', WORKFLOW)
        self.assertIn("needs.rust-fmt.result == 'success'", WORKFLOW)
        self.assertIn("needs.rust-clippy.result == 'success'", WORKFLOW)
        self.assertIn("needs.evidence-lookup.result != 'success'", WORKFLOW)
        self.assertIn('needs: [selector, evidence-lookup, rust-clippy]', WORKFLOW)
        ui = re.search(r'(?ms)^  browser-ui:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)', WORKFLOW).group(1)
        self.assertIn('bun run test:ui', ui)
        self.assertNotIn('cargo', ui)

    def test_split_jobs_provision_their_own_runtime_prerequisites(self):
        rust_test = re.search(r'(?ms)^  rust-test:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)', WORKFLOW).group(1)
        self.assertIn('libasound2-dev', rust_test)
        self.assertIn('libwebkit2gtk-4.1-dev', rust_test)
        self.assertIn('actions/setup-python@v6', rust_test)
        self.assertIn('python -m pip install -r training/requirements.txt', rust_test)
        backend = re.search(r'(?ms)^  backend:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)', WORKFLOW).group(1)
        self.assertIn('actions/cache/restore@v4', backend)
        self.assertIn('bun run playwright install --with-deps chromium', backend)
        self.assertIn('bun run playwright install-deps chromium', backend)
        self.assertIn('scripts/ui_layout_check.sh', backend)
        self.assertIn('python3 scripts/deny_unix_sockets.py python3 scripts/verify_http_fallback.py', backend)
        self.assertIn('actions/cache/save@v4', backend)
        self.assertIn("github.ref == 'refs/heads/main'", backend)

    def test_linux_sandbox_steps_inherit_bounded_memlock_in_same_shell(self):
        for job, commands in {
            'rust-test': (
                'cargo test -p float-engine --lib -- --test-threads=1',
                'cargo test -p float-plugin --test vst3_scanner -- --test-threads=1',
                'python3 scripts/ci_test_progress.py cargo test --workspace -- --test-threads=1',
            ),
            'backend': (
                'scripts/plugin_degrade_matrix.sh --work "$RUNNER_TEMP/float-degrade" --keep',
                'scripts/ui_layout_check.sh --work "$RUNNER_TEMP/float-ui-layout" --keep',
            ),
        }.items():
            body = re.search(r'(?ms)^  ' + job + r':\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)', WORKFLOW).group(1)
            for command in commands:
                with self.subTest(job=job, command=command):
                    self.assertIn('run: |\n          sudo prlimit --pid $$ --memlock=268435456:268435456\n          ' + command, body)

    def test_release_checks_extracted_portable_before_upload(self):
        release = (Path(__file__).resolve().parents[1] / '.github/workflows/release.yml').read_text()
        body = re.search(r'(?ms)^  linux-portable:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)', release).group(1)
        self.assertRegex(body, r'for bin in [^;]+float-headless[^;]*; do')
        step = body.split('bash scripts/release-linux.sh', 1)[1].split('uses: actions/upload-artifact', 1)[0]
        self.assertIn('"$RUNNER_TEMP/linux-release/"*.tar.gz', step)
        self.assertIn('tar -xzf "$archive" -C "$portable" --strip-components=1', step)
        self.assertIn('scripts/verify-linux-headless.sh --portable "$portable"', step)
        self.assertIn('debian:13-slim ubuntu:26.04', step)
        self.assertIn('${{ runner.temp }}/portable-no-gtk/**', body)

    def test_release_vst3_uses_runner_memlock_limit(self):
        release = (Path(__file__).resolve().parents[1] / '.github/workflows/release.yml').read_text()
        body = re.search(r'(?ms)^  linux-portable:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)', release).group(1)
        self.assertIn('run: bash scripts/verify-linux-vst3.sh /usr/bin', body)
        self.assertNotRegex(body, r'--memlock|ulimit\s+-[SH]?l')

    def test_rust_tests_build_and_select_same_worktree_plugin_host(self):
        body = re.search(r'(?ms)^  rust-test:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)', WORKFLOW).group(1)
        host = "FLOAT_PLUGIN_HOST: ${{ github.workspace }}/target/debug/float-plugin-host"
        build = 'cargo build --locked -p float-plugin-sandbox --bin float-plugin-host'
        self.assertIn(host, body)
        self.assertNotIn('FLOAT_PLUGIN_HOST_PATH:', body)
        self.assertIn(build, body)
        for command in ('cargo test -p float-engine --lib',
                        'cargo test -p float-plugin --test vst3_scanner',
                        'cargo test --workspace'):
            with self.subTest(command=command):
                self.assertLess(body.index(build), body.index(command))

    def test_rust_workspace_observability_keeps_serial_suite_and_finite_budget(self):
        match = re.search(r'(?ms)^  rust-test:\n(.*?)(?=^  [a-z][a-z-]*:\n|\Z)', WORKFLOW)
        assert match is not None
        body = match.group(1)
        self.assertIn('timeout-minutes: 90', body)
        self.assertIn('python3 scripts/ci_test_progress.py cargo test --workspace -- --test-threads=1', body)

    def test_progress_wrapper_exposes_partial_output_and_propagates_failure(self):
        import subprocess
        import sys
        helper = Path(__file__).resolve().parent / 'ci_test_progress.py'
        code = "import sys,time; print('test running ... ', end='', flush=True); time.sleep(.25); print('failed'); sys.exit(7)"
        result = subprocess.run([sys.executable, str(helper), '--interval', '0.05', sys.executable, '-c', code], capture_output=True, text=True, timeout=5)
        self.assertEqual(result.returncode, 7, result.stderr)
        self.assertIn('[ci-progress] test running ...', result.stdout)
        self.assertIn('failed', result.stdout)

    def test_macos_and_windows_are_verified_locally_not_on_hosted_runners(self):
        # macOS and Windows are checked on local machines to keep CI time down.
        for text in ('macos-', 'windows-', 'platform-build', 'lane_platform', "runner.os == '"):
            with self.subTest(text=text):
                self.assertNotIn(text, WORKFLOW)
        for job, body in re.findall(r'(?ms)^  ([\w-]+):\n(.*?)(?=^  [\w-]+:\n|\Z)', WORKFLOW):
            for runner in re.findall(r'runs-on:\s*(.+)', body):
                if job != 'backend':
                    self.assertEqual(runner.strip(), 'ubuntu-latest', job)

    def test_backend_matches_portable_build_and_checks_both_entry_points(self):
        release = (Path(__file__).resolve().parents[1] / '.github/workflows/release.yml').read_text()
        portable = re.search(r'(?ms)^  linux-portable:\n(.*?)(?=^  [\w-]+:\n|\Z)', release).group(1)
        backend = re.search(r'(?ms)^  backend:\n(.*?)(?=^  [\w-]+:\n|\Z)', WORKFLOW).group(1)
        runner = re.search(r'(?m)^    runs-on: (ubuntu-\d+\.\d+)\s*$', portable).group(1)
        self.assertIn(f'    runs-on: {runner}\n', backend)
        self.assertIn('scripts/verify-linux-headless.sh target/debug', backend)
        self.assertIn('--headless-smoke --expect-runtime float-desktop', backend)
        self.assertIn('scripts/agent_accept.sh --expect-headless', backend)

    def test_workflow_uses_only_github_hosted_runners(self):
        for text in ('CI_HEAVY_RUNNER', 'self-hosted', 'vars.'):
            with self.subTest(text=text):
                self.assertNotIn(text, WORKFLOW)
        for key in re.findall(r'key: (playwright-.+)', WORKFLOW):
            with self.subTest(cache_key=key):
                self.assertIn('${{ runner.arch }}', key)

    def test_dispatch_is_an_unconditional_full_escape_hatch(self):
        self.assertNotIn('force_full:', WORKFLOW)
        self.assertNotIn('CI_FORCE_FULL', WORKFLOW)

    def test_evidence_upload_after_gate_only(self):
        gate = WORKFLOW.split('  gate:\n', 1)[1]
        self.assertIn("name: CI gate", gate)
        self.assertIn("needs: [selector, evidence-lookup", gate)
        self.assertIn('if: ${{ success() && github.event_name == \'pull_request\'', gate)
        self.assertIn('actions/upload-artifact@v4', WORKFLOW)
        self.assertIn('retention-days: 7', WORKFLOW)


if __name__ == '__main__':
    unittest.main()
