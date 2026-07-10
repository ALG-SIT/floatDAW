//! Source-level startup contract tests for the desktop bootstrap path.

use std::fs;
use std::path::Path;

fn read_manifest_file(relative: &str) -> String {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    fs::read_to_string(manifest_dir.join(relative)).expect("test fixture source should be readable")
}

#[test]
fn setup_does_not_call_blocking_dialogs() {
    let lib = read_manifest_file("src/lib.rs");
    let setup_start = lib.find(".setup(|app|").expect("setup block should exist");
    let run_start = lib[setup_start..]
        .find(".build(")
        .map(|offset| setup_start + offset)
        .expect("builder should call build after setup");
    let setup_body = &lib[setup_start..run_start];

    assert!(
        !setup_body.contains("blocking_"),
        ".setup() must not call blocking dialogs on the Tauri main thread"
    );
    assert!(
        setup_body.contains("float-desktop-startup"),
        ".setup() should only spawn the off-main-thread desktop startup worker"
    );
}

#[test]
fn startup_visibility_and_frontend_readiness_contract_are_present() {
    let config = read_manifest_file("tauri.conf.json");
    assert!(
        config.contains("\"visible\": false"),
        "main window must start hidden until DesktopRuntime is managed"
    );

    let app = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/App.tsx"))
        .expect("frontend App.tsx should be readable");
    assert!(
        app.contains("await invoke(\"wait_until_ready\")"),
        "frontend initial invokes must wait for the native runtime readiness gate"
    );

    let commands = read_manifest_file("src/commands.rs");
    assert!(
        commands.contains("pub fn wait_until_ready"),
        "native readiness command must be available to the frontend"
    );
}
