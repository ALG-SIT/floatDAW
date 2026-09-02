#![deny(missing_docs)]
// Unsafe is denied crate-wide; `webview_tuning` opts back in for the scoped
// objc2 calls needed to tune WKWebView scheduling (see module docs).
#![deny(unsafe_code)]

//! Tauri single-webview shell for Float DAW Phase 0.

/// AI provider clients and types.
pub mod ai_provider;
mod commands;
mod facade;
mod runtime;
/// Secure storage for credentials and API keys.
pub mod secrets;
/// Application settings management.
pub mod settings;
mod webview_tuning;

use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use float_engine::EngineServiceThread;
use float_tools::{
    BridgeServer, DraftStore, HttpAuthRegistry, ProjectOpenPlan, ToolApi,
    open_project_service_from_plan, plan_project_open,
};
use serde::Serialize;
use tauri::{Emitter, Manager};
use tauri_plugin_dialog::{
    DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
};

pub use facade::{
    BackendStatusView, DesktopError, DesktopFacade, DesktopStateView, HistoryMoveView,
    MusicalPositionView, TransportAction, TransportView,
};

use runtime::AudioHost;

pub use runtime::ResidentHttpServer;

#[derive(Default)]
struct LaunchDocument {
    path: Mutex<Option<PathBuf>>,
    ready: Condvar,
}

/// The outcome of a warm-open handoff decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffDecision {
    /// Save the current project changes, then spawn the new editor process.
    SaveAndSpawn,
    /// Spawn the new editor process immediately without saving current changes.
    SpawnWithoutSaving,
    /// Cancel the handoff operation and keep editing the current project.
    Cancel,
}

/// Decides how to proceed with a warm-open request based on unsaved state and dialog choice.
///
/// This pure helper isolates the lifecycle decision logic to enable robust unit testing
/// without launching a real window or dialog.
pub fn decide_handoff(has_unsaved: bool, dialog_result: &MessageDialogResult) -> HandoffDecision {
    if !has_unsaved {
        return HandoffDecision::SpawnWithoutSaving;
    }
    match dialog_result {
        MessageDialogResult::Yes => HandoffDecision::SaveAndSpawn,
        MessageDialogResult::Custom(label) if label == "Save" => HandoffDecision::SaveAndSpawn,
        MessageDialogResult::No => HandoffDecision::SpawnWithoutSaving,
        MessageDialogResult::Custom(label) if label == "Don't Save" => {
            HandoffDecision::SpawnWithoutSaving
        }
        _ => HandoffDecision::Cancel,
    }
}

/// Interface representing the operating environment capabilities needed to perform a warm-open handoff.
pub trait HandoffEnv {
    /// Error type for environment interactions.
    type Error: std::fmt::Display;

    /// Releases the old session guard.
    fn close_session(&self) -> Result<(), Self::Error>;

    /// Reacquires the session guard.
    fn reacquire_session(&self) -> Result<(), Self::Error>;

    /// Returns the current executable path.
    fn current_exe(&self) -> Result<std::path::PathBuf, Self::Error>;

    /// Spawns the child editor process.
    fn spawn_child(
        &self,
        exe: &std::path::Path,
        project_path: &std::path::Path,
    ) -> Result<(), Self::Error>;

    /// Exits the current process with the given status code.
    fn exit(&self, code: i32);
}

/// Why a warm-open handoff did not complete.
///
/// The distinction is a safety boundary, not cosmetics: after an aborted handoff the process
/// either still owns the project's session lock (and may keep editing) or does not (and must
/// not). Collapsing both into one error string is what let the app silently continue editing an
/// unguarded project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HandoffFailure {
    /// The handoff aborted and the session guard is still held. Editing may safely continue.
    Recoverable(String),
    /// The session guard was released and could not be restored. The project is no longer
    /// protected against concurrent edits or a false "unclean shutdown" verdict, so the process
    /// must not continue as an editor.
    Fatal(String),
}

impl HandoffFailure {
    /// Returns the human-readable explanation.
    pub fn message(&self) -> &str {
        match self {
            Self::Recoverable(message) | Self::Fatal(message) => message,
        }
    }

    /// Returns `true` when the process can no longer be trusted to edit the project.
    pub const fn is_fatal(&self) -> bool {
        matches!(self, Self::Fatal(_))
    }
}

impl std::fmt::Display for HandoffFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

/// Classifies an aborted handoff by whether the session guard survived the abort.
fn abort_handoff<E: HandoffEnv>(env: &E, cause: String) -> HandoffFailure {
    match env.reacquire_session() {
        Ok(()) => HandoffFailure::Recoverable(format!("{cause} Session lock was restored.")),
        Err(reacquire_err) => HandoffFailure::Fatal(format!(
            "{cause}\nAlso failed to restore session lock: {reacquire_err}."
        )),
    }
}

/// Executes the warm-open handoff lifecycle: releases the session guard, spawns the child process,
/// and reacquires the guard on failure.
///
/// This implementation is generic over a testable environment boundary, enabling robust unit tests
/// for the exact release-before-spawn and restore-on-spawn-failure sequence.
///
/// # Session guard lifecycle
///
/// `close_session` internally calls `session.take()` before attempting `guard.close()`. If
/// `guard.close()` fails (e.g. a filesystem error removing the lock file), the guard has already
/// been consumed and `session` is now `None`. The handoff is aborted, but to prevent the app from
/// continuing without a guard, we always attempt `reacquire_session` when `close_session` fails.
/// If that restore also fails the caller receives [`HandoffFailure::Fatal`] and must terminate
/// rather than keep editing an unguarded project.
pub fn execute_handoff<E: HandoffEnv>(
    env: &E,
    project_path: &std::path::Path,
) -> Result<(), HandoffFailure> {
    if let Err(close_err) = env.close_session() {
        // close_session may have already consumed the guard (via session.take()) before the
        // underlying close() failed. Always try to reacquire so the app is not left guardless.
        return Err(abort_handoff(
            env,
            format!("Failed to release session lock: {close_err}."),
        ));
    }

    let exe = match env.current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            return Err(abort_handoff(
                env,
                format!("Failed to determine current executable path: {e}."),
            ));
        }
    };

    match env.spawn_child(&exe, project_path) {
        Ok(()) => {
            env.exit(0);
            Ok(())
        }
        Err(spawn_err) => Err(abort_handoff(
            env,
            format!("Failed to spawn editor process: {spawn_err}."),
        )),
    }
}

/// Managed lifetime state for the resident engine, audio host, and local MCP bridge.
pub struct DesktopRuntime {
    audio: Mutex<Option<AudioHost>>,
    bridge: Mutex<Option<BridgeServer>>,
    http: Mutex<Option<ResidentHttpServer>>,
    facade: DesktopFacade,
    session: Mutex<Option<float_persist::SessionGuard>>,
    http_auth: HttpAuthRegistry,
    _service: Arc<EngineServiceThread>,
}

impl DesktopRuntime {
    /// v3 §8 Phase 1: removes the session lock so the next open skips recovery.
    pub fn close_session(&self) -> Result<(), String> {
        let mut session = self
            .session
            .lock()
            .map_err(|e| format!("session lock poisoned: {e}"))?;
        if let Some(guard) = session.take() {
            guard
                .close()
                .map_err(|e| format!("failed to close session: {e}"))?;
        }
        Ok(())
    }

    /// Reacquires the session lock after a failed spawn attempt.
    pub fn reacquire_session(&self) -> Result<(), String> {
        let project_dir = self.facade.project_dir();
        let now = now_unix_seconds();
        let (guard, _state) = float_persist::SessionGuard::acquire(project_dir, now)
            .map_err(|e| format!("failed to acquire session lock: {e}"))?;
        let mut session = self
            .session
            .lock()
            .map_err(|e| format!("session lock poisoned: {e}"))?;
        *session = Some(guard);
        Ok(())
    }
}

impl DesktopRuntime {
    /// Stops all background import work before the project is released.
    ///
    /// Must run before `close_session`: once the guard is gone another process may open the
    /// project, and an import worker still writing proxies or peaks into it would corrupt
    /// media the new owner is reading.
    pub fn shutdown_imports(&self) {
        self.facade.shutdown_imports();
    }
}

impl Drop for DesktopRuntime {
    fn drop(&mut self) {
        // Imports first: they write into the project directory that the audio host, bridge,
        // and HTTP server are all shutting down around.
        self.facade.shutdown_imports();
        if let Ok(audio) = self.audio.get_mut() {
            audio.take();
        }
        if let Ok(bridge) = self.bridge.get_mut() {
            bridge.take();
        }
        if let Ok(http) = self.http.get_mut() {
            http.take();
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum DesktopEvent {
    Revision {
        revision: u64,
        summary: Option<float_tools::DiffSummary>,
    },
    DraftsChanged {
        drafts: Vec<float_tools::DraftView>,
    },
    Transport {
        transport: TransportView,
    },
    PluginHealth {
        plugin_health: Vec<float_tools::PluginHealthView>,
    },
    Backend {
        backend: BackendStatusView,
    },
}

/// Builds and runs the Phase 0 desktop application.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let mut args = std::env::args().skip(1);
    let mut mcp_stdio = false;
    let mut project = None;
    let mut no_audio = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--mcp-stdio" => mcp_stdio = true,
            "--project" => {
                if let Some(p) = args.next() {
                    project = Some(std::path::PathBuf::from(p));
                }
            }
            "--permission" => {
                eprintln!("Error: --permission is rejected for external stdio entry points");
                std::process::exit(1);
            }
            "--no-audio" => no_audio = true,
            _ => {}
        }
    }

    if mcp_stdio {
        if let Some(proj_path) = project {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap();
            if let Err(error) = rt.block_on(float_tools::run_mcp_stdio_server(proj_path, no_audio))
            {
                eprintln!("float-desktop mcp error: {error}");
                std::process::exit(1);
            }
            std::process::exit(0);
        } else {
            eprintln!("--project PATH is required when running with --mcp-stdio");
            std::process::exit(1);
        }
    }

    let launch_document = Arc::new(LaunchDocument::default());
    let builder = tauri::Builder::default().plugin(tauri_plugin_dialog::init());
    // Embedded WebDriver server (E2E test access to the WKWebView). Compiled ONLY
    // under the `e2e` feature — release/production builds never link it, so no
    // automation endpoint exists in shipped binaries.
    #[cfg(feature = "e2e")]
    let builder = builder.plugin(tauri_plugin_wdio_webdriver::init());
    // Diagnostic/test commands (ui_health_enabled, frontend_log, report_ui_health)
    // are registered ONLY under the `e2e` feature. Production builds compile the
    // base handler and never expose them (Codex F7 / release purity).
    #[cfg(not(feature = "e2e"))]
    let builder = builder.invoke_handler(base_invoke_handler());
    #[cfg(feature = "e2e")]
    let builder = builder.invoke_handler(e2e_invoke_handler());
    let startup_document = Arc::clone(&launch_document);
    builder
        .setup(move |app| {
            let app_handle = app.handle().clone();
            let startup_document = Arc::clone(&startup_document);
            std::thread::Builder::new()
                .name("float-desktop-startup".to_owned())
                .spawn(move || {
                    if let Err(error) =
                        initialize_desktop_runtime(app_handle.clone(), &startup_document)
                    {
                        eprintln!("Float DAW desktop startup aborted: {error}");
                        app_handle.exit(0);
                    }
                })
                .expect("failed to spawn desktop startup thread");
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build Float DAW desktop")
        .run(move |app_handle, event| {
            // RunEvent::Opened is delivered on the main (event-loop) thread. Nothing in this
            // arm may block it: the whole UI, including the WebView, stops rendering while the
            // main thread is parked. Every dialog below therefore uses the plugin's callback
            // API (`show`/`show_with_result`), whose callback runs on a worker thread, and the
            // handoff itself runs on a worker thread that re-acquires `DesktopRuntime` state.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Opened { urls } = &event {
                let opened_project = urls
                    .iter()
                    .filter_map(|url| url.to_file_path().ok())
                    .find(|path| path.extension().is_some_and(|ext| ext == "floatproj"));
                if let Some(path) = opened_project {
                    if app_handle.try_state::<DesktopRuntime>().is_some() {
                        begin_warm_open_handoff(app_handle.clone(), path);
                    } else if let Ok(mut pending) = launch_document.path.lock()
                        && pending.is_none()
                    {
                        *pending = Some(path);
                        launch_document.ready.notify_all();
                    }
                }
            }
            if let tauri::RunEvent::Exit = event {
                if let Some(registry) =
                    app_handle.try_state::<crate::ai_provider::AiRequestRegistry>()
                {
                    registry.cancel_all();
                }
                if let Some(runtime) = app_handle.try_state::<DesktopRuntime>() {
                    // Join import workers before dropping the lock, so the "clean shutdown" marker
                    // is only written once nothing is still writing into the project.
                    runtime.shutdown_imports();
                    // Clean shutdown marker: only an actual crash leaves the lock behind.
                    let _ = runtime.close_session();
                }
            }
        });
}

/// Real-process implementation of [`HandoffEnv`].
///
/// Holds owned handles only, so it can be constructed on the worker thread that actually runs
/// the handoff rather than borrowing anything from the main-thread event callback.
#[cfg(target_os = "macos")]
struct TauriHandoffEnv<'a, R: tauri::Runtime> {
    runtime: &'a DesktopRuntime,
    app_handle: &'a tauri::AppHandle<R>,
}

#[cfg(target_os = "macos")]
impl<R: tauri::Runtime> HandoffEnv for TauriHandoffEnv<'_, R> {
    type Error = String;

    fn close_session(&self) -> Result<(), Self::Error> {
        if let Some(registry) = self
            .app_handle
            .try_state::<crate::ai_provider::AiRequestRegistry>()
        {
            registry.cancel_all();
        }
        // Stop and join every import worker before releasing the lock, so no background thread
        // is still writing into a project the successor process is about to take over.
        self.runtime.shutdown_imports();
        self.runtime.close_session()
    }

    fn reacquire_session(&self) -> Result<(), Self::Error> {
        self.runtime.reacquire_session()
    }

    fn current_exe(&self) -> Result<std::path::PathBuf, Self::Error> {
        std::env::current_exe().map_err(|e| e.to_string())
    }

    fn spawn_child(
        &self,
        exe: &std::path::Path,
        project_path: &std::path::Path,
    ) -> Result<(), Self::Error> {
        std::process::Command::new(exe)
            .arg("--project")
            .arg(project_path)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn exit(&self, code: i32) {
        self.app_handle.exit(code);
    }
}

/// Shows a non-blocking error dialog. Safe to call from the main thread.
#[cfg(target_os = "macos")]
fn show_error_dialog<R: tauri::Runtime>(app: &tauri::AppHandle<R>, title: &str, message: String) {
    let builder = app
        .dialog()
        .message(message)
        .title(title)
        .kind(MessageDialogKind::Error);
    builder.show(|_| {});
}

/// Reports a fatal handoff failure and terminates once the user acknowledges it.
///
/// The session guard is gone, so continuing to edit would let a second process open the same
/// project and would misreport the next launch as an unclean shutdown. Exiting is the only
/// safe outcome, but the user is told why first.
#[cfg(target_os = "macos")]
fn exit_after_fatal_handoff_failure<R: tauri::Runtime>(app: tauri::AppHandle<R>, message: String) {
    let app_for_exit = app.clone();
    let builder = app
        .dialog()
        .message(format!(
            "{message}\n\nThis project is no longer protected by a session lock, so Float DAW must close to avoid corrupting it. Your saved work is intact."
        ))
        .title("Float DAW must close")
        .kind(MessageDialogKind::Error);
    builder.show(move |_| {
        app_for_exit.exit(1);
    });
}

/// Runs the release-spawn-exit sequence and reports the outcome, off the main thread.
#[cfg(target_os = "macos")]
fn run_warm_open_handoff<R: tauri::Runtime>(app: tauri::AppHandle<R>, path: PathBuf) {
    // Runtime state is re-acquired here rather than captured: the dialog the user just
    // answered may have been open for minutes.
    let Some(runtime) = app.try_state::<DesktopRuntime>() else {
        return;
    };
    let env = TauriHandoffEnv {
        runtime: &runtime,
        app_handle: &app,
    };
    match execute_handoff(&env, &path) {
        Ok(()) => {}
        Err(failure @ HandoffFailure::Recoverable(_)) => {
            show_error_dialog(&app, "Could not open project", failure.message().to_owned());
        }
        Err(failure @ HandoffFailure::Fatal(_)) => {
            exit_after_fatal_handoff_failure(app.clone(), failure.message().to_owned());
        }
    }
}

/// Entry point for a warm open: asks about unsaved changes if needed, then hands off.
///
/// Returns immediately; all work happens on worker threads or dialog callbacks.
#[cfg(target_os = "macos")]
fn begin_warm_open_handoff<R: tauri::Runtime>(app: tauri::AppHandle<R>, path: PathBuf) {
    let has_unsaved = app
        .try_state::<DesktopRuntime>()
        .and_then(|runtime| runtime.facade.has_unsaved_changes().ok())
        .unwrap_or(false);

    if !has_unsaved {
        spawn_handoff_thread(app, path);
        return;
    }

    let builder = app
        .dialog()
        .message(
            "You have unsaved changes. Do you want to save them before opening another project?",
        )
        .title("Unsaved Changes")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::YesNoCancelCustom(
            "Save".to_owned(),
            "Don't Save".to_owned(),
            "Cancel".to_owned(),
        ));
    builder.show_with_result(move |choice| match decide_handoff(true, &choice) {
        HandoffDecision::SaveAndSpawn => {
            let saved = app
                .try_state::<DesktopRuntime>()
                .map(|runtime| runtime.facade.save_project());
            match saved {
                Some(Ok(_)) => spawn_handoff_thread(app, path),
                // Saving failed: keep the current project and the session guard. This is
                // recoverable by definition, since no handoff step has run yet.
                Some(Err(e)) => show_error_dialog(
                    &app,
                    "Could not save project",
                    format!("Failed to save project: {e}\n\nThe current project is unchanged."),
                ),
                None => {}
            }
        }
        HandoffDecision::SpawnWithoutSaving => spawn_handoff_thread(app, path),
        HandoffDecision::Cancel => {}
    });
}

/// Runs [`run_warm_open_handoff`] on a named worker thread.
#[cfg(target_os = "macos")]
fn spawn_handoff_thread<R: tauri::Runtime>(app: tauri::AppHandle<R>, path: PathBuf) {
    if std::thread::Builder::new()
        .name("float-warm-open-handoff".to_owned())
        .spawn(move || run_warm_open_handoff(app, path))
        .is_err()
    {
        // Nothing has been released yet, so the current session is still valid.
        eprintln!("float-desktop: failed to spawn warm-open handoff thread");
    }
}

/// Production command surface (no diagnostic/test commands).
#[cfg(not(feature = "e2e"))]
fn base_invoke_handler() -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static
{
    tauri::generate_handler![
        commands::wait_until_ready,
        commands::apply_batch,
        commands::preview_track_param,
        commands::query_state,
        commands::reinstantiate_plugins,
        commands::subscribe_events,
        commands::import_media,
        commands::pick_audio_file,
        commands::import_media_to_track,
        commands::import_media_new_track,
        commands::cancel_import,
        commands::create_midi_clip,
        commands::save_project,
        commands::resolve_missing_media,
        commands::relink_missing_media,
        commands::query_peaks,
        commands::query_peaks_with_coverage,
        commands::query_track_meters,
        commands::query_master_meter,
        commands::query_gain_reduction_meters,
        commands::query_master_spectrum,
        commands::transport_control,
        commands::list_drafts,
        commands::list_action_registry,
        commands::edit_draft_plan,
        commands::propose_ai_batch,
        commands::retry_draft,
        commands::cancel_draft,
        commands::semantic_summary,
        commands::render_preview,
        commands::compare_preview,
        commands::clean_drafts,
        commands::refine_draft,
        commands::get_parameter_metadata,
        commands::adopt_draft,
        commands::reject_draft,
        commands::undo,
        commands::redo,
        commands::confirm_destructive,
        commands::apply_internal_arrangement_batch,
        commands::approve_http_grant,
        commands::list_http_grants,
        commands::revoke_http_grant,
        commands::set_metronome,
        commands::export_audio,
        commands::consolidate_clips,
        commands::recording_inputs,
        commands::arm_recording,
        commands::start_recording,
        commands::stop_recording,
        commands::get_app_settings,
        commands::set_app_settings,
        commands::list_loop_library,
        commands::add_loop_folder,
        commands::remove_loop_folder,
        commands::output_devices,
        commands::save_ai_secret,
        commands::delete_ai_secret,
        commands::has_ai_secret,
        commands::list_ai_models,
        commands::chat_ai,
        commands::test_ai_provider,
        commands::mcp_endpoint_info,
        commands::cancel_ai_request,
    ]
}

/// E2E command surface: base plus diagnostic/test commands.
#[cfg(feature = "e2e")]
fn e2e_invoke_handler() -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        commands::wait_until_ready,
        commands::apply_batch,
        commands::preview_track_param,
        commands::query_state,
        commands::reinstantiate_plugins,
        commands::subscribe_events,
        commands::import_media,
        commands::pick_audio_file,
        commands::import_media_to_track,
        commands::import_media_new_track,
        commands::cancel_import,
        commands::create_midi_clip,
        commands::save_project,
        commands::resolve_missing_media,
        commands::relink_missing_media,
        commands::query_peaks,
        commands::query_peaks_with_coverage,
        commands::query_track_meters,
        commands::query_master_meter,
        commands::query_gain_reduction_meters,
        commands::query_master_spectrum,
        commands::transport_control,
        commands::list_drafts,
        commands::list_action_registry,
        commands::edit_draft_plan,
        commands::propose_ai_batch,
        commands::retry_draft,
        commands::cancel_draft,
        commands::semantic_summary,
        commands::render_preview,
        commands::compare_preview,
        commands::clean_drafts,
        commands::refine_draft,
        commands::get_parameter_metadata,
        commands::adopt_draft,
        commands::reject_draft,
        commands::undo,
        commands::redo,
        commands::confirm_destructive,
        commands::apply_internal_arrangement_batch,
        commands::approve_http_grant,
        commands::list_http_grants,
        commands::revoke_http_grant,
        commands::set_metronome,
        commands::export_audio,
        commands::consolidate_clips,
        commands::recording_inputs,
        commands::arm_recording,
        commands::start_recording,
        commands::stop_recording,
        commands::get_app_settings,
        commands::set_app_settings,
        commands::list_loop_library,
        commands::add_loop_folder,
        commands::remove_loop_folder,
        commands::output_devices,
        commands::ui_health_enabled,
        commands::frontend_log,
        commands::report_ui_health,
        commands::save_ai_secret,
        commands::delete_ai_secret,
        commands::has_ai_secret,
        commands::list_ai_models,
        commands::chat_ai,
        commands::test_ai_provider,
        commands::mcp_endpoint_info,
        commands::cancel_ai_request,
    ]
}

fn initialize_desktop_runtime(
    app: tauri::AppHandle,
    launch_document: &LaunchDocument,
) -> Result<(), Box<dyn std::error::Error>> {
    debug_assert_eq!(
        std::thread::current().name(),
        Some("float-desktop-startup"),
        "desktop startup must not run on the main thread"
    );

    let selected = select_project_dir(&app, launch_document)?;
    let project_dir = selected.path;
    let force_new = selected.force_new;

    // v3 §8 Phase 1: unclean shutdown detection + autosave recovery proposal.
    let (session_guard, session_state) =
        float_persist::SessionGuard::acquire(&project_dir, now_unix_seconds())?;
    let mut session_guard = Some(session_guard);

    let ready = (|| -> Result<_, Box<dyn std::error::Error>> {
        if !force_new && session_state == float_persist::SessionState::PreviousUnclean {
            propose_autosave_recovery(&app, &project_dir)?;
        }

        let (plan, load_notice) = if force_new {
            (ProjectOpenPlan::CreateNew, None)
        } else {
            approve_load_plan(&app, &project_dir)?
        };
        let app_version = app.package_info().version.to_string();
        let (service, rt, decision) =
            open_project_service_from_plan(&project_dir, &app_version, plan)?;
        let opened_revision = service.snapshot()?.revision().get();
        let initial_saved_revision = match decision {
            float_tools::ProjectOpenDecision::Created
            | float_tools::ProjectOpenDecision::LoadedCurrent => Some(opened_revision),
            float_tools::ProjectOpenDecision::LoadedBackup => None,
        };
        let config_dir = app.path().app_config_dir()?;
        let settings_path = config_dir.join("settings.json");
        let settings = crate::settings::load_settings(&settings_path)
            .unwrap_or_else(|_| crate::settings::AppSettings::default());

        let project_sr = service.snapshot()?.project().meta().sample_rate();
        let sample_rate = settings.audio.sample_rate.unwrap_or(project_sr);
        let buffer_size = settings.audio.buffer_size.unwrap_or(256);
        let device_id = settings.audio.output_device.clone();

        // Apply metronome volume default on startup
        service
            .transport()
            .set_metronome_volume(settings.audio.metronome_volume);

        let backend = Arc::new(Mutex::new(BackendStatusView {
            state: "starting".to_owned(),
            detail: "Opening default audio output".to_owned(),
            events: Vec::new(),
            sr_mode: Default::default(),
            actual_sample_rate: None,
            actual_buffer_size: None,
        }));
        let audio = AudioHost::start(
            rt,
            device_id,
            sample_rate,
            buffer_size,
            Arc::clone(&backend),
            Arc::clone(&service),
        );
        let drafts = DraftStore::default();
        let mut tool_api = ToolApi::new_with_draft_store(
            Arc::clone(&service),
            "desktop-ui",
            float_core::PermissionLevel::ExecuteSafe,
            None,
            drafts.clone(),
        )
        .with_action_source(float_core::ActionSource::Ai);
        if let (Ok(worker), Ok(model)) = (
            std::env::var("FLOAT_ML_WORKER"),
            std::env::var("FLOAT_EMBEDDING_MODEL"),
        ) {
            tool_api = tool_api.with_embedding_worker(
                float_ml::MlWorkerSupervisor::new(float_ml::SupervisorConfig::new(&worker)),
                float_ml::EmbeddingModelSpec {
                    model_id: "desktop-embedding".to_owned(),
                    model_version: "env".to_owned(),
                    model_path: model.into(),
                },
            );
            if let Ok(param_model) = std::env::var("FLOAT_PARAM_MODEL") {
                tool_api = tool_api.with_param_model(float_ml::ParamModelSpec {
                    model_id: "audio-to-parameters".to_owned(),
                    model_version: "env".to_owned(),
                    model_path: param_model.into(),
                });
            }
        }
        let tool_api = Arc::new(tool_api);

        let mut http_tool_api = ToolApi::new_with_draft_store(
            Arc::clone(&service),
            "desktop-http",
            float_core::PermissionLevel::ProposeOnly,
            None,
            drafts.clone(),
        )
        .with_action_source(float_core::ActionSource::Mcp);
        if let (Ok(worker), Ok(model)) = (
            std::env::var("FLOAT_ML_WORKER"),
            std::env::var("FLOAT_EMBEDDING_MODEL"),
        ) {
            http_tool_api = http_tool_api.with_embedding_worker(
                float_ml::MlWorkerSupervisor::new(float_ml::SupervisorConfig::new(&worker)),
                float_ml::EmbeddingModelSpec {
                    model_id: "desktop-embedding".to_owned(),
                    model_version: "env".to_owned(),
                    model_path: model.into(),
                },
            );
            if let Ok(param_model) = std::env::var("FLOAT_PARAM_MODEL") {
                http_tool_api = http_tool_api.with_param_model(float_ml::ParamModelSpec {
                    model_id: "audio-to-parameters".to_owned(),
                    model_version: "env".to_owned(),
                    model_path: param_model.into(),
                });
            }
        }
        let http_tool_api = Arc::new(http_tool_api);

        let http_auth = HttpAuthRegistry::default();
        let http = ResidentHttpServer::start(http_tool_api, http_auth.clone())?;
        let facade = DesktopFacade::new(
            Arc::clone(&service),
            tool_api,
            project_dir.clone(),
            app_version,
            load_notice,
            initial_saved_revision,
            backend,
        );
        let bridge = BridgeServer::start(&project_dir, Arc::clone(&service), drafts, None)?;
        Ok((
            DesktopRuntime {
                audio: Mutex::new(Some(audio)),
                bridge: Mutex::new(Some(bridge)),
                http: Mutex::new(Some(http)),
                facade: facade.clone(),
                session: Mutex::new(session_guard.take()),
                http_auth,
                _service: service,
            },
            facade,
        ))
    })();

    let (runtime, facade) = match ready {
        Ok(ready) => ready,
        Err(error) => {
            if let Some(session_guard) = session_guard.take() {
                let _ = session_guard.close();
            }
            return Err(error);
        }
    };

    app.manage(runtime);
    let provider: std::sync::Arc<dyn crate::ai_provider::AiProvider> =
        std::sync::Arc::new(crate::ai_provider::RealAiProvider);
    app.manage(provider);
    app.manage(crate::ai_provider::AiRequestRegistry::new());
    app.manage(crate::secrets::AiSecretManager::new());
    spawn_autosave_timer(facade.clone());
    spawn_event_pump(app.clone(), facade);
    if let Some(window) = app.get_webview_window("main") {
        // Experimental private-WebKit-API keep-alive: OFF by default. Not proven
        // independently effective (see report §config-matrix); isolated to a
        // default-off cargo feature so production ships without the private API.
        #[cfg(feature = "experimental-webcontent-keepalive")]
        webview_tuning::keep_webcontent_alive(&window);
        window.show()?;
        window.set_focus()?;
        // Foregrounding the whole app process is a TEST-HARNESS concern only:
        // a normally launched app is already activated by LaunchServices, and
        // stealing focus unconditionally is user-hostile. Gated on an env var
        // the wdio harness sets; never fires in ordinary product launches.
        if std::env::var_os("FLOAT_TEST_ACTIVATE").is_some() {
            // Activation must run on the main (UI) thread; startup is on a worker.
            let _ = app.run_on_main_thread(webview_tuning::activate_app);
        }
    }
    Ok(())
}

fn now_unix_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// v3 §8: offers the newest valid autosave after an unclean shutdown. Accepting it
/// commits the autosave as the new current generation through the full save
/// transaction before the normal load plan runs.
fn propose_autosave_recovery<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    project_dir: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(candidate) = float_persist::latest_valid_autosave(project_dir) else {
        return Ok(());
    };
    let committed_revision = float_persist::load_project(project_dir)
        .loaded()
        .map(|loaded| loaded.revision().get());
    if committed_revision.is_some_and(|revision| candidate.revision.get() <= revision) {
        return Ok(());
    }
    let unreflected = float_persist::read_history_log(project_dir)
        .records
        .into_iter()
        .filter(|record| Some(record.revision) > committed_revision)
        .map(|record| format!("- {}", record.label))
        .collect::<Vec<_>>()
        .join("\n");
    let message = format!(
        "The previous session did not close cleanly.\n\nAn autosave with newer, unsaved work was found (revision {} vs saved {}).\nUnsaved operations:\n{}\n\nRestore the autosave?",
        candidate.revision.get(),
        committed_revision.unwrap_or(0),
        if unreflected.is_empty() {
            "(unknown)".to_owned()
        } else {
            unreflected
        },
    );
    let accepted = app
        .dialog()
        .message(&message)
        .title("Float DAW recovery")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::YesNo)
        .blocking_show();
    if !accepted {
        return Err("autosave recovery was declined".into());
    }
    float_persist::save_project(
        project_dir,
        candidate.loaded.project(),
        candidate.revision,
        candidate.loaded.app_version(),
    )?;
    Ok(())
}

/// v3 §8: rotating autosave every 2 minutes when the revision advanced.
fn spawn_autosave_timer(facade: DesktopFacade) {
    std::thread::Builder::new()
        .name("float-autosave".to_owned())
        .spawn(move || {
            let mut sequence = 0u64;
            let mut last_revision = None;
            loop {
                std::thread::sleep(Duration::from_secs(120));
                let Ok(revision) = facade.revision() else {
                    break;
                };
                if last_revision == Some(revision) {
                    continue;
                }
                sequence = sequence.wrapping_add(1);
                if facade.autosave(sequence).is_ok() {
                    last_revision = Some(revision);
                }
            }
        })
        .expect("failed to spawn autosave timer");
}

struct SelectedProject {
    path: PathBuf,
    force_new: bool,
}

fn select_project_dir<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    launch_document: &LaunchDocument,
) -> Result<SelectedProject, Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let force_new = args.iter().any(|arg| arg == "--new-project");

    let mut project_path = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--project" && i + 1 < args.len() {
            project_path = Some(PathBuf::from(&args[i + 1]));
            break;
        }
        i += 1;
    }

    if let Some(path) = project_path {
        return Ok(SelectedProject { path, force_new });
    }

    if force_new {
        let path =
            std::env::temp_dir().join(format!("float-daw-{}.floatproj", uuid::Uuid::new_v4()));
        return Ok(SelectedProject { path, force_new });
    }

    let opened_path = launch_document
        .path
        .lock()
        .ok()
        .and_then(|pending| {
            launch_document
                .ready
                .wait_timeout(pending, Duration::from_millis(800))
                .ok()
        })
        .and_then(|(mut pending, _)| pending.take());
    if let Some(path) = opened_path {
        return Ok(SelectedProject {
            path,
            force_new: false,
        });
    }

    let choice = app
        .dialog()
        .message("Create a new Float project or open an existing .floatproj project?")
        .title("Float DAW")
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::YesNoCancelCustom(
            "New Project".to_owned(),
            "Open Project".to_owned(),
            "Cancel".to_owned(),
        ))
        .blocking_show_with_result();

    let create_new = matches!(choice, MessageDialogResult::Yes)
        || matches!(&choice, MessageDialogResult::Custom(label) if label == "New Project");
    let open_existing = matches!(choice, MessageDialogResult::No)
        || matches!(&choice, MessageDialogResult::Custom(label) if label == "Open Project");
    let (path, force_new) = if create_new {
        let selected = app
            .dialog()
            .file()
            .set_title("Create Float DAW Project")
            .set_file_name("Untitled.floatproj")
            .add_filter("Float DAW Project", &["floatproj"])
            .blocking_save_file()
            .ok_or_else(|| -> Box<dyn std::error::Error> {
                "project creation was cancelled".into()
            })?;
        let mut path = selected
            .into_path()
            .map_err(|error| Box::new(error) as Box<dyn std::error::Error>)?;
        if path
            .extension()
            .is_none_or(|extension| extension != "floatproj")
        {
            path.set_extension("floatproj");
        }
        if path.exists() {
            return Err(
                "choose a new project name; replacing an existing project is not supported".into(),
            );
        }
        (path, true)
    } else if open_existing {
        let selected = app
            .dialog()
            .file()
            .set_title("Open Float DAW Project")
            .add_filter("Float DAW Project", &["floatproj"])
            .blocking_pick_file()
            .ok_or_else(|| -> Box<dyn std::error::Error> {
                "project selection was cancelled".into()
            })?;
        (
            selected
                .into_path()
                .map_err(|error| Box::new(error) as Box<dyn std::error::Error>)?,
            false,
        )
    } else {
        return Err("project selection was cancelled".into());
    };

    Ok(SelectedProject { path, force_new })
}

fn approve_load_plan<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    project_dir: &std::path::Path,
) -> Result<(ProjectOpenPlan, Option<String>), Box<dyn std::error::Error>> {
    let plan = plan_project_open(project_dir);
    match &plan {
        ProjectOpenPlan::LoadBackup { reason, .. } => {
            let notice = format!(
                "Current project state was rejected:\n{reason:?}\n\nOpen the validated backup?"
            );
            let accepted = app
                .dialog()
                .message(&notice)
                .title("Float DAW backup available")
                .kind(MessageDialogKind::Warning)
                .buttons(MessageDialogButtons::YesNo)
                .blocking_show();
            if !accepted {
                return Err("backup project selection was declined".into());
            }
            Ok((plan, Some(notice)))
        }
        ProjectOpenPlan::EnterRecovery { reason } => {
            let notice = format!(
                "Float DAW cannot safely load this project:\n{reason:?}\n\nRecovery editing is a Phase 1 task."
            );
            app.dialog()
                .message(&notice)
                .title("Project recovery required")
                .kind(MessageDialogKind::Error)
                .buttons(MessageDialogButtons::Ok)
                .blocking_show();
            Err(notice.into())
        }
        _ => Ok((plan, None)),
    }
}

fn spawn_event_pump(app: tauri::AppHandle, facade: DesktopFacade) {
    std::thread::Builder::new()
        .name("float-ui-events".to_owned())
        .spawn(move || {
            let Ok(revisions) = facade.subscribe_revisions() else {
                return;
            };
            let draft_changes = facade.subscribe_drafts();
            let Ok(mut projection) = facade.ui_event_projection() else {
                return;
            };
            let backend_status = facade.backend_status();
            let mut backend = None;
            let mut transport = None;
            let mut plugin_health = Vec::new();
            let mut projection_stale = false;
            let mut health_poll_tick = 0u8;
            const PLUGIN_HEALTH_POLL_TICKS: u8 = 15; // approximately once per second
            loop {
                while let Ok(revision) = revisions.try_recv() {
                    let _ = app.emit(
                        commands::event_name(),
                        DesktopEvent::Revision {
                            revision: revision.get(),
                            // The frontend fetches the authoritative state for this revision;
                            // carrying a second history projection here only duplicated work.
                            summary: None,
                        },
                    );
                    projection_stale = true;
                }
                // Tempo/meter conversion only changes with project revisions. Retry a failed
                // refresh without stopping transport delivery; the previous immutable
                // projection remains safe until the Service becomes available again.
                if projection_stale && let Ok(next) = facade.ui_event_projection() {
                    projection = next;
                    projection_stale = false;
                }
                let mut drafts_changed = false;
                while draft_changes.try_recv().is_ok() {
                    drafts_changed = true;
                }
                if drafts_changed && let Ok(drafts) = facade.list_drafts() {
                    let _ = app.emit(
                        commands::event_name(),
                        DesktopEvent::DraftsChanged { drafts },
                    );
                }
                let current_transport = facade.query_ui_transport(&projection);
                if transport.as_ref() != Some(&current_transport) {
                    let _ = app.emit(
                        commands::event_name(),
                        DesktopEvent::Transport {
                            transport: current_transport.clone(),
                        },
                    );
                    transport = Some(current_transport);
                }
                if health_poll_tick == 0
                    && let Ok(current_health) = facade.query_ui_plugin_health()
                    && current_health != plugin_health
                {
                    let _ = app.emit(
                        commands::event_name(),
                        DesktopEvent::PluginHealth {
                            plugin_health: current_health.clone(),
                        },
                    );
                    plugin_health = current_health;
                }
                health_poll_tick = (health_poll_tick + 1) % PLUGIN_HEALTH_POLL_TICKS;
                let current_backend = backend_status.lock().ok().map(|status| status.clone());
                if current_backend
                    .as_ref()
                    .is_some_and(|status| backend.as_ref() != Some(status))
                {
                    let current_backend = current_backend.expect("checked as some");
                    let _ = app.emit(
                        commands::event_name(),
                        DesktopEvent::Backend {
                            backend: current_backend.clone(),
                        },
                    );
                    backend = Some(current_backend);
                }
                std::thread::sleep(Duration::from_millis(66));
            }
        })
        .expect("failed to spawn UI event pump");
}
