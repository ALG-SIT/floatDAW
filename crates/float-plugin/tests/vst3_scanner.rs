//! Isolated VST3 scanner IPC and crash-containment tests.

use std::path::{Path, PathBuf};
use std::time::Duration;

use float_plugin::scan_vst3_isolated_with_timeout;
use float_plugin::{Vst3ScanError, scan_vst3_isolated};

fn scanner() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_float-vst3-scanner"))
}

#[test]
fn isolated_scanner_rejects_unloadable_candidates_instead_of_claiming_availability() {
    let error = scan_vst3_isolated(scanner(), &[PathBuf::from("/tmp/Float EQ.vst3")]).unwrap_err();
    assert!(matches!(error, Vst3ScanError::Rejected));
}

#[test]
fn scanner_crash_is_contained_to_child_process() {
    // Exercise process isolation without a filename-triggered abort backdoor in
    // the production scanner or macOS's disruptive crash-report dialog.
    let temp = tempfile::tempdir().unwrap();
    let fixture = fake_scanner(
        temp.path(),
        "terminated-scanner",
        "kill -KILL $$",
        "exit /b 7",
    );
    let error = scan_vst3_isolated(&fixture, &[]).unwrap_err();
    assert!(matches!(error, Vst3ScanError::Crashed));
}

#[test]
fn scanner_does_not_abort_based_on_a_candidate_filename() {
    let error =
        scan_vst3_isolated(scanner(), &[PathBuf::from("/tmp/crash-fixture.vst3")]).unwrap_err();
    assert!(matches!(error, Vst3ScanError::Rejected));
}

fn fake_scanner(directory: &Path, name: &str, unix_body: &str, windows_body: &str) -> PathBuf {
    #[cfg(unix)]
    let _ = windows_body;
    #[cfg(windows)]
    let _ = unix_body;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = directory.join(format!("{name}.sh"));
        // Match the real scanner protocol: consume the request before responding or exiting.
        // Otherwise a fast fixture can close stdin before the parent writes its request.
        std::fs::write(&path, format!("#!/bin/sh\ncat >/dev/null\n{unix_body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
    #[cfg(windows)]
    {
        let path = directory.join(format!("{name}.cmd"));
        std::fs::write(
            &path,
            format!("@echo off\r\nset /p FLOAT_SCANNER_REQUEST=\r\n{windows_body}\r\n"),
        )
        .unwrap();
        path
    }
}

#[test]
fn fake_scanner_timeout_and_oversize_output_are_bounded() {
    let temp = tempfile::tempdir().unwrap();
    let hang = fake_scanner(
        temp.path(),
        "hang",
        "cat >/dev/null\n(sleep 2) &\nsleep 2",
        "start \"\" /b powershell.exe -NoProfile -Command \"Start-Sleep -Seconds 2\"\r\npowershell.exe -NoProfile -Command \"Start-Sleep -Seconds 2\"",
    );
    let started = std::time::Instant::now();
    let error = scan_vst3_isolated_with_timeout(&hang, &[], Duration::from_millis(25)).unwrap_err();
    assert!(matches!(error, Vst3ScanError::TimedOut));
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "scanner descendants retained stdout beyond deadline"
    );

    let oversized = fake_scanner(
        temp.path(),
        "oversized",
        "python3 -c 'import sys; sys.stdin.read(); sys.stdout.write(\"x\" * 4194305)'",
        "powershell.exe -NoProfile -Command \"$null=[Console]::In.ReadToEnd(); [Console]::Out.Write('x' * 4194305)\"",
    );
    let error =
        scan_vst3_isolated_with_timeout(&oversized, &[], Duration::from_secs(5)).unwrap_err();
    assert!(matches!(error, Vst3ScanError::OutputTooLarge), "{error:?}");
}

#[cfg(unix)]
#[test]
fn full_five_second_timeout_terminates_and_reaps_owned_scanner_pid() {
    let temp = tempfile::tempdir().unwrap();
    let pid_file = temp.path().join("scanner.pid");
    let hang = fake_scanner(
        temp.path(),
        "owned-five-second-hang",
        &format!("printf '%s' $$ > '{}'\nsleep 30", pid_file.display()),
        "",
    );
    let error = scan_vst3_isolated_with_timeout(&hang, &[], Duration::from_secs(5)).unwrap_err();
    assert!(matches!(error, Vst3ScanError::TimedOut));
    let pid = std::fs::read_to_string(pid_file).unwrap();
    let alive = std::process::Command::new("kill")
        .args(["-0", pid.trim()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(!alive.success(), "owned scanner {pid} was not reaped");
}

#[test]
fn complete_json_survives_post_response_nonzero_exit_but_malformed_output_does_not() {
    let temp = tempfile::tempdir().unwrap();
    let complete = fake_scanner(
        temp.path(),
        "complete-then-fail",
        "printf '%s' '{\"plugins\":[],\"failures\":[]}'\nexit 7",
        "echo {\"plugins\":[],\"failures\":[]}\r\nexit /b 7",
    );
    assert_eq!(
        scan_vst3_isolated_with_timeout(&complete, &[], Duration::from_secs(2)).unwrap(),
        Vec::new()
    );

    let malformed = fake_scanner(
        temp.path(),
        "partial-then-fail",
        "printf '{'\nexit 7",
        "echo {\r\nexit /b 7",
    );
    let error =
        scan_vst3_isolated_with_timeout(&malformed, &[], Duration::from_secs(2)).unwrap_err();
    assert!(matches!(error, Vst3ScanError::Crashed), "{error:?}");
}

#[test]
fn scanner_stderr_is_drained_without_becoming_protocol_output() {
    let temp = tempfile::tempdir().unwrap();
    let noisy = fake_scanner(
        temp.path(),
        "noisy",
        "python3 -c 'import sys; sys.stderr.write(\"s\" * 1048576); sys.stdout.write(\"{\\\"plugins\\\":[],\\\"failures\\\":[]}\")'",
        "powershell.exe -NoProfile -Command \"[Console]::Error.Write('s' * 1048576); [Console]::Out.Write('{\\\"plugins\\\":[],\\\"failures\\\":[]}')\"",
    );
    assert_eq!(
        scan_vst3_isolated_with_timeout(&noisy, &[], Duration::from_secs(5)).unwrap(),
        Vec::new()
    );
}

/// A vendor can log during module entry and register a broken static destructor.
/// Neither may corrupt the scanner's JSON protocol after its work is complete.
#[cfg(target_os = "macos")]
#[test]
fn native_vendor_stdout_and_exit_handlers_do_not_corrupt_scanner_response() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let temp = tempfile::tempdir().unwrap();
    let bundle = temp.path().join("Noisy.vst3");
    let contents = bundle.join("Contents");
    std::fs::create_dir_all(contents.join("MacOS")).unwrap();
    std::fs::write(contents.join("Info.plist"), r#"<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleExecutable</key><string>Noisy</string><key>CFBundleIdentifier</key><string>dev.floatdaw.noisy-scanner-fixture</string><key>CFBundlePackageType</key><string>BNDL</string></dict></plist>"#).unwrap();
    let source = temp.path().join("noisy.c");
    std::fs::write(
        &source,
        r#"
#include <stdio.h>
#include <stdlib.h>
#include <stdbool.h>
static void broken_vendor_exit(void) { abort(); }
bool bundleEntry(void *bundle) {
    (void)bundle;
    puts("VENDOR_STDOUT_NOISE");
    fflush(stdout);
    atexit(broken_vendor_exit);
    return getenv("FLOAT_FIXTURE_REJECT_ENTRY") == NULL;
}
bool bundleExit(void) {
    if (getenv("FLOAT_FIXTURE_REJECT_ENTRY")) abort();
    puts("VENDOR_BUNDLE_EXIT");
    fflush(stdout);
    return true;
}
void *GetPluginFactory(void) { return NULL; }
"#,
    )
    .unwrap();
    let compiled = Command::new("clang")
        .args(["-dynamiclib", "-o"])
        .arg(contents.join("MacOS/Noisy"))
        .arg(source)
        .output()
        .unwrap();
    assert!(
        compiled.status.success(),
        "{}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    for reject_entry in [false, true] {
        let mut command = Command::new(scanner());
        if reject_entry {
            command.env("FLOAT_FIXTURE_REJECT_ENTRY", "1");
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(&serde_json::json!({"paths": [bundle]})).unwrap())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "scanner ran vendor exit handler: {:?}",
            output.status
        );
        let response: serde_json::Value = serde_json::from_slice(&output.stdout)
            .expect("vendor logging contaminated the scanner response");
        assert_eq!(response["plugins"], serde_json::json!([]));
        assert_eq!(response["failures"].as_array().unwrap().len(), 1);
        // SDK-less CI verifies rejection. A compiled bridge must enter the
        // fixture and pair cleanup only when bundleEntry succeeded.
        if float_vst3::sdk_bridge_available() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains("VENDOR_STDOUT_NOISE"));
            assert_eq!(stderr.contains("VENDOR_BUNDLE_EXIT"), !reject_entry);
        }
    }
}

#[test]
fn scanner_reports_capabilities_without_loading_a_plugin() {
    let output = std::process::Command::new(scanner())
        .arg("--capabilities")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success());
    let response: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(response["schema_version"], 1);
    assert_eq!(
        response["vst3_sdk_bridge"],
        float_vst3::sdk_bridge_available()
    );
}
