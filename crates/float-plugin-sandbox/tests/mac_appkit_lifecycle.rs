//! Exercise the native AppKit bridge on a subprocess's actual main thread.

#![cfg(target_os = "macos")]

use std::path::Path;
use std::process::Command;

#[test]
fn appkit_finishes_once_only_when_editor_is_presented() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let work = std::env::temp_dir().join(format!("float-appkit-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&work).expect("create isolated native test directory");
    let binary = work.join("appkit-lifecycle");
    let compiled = Command::new("xcrun")
        .args(["clang++", "-std=c++17", "-fobjc-arc"])
        .arg(root.join("tests/fixtures/appkit_lifecycle.mm"))
        .arg(root.join("src/native_editor.mm"))
        .args(["-framework", "AppKit", "-framework", "CoreFoundation", "-o"])
        .arg(&binary)
        .output()
        .expect("compile native AppKit lifecycle fixture");
    if !compiled.status.success() {
        let _ = std::fs::remove_dir_all(&work);
        panic!(
            "native fixture compile failed: {}",
            String::from_utf8_lossy(&compiled.stderr)
        );
    }
    let results = [vec![], vec!["--show-immediately"]].map(|args| {
        Command::new(&binary)
            .args(args)
            .output()
            .expect("run native fixture")
    });
    std::fs::remove_dir_all(&work).expect("remove native test artifacts");
    for result in results {
        assert!(
            result.status.success(),
            "AppKit lifecycle failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}
