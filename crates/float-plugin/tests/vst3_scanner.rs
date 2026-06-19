//! Isolated VST3 scanner IPC and crash-containment tests.

use std::path::{Path, PathBuf};

use float_plugin::{BackendKind, Vst3ScanError, scan_vst3_isolated};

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
