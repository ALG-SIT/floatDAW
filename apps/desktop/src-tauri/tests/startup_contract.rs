//! Startup contract tests for the desktop bootstrap path.
//!
//! Most of this file is behavioral: the warm-open lifecycle is exercised through the
//! [`float_desktop::HandoffEnv`] seam with a fake environment, so the assertions describe what
//! the code *does* rather than what it *says*. The two remaining source-level checks are
//! deliberately narrow lints for properties that have no in-process observable (whether a
//! blocking call appears on the main-thread event callback), and are named as lints so their
//! weaker guarantee is not mistaken for behavioral coverage.

use std::fs;
use std::path::Path;

fn read_manifest_file(relative: &str) -> String {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    fs::read_to_string(manifest_dir.join(relative))
        .expect("test fixture source should be readable")
        .replace("\r\n", "\n")
}

/// Extracts the body of the `.run(...)` event callback only.
///
/// Bounding this precisely matters: the cold-open path (`select_project_dir`,
/// `approve_load_plan`, `propose_autosave_recovery`) legitimately uses blocking dialogs because
/// it runs on the `float-desktop-startup` worker thread, and those functions are defined later
/// in the same file. A lint that scanned to end-of-file would flag them.
fn run_callback_body(lib: &str) -> &str {
    let start = lib
        .find(".run_return(move |app_handle, event|")
        .expect("the builder must have a .run_return() callback");
    let end = lib[start..]
        .find("\n        });\n")
        .map(|offset| start + offset)
        .expect("the .run_return() callback must have a closing statement");
    &lib[start..end]
}

/// Lint: neither `.setup()` nor the `.run()` event callback may call a blocking dialog.
///
/// Both run on Tauri's main (event-loop) thread. `tauri-plugin-dialog`'s `blocking_show*`
/// parks the calling thread on a `sync_channel` until the user answers, which stops the event
/// loop and therefore all rendering — the plugin's own documentation says it "will freeze your
/// application". It is additionally fragile: the dialog only resolves at all because a
/// parentless `rfd` message dialog is dispatched to a worker thread and displayed via
/// `CFUserNotificationDisplayAlert`, independent of this app's run loop. Attaching a parent
/// window (`.parent(...)`) switches `rfd` to `ModalFuture`, which *does* require the main run
/// loop to pump and would deadlock outright. The callback APIs have neither property.
#[test]
fn lint_main_thread_callbacks_never_use_blocking_dialogs() {
    let lib = read_manifest_file("src/lib.rs");
    let setup_start = lib.find(".setup(").expect("setup block should exist");
    let build_start = lib[setup_start..]
        .find(".build(")
        .map(|offset| setup_start + offset)
        .expect("builder should call build after setup");
    let setup_body = &lib[setup_start..build_start];

    assert!(
        !setup_body.contains("blocking_"),
        ".setup() must not call blocking dialogs on the Tauri main thread"
    );
    assert!(
        setup_body.contains("float-desktop-startup"),
        ".setup() should only spawn the off-main-thread desktop startup worker"
    );

    let callback = run_callback_body(&lib);
    assert!(
        !callback.contains("blocking_"),
        "the .run() event callback must use non-blocking dialog APIs (show / show_with_result); \
         a blocking dialog there parks the event loop and freezes the whole UI"
    );
    assert!(
        callback.contains("#[cfg(target_os = \"macos\")]"),
        "the warm-open branch must stay gated behind #[cfg(target_os = \"macos\")]"
    );
}

/// Lint: the warm-open handoff must not run inline on the main-thread event callback.
#[test]
fn lint_warm_open_handoff_runs_off_the_event_callback() {
    let lib = read_manifest_file("src/lib.rs");
    assert!(
        lib.contains("float-warm-open-handoff"),
        "the handoff must run on its own named worker thread, not on the event callback"
    );
    assert!(
        !run_callback_body(&lib).contains("execute_handoff("),
        "execute_handoff must not be invoked directly from the main-thread event callback"
    );
}

/// Lint: the 15 Hz transport pump must stay on the lightweight runtime projection path.
///
/// A full `query_state` rebuilds tracks, clips, history, and plug-in metadata. Doing that on
/// every playback tick previously starved the WebView projection after inspector effect edits,
/// even though the real-time audio callback itself kept running.
#[test]
fn lint_transport_event_pump_never_rebuilds_full_project_state() {
    let lib = read_manifest_file("../../../crates/float-runtime/src/session.rs");
    let pump_start = lib
        .find("fn spawn_event_pump")
        .expect("the UI event pump should exist");
    let pump = &lib[pump_start..];

    assert!(
        !pump.contains("query_state("),
        "the transport event pump must not rebuild the full desktop state on every tick"
    );
    assert!(
        pump.contains("query_ui_transport(&projection)"),
        "the transport event pump should read live atomics through its cached projection"
    );
    assert!(
        pump.contains("PLUGIN_HEALTH_POLL_TICKS"),
        "plug-in health polling should remain decoupled from the 15 Hz transport projection"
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
            declaration.trim_start().starts_with("pub async fn ")
                || declaration.trim_start().starts_with("pub(crate) async fn "),
            "Tauri commands must run on the async runtime, not the main thread: {declaration}"
        );
        command_count += 1;
    }

    assert!(command_count > 0, "the command audit must inspect commands");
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
    successor_cleanup_failed: bool,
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
            successor_cleanup_failed: false,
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
        _project_path: Option<&std::path::Path>,
    ) -> Result<(), Self::Error> {
        self.record_call("spawn_child");
        self.spawn_child_result.clone()
    }

    fn exit(&self, code: i32) {
        self.record_call("exit");
        *self.exit_code.lock().unwrap() = Some(code);
    }

    fn successor_cleanup_failed(&self) -> bool {
        self.successor_cleanup_failed
    }
}

#[test]
fn failed_child_cleanup_forbids_session_rollback() {
    let mut env = MockHandoffEnv::new();
    env.spawn_child_result = Err("successor could not be terminated".into());
    env.successor_cleanup_failed = true;
    let result = float_desktop::execute_handoff(&env, None);
    assert!(matches!(
        result,
        Err(float_desktop::HandoffFailure::Fatal(_))
    ));
    assert_eq!(
        *env.calls.lock().unwrap(),
        ["close_session", "current_exe", "spawn_child"]
    );
    assert_eq!(*env.exit_code.lock().unwrap(), None);
}

#[test]
fn test_execute_handoff_success() {
    let env = MockHandoffEnv::new();
    let project = std::path::Path::new("/dummy/project.floatproj");
    let result = float_desktop::execute_handoff(&env, Some(project));

    assert!(result.is_ok());
    let calls = env.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec!["close_session", "current_exe", "spawn_child", "exit"]
    );
    assert_eq!(*env.exit_code.lock().unwrap(), Some(0));
}

/// Every abort path must be classified by whether the session guard survived.
///
/// This is the safety property that matters: `Recoverable` means the process still owns the
/// project lock and may keep editing, `Fatal` means it does not and must terminate.
fn assert_recoverable(result: Result<(), float_desktop::HandoffFailure>, expected: &str) {
    let failure = result.expect_err("handoff should have aborted");
    assert!(
        !failure.is_fatal(),
        "guard was restored, so the abort must be recoverable: {failure:?}"
    );
    assert!(
        failure.message().contains(expected),
        "message should explain the cause: {failure:?}"
    );
    assert!(
        failure.message().contains("Session lock was restored."),
        "a recoverable abort must tell the user the lock is back: {failure:?}"
    );
}

fn assert_fatal(result: Result<(), float_desktop::HandoffFailure>, expected: &str) {
    let failure = result.expect_err("handoff should have aborted");
    assert!(
        failure.is_fatal(),
        "guard could not be restored, so the abort must be fatal: {failure:?}"
    );
    assert!(
        failure.message().contains(expected),
        "message should explain the cause: {failure:?}"
    );
    assert!(
        failure
            .message()
            .contains("Also failed to restore session lock: lock file locked."),
        "a fatal abort must report the restore failure: {failure:?}"
    );
}

#[test]
fn test_execute_handoff_close_session_fails_restores_session() {
    // When close_session fails, the guard may already be consumed (session.take() ran before
    // guard.close() errored). execute_handoff must attempt reacquire_session to avoid leaving
    // the app without a guard.
    let mut env = MockHandoffEnv::new();
    env.close_session_result = Err("permission denied".to_owned());
    let project = std::path::Path::new("/dummy/project.floatproj");

    assert_recoverable(
        float_desktop::execute_handoff(&env, Some(project)),
        "Failed to release session lock: permission denied",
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
fn test_execute_handoff_close_session_fails_and_restore_fails_is_fatal() {
    // The most critical failure path: both releasing and reacquiring the session fail. The
    // project is now unguarded, so the caller must be told to terminate rather than keep
    // editing — a recoverable classification here is what let the app run on unprotected.
    let mut env = MockHandoffEnv::new();
    env.close_session_result = Err("permission denied".to_owned());
    env.reacquire_session_result = Err("lock file locked".to_owned());
    let project = std::path::Path::new("/dummy/project.floatproj");

    assert_fatal(
        float_desktop::execute_handoff(&env, Some(project)),
        "Failed to release session lock: permission denied.",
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

    assert_recoverable(
        float_desktop::execute_handoff(&env, Some(project)),
        "Failed to determine current executable path: not found.",
    );

    let calls = env.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec!["close_session", "current_exe", "reacquire_session"]
    );
    assert_eq!(*env.exit_code.lock().unwrap(), None);
}

#[test]
fn test_execute_handoff_current_exe_fails_and_restore_fails_is_fatal() {
    let mut env = MockHandoffEnv::new();
    env.current_exe_result = Err("not found".to_owned());
    env.reacquire_session_result = Err("lock file locked".to_owned());
    let project = std::path::Path::new("/dummy/project.floatproj");

    assert_fatal(
        float_desktop::execute_handoff(&env, Some(project)),
        "Failed to determine current executable path: not found.",
    );
    assert_eq!(*env.exit_code.lock().unwrap(), None);
}

#[test]
fn test_execute_handoff_spawn_fails_restores_session() {
    let mut env = MockHandoffEnv::new();
    env.spawn_child_result = Err("spawn limit reached".to_owned());
    let project = std::path::Path::new("/dummy/project.floatproj");

    assert_recoverable(
        float_desktop::execute_handoff(&env, Some(project)),
        "Failed to spawn editor process: spawn limit reached.",
    );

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
fn test_execute_handoff_spawn_fails_and_restore_fails_is_fatal() {
    let mut env = MockHandoffEnv::new();
    env.spawn_child_result = Err("spawn limit reached".to_owned());
    env.reacquire_session_result = Err("lock file locked".to_owned());
    let project = std::path::Path::new("/dummy/project.floatproj");

    assert_fatal(
        float_desktop::execute_handoff(&env, Some(project)),
        "Failed to spawn editor process: spawn limit reached.",
    );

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
    assert_eq!(
        *env.exit_code.lock().unwrap(),
        None,
        "execute_handoff must not exit on its own; the caller exits only after the user \
         acknowledges the fatal dialog"
    );
}
