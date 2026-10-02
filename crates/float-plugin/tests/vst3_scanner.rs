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
    #[cfg(unix)]
    let temp = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    let fixture = {
        use std::os::unix::fs::PermissionsExt;
        let fixture = temp.path().join("terminated-scanner.sh");
        std::fs::write(&fixture, "#!/bin/sh\nkill -KILL $$\n").unwrap();
        std::fs::set_permissions(&fixture, std::fs::Permissions::from_mode(0o755)).unwrap();
        fixture
    };
    #[cfg(windows)]
    let fixture = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join("System32")
        .join("where.exe");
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
        std::fs::write(&path, format!("#!/bin/sh\n{unix_body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
    #[cfg(windows)]
    {
        let path = directory.join(format!("{name}.cmd"));
        std::fs::write(&path, format!("@echo off\r\n{windows_body}\r\n")).unwrap();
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
