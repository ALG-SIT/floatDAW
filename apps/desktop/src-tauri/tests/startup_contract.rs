//! Source-level startup contract tests for the desktop bootstrap path.

use std::fs;
use std::path::Path;

fn read_manifest_file(relative: &str) -> String {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    fs::read_to_string(manifest_dir.join(relative))
        .expect("test fixture source should be readable")
        .replace("\r\n", "\n")
}

#[test]
fn setup_does_not_call_blocking_dialogs() {
    let lib = read_manifest_file("src/lib.rs");
    let setup_start = lib.find(".setup(").expect("setup block should exist");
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
        commands.contains("pub async fn wait_until_ready"),
        "native readiness command must be asynchronous so it cannot block native dialog callbacks"
    );
    let readiness_start = commands
        .find("pub async fn wait_until_ready")
        .expect("asynchronous readiness command should exist");
    let readiness_end = commands[readiness_start..]
        .find("\n}\n")
        .map(|offset| readiness_start + offset)
        .expect("readiness command should have an end");
    let readiness_body = &commands[readiness_start..readiness_end];
    assert!(
        readiness_body.contains("tokio::time::sleep")
            && !readiness_body.contains("std::thread::sleep"),
        "readiness polling must yield instead of sleeping on Tauri's main thread"
    );
}

#[test]
fn e2e_launch_bypasses_interactive_project_selection() {
    let config =
        fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../e2e/wdio.config.ts"))
            .expect("E2E WebDriver configuration should be readable");

    assert!(
        config.contains("args: [\"--project\", PROJECT, \"--new-project\"]"),
        "both E2E launch providers must select a fresh project without opening the startup dialog"
    );
    assert_eq!(
        config
            .matches("[\"--project\", PROJECT, \"--new-project\"]")
            .count(),
        2,
        "external and embedded WebDriver providers must use the same non-interactive launch args"
    );
}

#[test]
fn tauri_commands_never_block_the_main_thread() {
    let commands = read_manifest_file("src/commands.rs");
    let mut remainder = commands.as_str();
    let mut command_count = 0;

    while let Some(attribute) = remainder.find("#[tauri::command]") {
        remainder = &remainder[attribute + "#[tauri::command]".len()..];
        let declaration = remainder
            .lines()
            .find(|line| !line.trim().is_empty())
            .expect("a command attribute must be followed by a function");
        assert!(
            declaration.trim_start().starts_with("pub async fn "),
            "Tauri commands must run on the async runtime, not the main thread: {declaration}"
        );
        command_count += 1;
    }

    assert!(command_count > 0, "the command audit must inspect commands");
}
