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

    // The warm-open blocking_show calls must be inside the .run() callback and scoped
    // to macOS only. Verify they appear after .build() and under #[cfg(target_os = "macos")].
    let run_callback_start = lib
        .find(".run(move |app_handle, event|")
        .expect("the builder must have a .run() callback");
    let run_callback_body = &lib[run_callback_start..];
    assert!(
        run_callback_body.contains("blocking_show"),
        "blocking_show for warm-open dialog must exist somewhere in the .run() callback"
    );
    assert!(
        run_callback_body.contains("#[cfg(target_os = \"macos\")]"),
        "warm-open blocking_show must be gated behind #[cfg(target_os = \"macos\")]"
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

#[test]
fn warm_open_reliability_and_handoff_contract_are_present() {
    let lib = read_manifest_file("src/lib.rs");

    assert!(
        lib.contains("runtime.facade.has_unsaved_changes()"),
        "warm open must check if current project has unsaved changes before handoff"
    );

    assert!(
        lib.contains("\"Save\".to_owned()")
            && lib.contains("\"Don't Save\".to_owned()")
            && lib.contains("\"Cancel\".to_owned()"),
        "warm open dialog must prompt user with Save, Don't Save, and Cancel buttons"
    );

    assert!(
        lib.contains("std::env::current_exe()")
            && lib.contains(".arg(\"--project\")")
            && lib.contains(".spawn()"),
        "warm open handoff must spawn a new process with --project argument"
    );

    assert!(
        lib.contains("app_handle.exit(0)"),
        "warm open handoff must exit the current process with 0 after spawning the new process"
    );

    // Verify that execute_handoff attempts reacquire_session after close_session failure.
    // close_session consumes the guard via session.take() before calling guard.close().
    // If guard.close() errors, the app would be left guardless without this recovery attempt.
    assert!(
        lib.contains("if let Err(close_err) = env.close_session()"),
        "execute_handoff must attempt reacquire_session after close_session failure to avoid a guardless app"
    );

    // Verify that the warm-open handler uses execute_handoff for the full lifecycle
    // (release → spawn → reacquire-on-failure) rather than inline ad-hoc logic.
    assert!(
        lib.contains("execute_handoff(&env, &path)"),
        "warm open handler must delegate the full release/spawn/reacquire lifecycle to execute_handoff"
    );
}

#[test]
fn test_decide_handoff_helper() {
    use float_desktop::{HandoffDecision, decide_handoff};
    use tauri_plugin_dialog::MessageDialogResult;

    // Case 1: No unsaved changes -> always spawn without saving
    assert_eq!(
        decide_handoff(false, &MessageDialogResult::Cancel),
        HandoffDecision::SpawnWithoutSaving
    );
    assert_eq!(
        decide_handoff(false, &MessageDialogResult::Yes),
        HandoffDecision::SpawnWithoutSaving
    );

    // Case 2: Unsaved changes + Dialog result is Yes or Custom("Save") -> SaveAndSpawn
    assert_eq!(
        decide_handoff(true, &MessageDialogResult::Yes),
        HandoffDecision::SaveAndSpawn
    );
    assert_eq!(
        decide_handoff(true, &MessageDialogResult::Custom("Save".to_owned())),
        HandoffDecision::SaveAndSpawn
    );

    // Case 3: Unsaved changes + Dialog result is No or Custom("Don't Save") -> SpawnWithoutSaving
    assert_eq!(
        decide_handoff(true, &MessageDialogResult::No),
        HandoffDecision::SpawnWithoutSaving
    );
    assert_eq!(
        decide_handoff(true, &MessageDialogResult::Custom("Don't Save".to_owned())),
        HandoffDecision::SpawnWithoutSaving
    );

    // Case 4: Unsaved changes + Cancel/Other -> Cancel
    assert_eq!(
        decide_handoff(true, &MessageDialogResult::Cancel),
        HandoffDecision::Cancel
    );
}

struct MockHandoffEnv {
    close_session_result: Result<(), String>,
    reacquire_session_result: Result<(), String>,
    current_exe_result: Result<std::path::PathBuf, String>,
    spawn_child_result: Result<(), String>,
    calls: std::sync::Mutex<Vec<String>>,
    exit_code: std::sync::Mutex<Option<i32>>,
}

impl MockHandoffEnv {
    fn new() -> Self {
        Self {
            close_session_result: Ok(()),
            reacquire_session_result: Ok(()),
            current_exe_result: Ok(std::path::PathBuf::from("/bin/float")),
            spawn_child_result: Ok(()),
            calls: std::sync::Mutex::new(Vec::new()),
            exit_code: std::sync::Mutex::new(None),
        }
    }

    fn record_call(&self, call: &str) {
        self.calls.lock().unwrap().push(call.to_owned());
    }
}

impl float_desktop::HandoffEnv for MockHandoffEnv {
    type Error = String;

    fn close_session(&self) -> Result<(), Self::Error> {
        self.record_call("close_session");
        self.close_session_result.clone()
    }

    fn reacquire_session(&self) -> Result<(), Self::Error> {
        self.record_call("reacquire_session");
        self.reacquire_session_result.clone()
    }

    fn current_exe(&self) -> Result<std::path::PathBuf, Self::Error> {
        self.record_call("current_exe");
        self.current_exe_result.clone()
    }

    fn spawn_child(
        &self,
        _exe: &std::path::Path,
        _project_path: &std::path::Path,
    ) -> Result<(), Self::Error> {
        self.record_call("spawn_child");
        self.spawn_child_result.clone()
    }

    fn exit(&self, code: i32) {
        self.record_call("exit");
        *self.exit_code.lock().unwrap() = Some(code);
    }
}

#[test]
fn test_execute_handoff_success() {
    let env = MockHandoffEnv::new();
    let project = std::path::Path::new("/dummy/project.floatproj");
    let result = float_desktop::execute_handoff(&env, project);

    assert!(result.is_ok());
    let calls = env.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec!["close_session", "current_exe", "spawn_child", "exit"]
    );
    assert_eq!(*env.exit_code.lock().unwrap(), Some(0));
}

#[test]
fn test_execute_handoff_close_session_fails_restores_session() {
    // When close_session fails, the guard may already be consumed (session.take() ran before
    // guard.close() errored). execute_handoff must attempt reacquire_session to avoid leaving
    // the app without a guard.
    let mut env = MockHandoffEnv::new();
    env.close_session_result = Err("permission denied".to_owned());
    let project = std::path::Path::new("/dummy/project.floatproj");
    let result = float_desktop::execute_handoff(&env, project);

    assert!(result.is_err());
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("Failed to release session lock: permission denied"),
        "error message should mention the close failure: {err_msg}"
    );
    assert!(
        err_msg.contains("Session lock was restored."),
        "error message should confirm session was restored: {err_msg}"
    );

    // reacquire_session must be called after close_session fails to prevent the app from
    // running guardless.
    let calls = env.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec!["close_session", "reacquire_session"],
        "close_session failure must be followed by reacquire_session"
    );
    assert_eq!(*env.exit_code.lock().unwrap(), None);
}

#[test]
fn test_execute_handoff_close_session_fails_and_restore_fails() {
    // The most critical failure path: both releasing and reacquiring the session fail.
    // The app is left in a guardless state — we cannot recover, but we must report both errors.
    let mut env = MockHandoffEnv::new();
    env.close_session_result = Err("permission denied".to_owned());
    env.reacquire_session_result = Err("lock file locked".to_owned());
    let project = std::path::Path::new("/dummy/project.floatproj");
    let result = float_desktop::execute_handoff(&env, project);

    assert!(result.is_err());
    let err_msg = result.unwrap_err();
    assert!(
        err_msg.contains("Failed to release session lock: permission denied."),
        "error message should mention the close failure: {err_msg}"
    );
    assert!(
        err_msg.contains("Also failed to restore session lock: lock file locked."),
        "error message should mention the reacquire failure: {err_msg}"
    );

    let calls = env.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec!["close_session", "reacquire_session"],
        "both close_session and reacquire_session must be attempted"
    );
    assert_eq!(*env.exit_code.lock().unwrap(), None);
}

#[test]
fn test_execute_handoff_current_exe_fails_restores_session() {
    let mut env = MockHandoffEnv::new();
    env.current_exe_result = Err("not found".to_owned());
    let project = std::path::Path::new("/dummy/project.floatproj");
    let result = float_desktop::execute_handoff(&env, project);

    assert!(result.is_err());
    let err_msg = result.unwrap_err();
    assert!(err_msg.contains(
        "Failed to determine current executable path: not found. Session lock was restored."
    ));

    let calls = env.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec!["close_session", "current_exe", "reacquire_session"]
    );
    assert_eq!(*env.exit_code.lock().unwrap(), None);
}

#[test]
fn test_execute_handoff_spawn_fails_restores_session() {
    let mut env = MockHandoffEnv::new();
    env.spawn_child_result = Err("spawn limit reached".to_owned());
    let project = std::path::Path::new("/dummy/project.floatproj");
    let result = float_desktop::execute_handoff(&env, project);

    assert!(result.is_err());
    let err_msg = result.unwrap_err();
    assert!(err_msg.contains(
        "Failed to spawn editor process: spawn limit reached. Session lock was restored."
    ));

    let calls = env.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec![
            "close_session",
            "current_exe",
            "spawn_child",
            "reacquire_session"
        ]
    );
    assert_eq!(*env.exit_code.lock().unwrap(), None);
}

#[test]
fn test_execute_handoff_spawn_fails_and_restore_fails() {
    let mut env = MockHandoffEnv::new();
    env.spawn_child_result = Err("spawn limit reached".to_owned());
    env.reacquire_session_result = Err("lock file locked".to_owned());
    let project = std::path::Path::new("/dummy/project.floatproj");
    let result = float_desktop::execute_handoff(&env, project);

    assert!(result.is_err());
    let err_msg = result.unwrap_err();
    assert!(err_msg.contains("Failed to spawn editor process: spawn limit reached."));
    assert!(err_msg.contains("Also failed to restore session lock: lock file locked."));

    let calls = env.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec![
            "close_session",
            "current_exe",
            "spawn_child",
            "reacquire_session"
        ]
    );
    assert_eq!(*env.exit_code.lock().unwrap(), None);
}
