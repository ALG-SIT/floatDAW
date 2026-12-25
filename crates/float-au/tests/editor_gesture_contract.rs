//! Native AU editor gesture bridge regression checks.

#[cfg(target_os = "macos")]
#[test]
fn repeated_bare_value_changes_receive_distinct_complete_gestures() {
    #[link(name = "float_au_cocoa_view", kind = "static")]
    unsafe extern "C" {
        fn float_au_test_synthetic_gesture_sequence() -> i32;
    }

    // SAFETY: the probe uses a local listener and a fixed stack event buffer.
    assert_eq!(unsafe { float_au_test_synthetic_gesture_sequence() }, 1);
}

#[cfg(target_os = "macos")]
#[test]
fn apple_lowpass_editor_receives_exact_parameter_notifications() {
    use std::{fs, path::PathBuf, process::Command};

    // The AU bridge listens on the process's main CFRunLoop; Cargo's test runs
    // on a worker thread. A separate native test executable owns that loop.
    struct ProbeDir(PathBuf);
    impl Drop for ProbeDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let dir = std::env::temp_dir().join(format!("float-au-editor-{}", std::process::id()));
    fs::create_dir(&dir).expect("create native AU test directory");
    let dir = ProbeDir(dir);
    let probe = dir.0.join("editor-listener");
    let build = Command::new("xcrun")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "clang++",
            "-std=c++17",
            "-fobjc-arc",
            "tests/native_editor_listener.mm",
            "-framework",
            "AppKit",
            "-framework",
            "AudioToolbox",
            "-framework",
            "Foundation",
            "-o",
        ])
        .arg(&probe)
        .output()
        .expect("compile the native AU editor test");
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    for args in [None, Some("reject-cutoff-value")] {
        let result = Command::new(&probe)
            .args(args)
            .output()
            .expect("run the native AU editor test");
        let diagnostics = String::from_utf8_lossy(&result.stderr);
        assert!(result.status.success(), "{args:?}: {diagnostics}");
        if args.is_some() {
            assert!(
                diagnostics.contains("registration failed: count=1 status=-50"),
                "{diagnostics}"
            );
        }
    }
}
