//! Isolated VST3 scanner IPC and crash-containment tests.

use std::path::{Path, PathBuf};

#[cfg(unix)]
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

#[cfg(unix)]
#[test]
fn fake_scanner_timeout_and_oversize_output_are_bounded() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    let temp = tempfile::tempdir().unwrap();
    let hang = temp.path().join("hang.sh");
    std::fs::write(&hang, "#!/bin/sh\ncat >/dev/null\nsleep 2\n").unwrap();
    std::fs::set_permissions(&hang, std::fs::Permissions::from_mode(0o755)).unwrap();
    let started = std::time::Instant::now();
    let error = scan_vst3_isolated_with_timeout(&hang, &[], Duration::from_millis(25)).unwrap_err();
    assert!(matches!(error, Vst3ScanError::TimedOut));
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "scanner descendants retained stdout beyond deadline"
    );

    let oversized = temp.path().join("oversized.sh");
    std::fs::write(
        &oversized,
        "#!/bin/sh\npython3 -c 'import sys; sys.stdin.read(); sys.stdout.write(\"x\" * 4194305)'\n",
    )
    .unwrap();
    std::fs::set_permissions(&oversized, std::fs::Permissions::from_mode(0o755)).unwrap();
    let error =
        scan_vst3_isolated_with_timeout(&oversized, &[], Duration::from_secs(5)).unwrap_err();
    assert!(matches!(error, Vst3ScanError::OutputTooLarge), "{error:?}");
}
