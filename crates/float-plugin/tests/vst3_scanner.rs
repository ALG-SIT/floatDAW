//! Isolated VST3 scanner IPC and crash-containment tests.

use std::path::{Path, PathBuf};

use float_plugin::{
    BackendKind, Vst3ScanError, scan_vst3_isolated, scan_vst3_isolated_with_timeout,
};

fn scanner() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_float-vst3-scanner"))
}

#[test]
fn isolated_scanner_reports_bundles_over_json_ipc() {
    let descriptors = scan_vst3_isolated(
        scanner(),
        &[
            PathBuf::from("/tmp/Float EQ.vst3"),
            PathBuf::from("/tmp/not-a-plugin.txt"),
        ],
    )
    .unwrap();
    assert_eq!(descriptors.len(), 1);
    assert_eq!(descriptors[0].plugin_id.backend, BackendKind::Vst3);
    assert_eq!(descriptors[0].plugin_id.id, "Float EQ");
}

#[test]
fn scanner_crash_is_contained_to_child_process() {
    let error =
        scan_vst3_isolated(scanner(), &[PathBuf::from("/tmp/crash-fixture.vst3")]).unwrap_err();
    assert!(matches!(error, Vst3ScanError::Crashed));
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
    let error = scan_vst3_isolated_with_timeout(&hang, &[], Duration::from_millis(25)).unwrap_err();
    assert!(matches!(error, Vst3ScanError::TimedOut));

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
