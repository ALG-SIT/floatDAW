#![deny(missing_docs)]
// Unsafe is denied crate-wide; `webview_tuning` opts back in for the scoped
// objc2 calls needed to tune WKWebView scheduling (see module docs).
#![deny(unsafe_code)]

//! Tauri single-webview shell for Float DAW Phase 0.

mod acp;
mod agent_adapter;
mod agent_music_operations;
mod agent_plugin_computer;
mod agent_plugin_presets;
mod agent_runtime_operations;
mod agent_sound_recording;
mod agent_trace;
mod agent_track_presets;
mod agent_visual;
mod ai_planning;
/// AI provider clients and types.
pub mod ai_provider;
/// Reasoning levels per provider and model.
pub mod ai_reasoning;
mod ai_reply_style;
pub mod ai_tools;
mod app_update;
mod appearance;
/// Automation RPC server (headless mode, or the GUI shell with `--automation`).
pub mod automation;
/// Shell-independent runtime construction and startup policies.
pub mod boot;
/// ChatGPT plan Responses contracts.
pub(crate) mod chatgpt_auth;
pub mod chatgpt_plan;
mod command_core;
mod commands;
mod conversation_log;
pub mod engine_policy;
/// Backend event delivery abstraction.
pub mod events;
mod facade;
mod factory_instruments;
mod factory_kit;
/// Headless (no window, no Tauri) entry point.
pub mod headless;
mod hub_handoff;
/// Launch argument parsing.
pub mod launch;
mod loop_search;
mod loop_waveform;
#[cfg(target_os = "macos")]
mod macos_terminate;
mod model_download;
mod musical_typing;
mod native_plugin_editors;
mod partner;
/// Projectless plug-in catalog and discovery lifecycle.
pub mod plugin_catalog;
mod plugin_editors;
mod plugin_presets;
mod plugin_sound_library;
pub(crate) mod retired_data;
mod runtime;
mod sample_musical;
/// Secure storage for credentials and API keys.
pub mod secrets;
/// Application settings management.
pub mod settings;
mod sound_capture;
mod sound_embedding;
mod tauri_events;
mod transport_toggle;
mod webview_tuning;
/// Debounced single-worker persistence for the main-window geometry.
mod window_geometry;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use float_engine::EngineServiceThread;
use float_engine::ProjectEditGate;
use float_tools::{BridgeServer, HttpAuthRegistry};
use serde::Serialize;
use tauri::{Emitter, Manager};

use crate::boot::{
    BootOptions, BootedRuntime, RecoveryChoice, StartupPrompter, boot_runtime, now_unix_seconds,
};
use crate::events::EventSink;
use crate::launch::LaunchArgs;
use tauri_plugin_dialog::{
    DialogExt, MessageDialogButtons, MessageDialogKind, MessageDialogResult,
};

pub use tauri_events::TauriSink;

pub use facade::{
    BackendStatusView, DesktopError, DesktopFacade, DesktopStateView, HistoryMoveView,
    ImportFileInfo, ImportFileKind, ImportTempoApplied, ImportTempoSource, MusicalPositionView,
    PluginBusEndpointView, PluginBusLayoutView, TransportAction, TransportView,
};

use runtime::AudioHost;

pub use runtime::{AudioMode, ResidentHttpServer};

/// Resolves the application settings directory, with an isolated test override.
pub(crate) fn config_dir_for_app<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Result<PathBuf, String> {
    if let Some(dir) = std::env::var_os("FLOAT_CONFIG_DIR") {
        return Ok(PathBuf::from(dir));
    }
    app.path()
        .app_config_dir()
        .map_err(|error| error.to_string())
}

fn window_state_path<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Option<PathBuf> {
    config_dir_for_app(app)
        .ok()
        .map(|dir| dir.join("window_geometry.json"))
}

fn load_window_geometry<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Option<crate::window_geometry::WindowGeometry> {
    let path = window_state_path(app)?;
    crate::window_geometry::load_from_path(&path)
}

/// Resolves the geometry file and spawns the single debounced persister worker.
///
/// The returned handle is cheap to clone across the resize closure and must be
/// flushed/shut down from `RunEvent::Exit` (see `GeometryPersister::shutdown`).
/// Returns `None` only when the config directory cannot be resolved.
fn spawn_geometry_persister<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> Option<std::sync::Arc<crate::window_geometry::GeometryPersister>> {
    let path = window_state_path(app)?;
    Some(crate::window_geometry::GeometryPersister::new(path))
}

/// Lifecycle phase of the project startup hub.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StartupPhase {
    /// The project hub is waiting for a project choice.
    Hub,
    /// A selected project is being loaded.
    Loading,
    /// A project runtime is ready.
    Ready,
    /// Loading failed; the hub remains usable.
    Error,
}

/// Serializable startup lifecycle view returned to the shell.
#[derive(Clone, Debug, Serialize)]
pub struct StartupState {
    /// Current startup lifecycle phase.
    pub phase: StartupPhase,
    /// Launch requested dialog-free operation, including the frontend welcome screen.
    pub non_interactive: bool,
    /// Last startup error, if any.
    pub error: Option<String>,
}

/// Project choice submitted by the startup hub.
#[derive(Clone, Debug)]
pub enum StartupProjectKind {
    /// Create a new project at the selected path.
    New,
    /// Open an existing project at the selected path.
    Open,
}

/// Shared startup selection state between the shell and worker.
#[derive(Default)]
pub struct LaunchDocument {
    path: Mutex<Option<SelectedProject>>,
    ready: Condvar,
    state: Mutex<StartupState>,
    hub_handoff: Mutex<Option<hub_handoff::ChildGate>>,
}

impl Default for StartupState {
    fn default() -> Self {
        Self {
            phase: StartupPhase::Loading,
            non_interactive: false,
            error: None,
        }
    }
}

impl LaunchDocument {
    fn dialogs_allowed_for_update(&self) -> bool {
        self.state.lock().is_ok_and(|state| !state.non_interactive)
    }

    fn ensure_hub_committed(&self) -> Result<(), String> {
        let mut gate = self
            .hub_handoff
            .lock()
            .map_err(|_| "hub handoff unavailable")?;
        if let Some(gate) = gate.as_mut()
            && !gate
                .selection_allowed()
                .map_err(|_| "could not confirm hub handoff")?
        {
            return Err("The project hub is still connecting. Please try again shortly.".into());
        }
        Ok(())
    }

    fn frontend_startup_state(&self) -> Result<StartupState, String> {
        let state = self.state();
        if state.phase == StartupPhase::Hub {
            let mut gate = self
                .hub_handoff
                .lock()
                .map_err(|_| "hub handoff unavailable")?;
            if let Some(gate) = gate.as_mut() {
                gate.observe_ready()
                    .map_err(|_| "could not acknowledge hub readiness")?;
                gate.selection_allowed()
                    .map_err(|_| "could not confirm hub handoff")?;
            }
        }
        Ok(state)
    }

    pub(crate) fn prepare_project(
        &self,
        path: PathBuf,
        prepare: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        self.ensure_hub_committed()?;
        {
            let mut state = self.state.lock().map_err(|_| "startup state unavailable")?;
            if !matches!(state.phase, StartupPhase::Hub | StartupPhase::Error) {
                return Err("project selection is already in progress".into());
            }
            state.phase = StartupPhase::Loading;
            state.error = None;
        }
        // Disk copying is outside state locks and the audio callback. While it
        // runs, Loading excludes another selection; the worker has no path yet.
        if let Err(error) = prepare() {
            self.set_state(StartupPhase::Error, Some(error.clone()));
            return Err(error);
        }
        let mut pending = self
            .path
            .lock()
            .map_err(|_| "startup selection unavailable")?;
        *pending = Some(SelectedProject {
            path,
            force_new: false,
        });
        drop(pending);
        self.ready.notify_all();
        Ok(())
    }

    pub(crate) fn set_state(&self, phase: StartupPhase, error: Option<String>) {
        if let Ok(mut state) = self.state.lock() {
            state.phase = phase;
            state.error = error;
        }
        self.ready.notify_all();
    }

    pub(crate) fn state(&self) -> StartupState {
        self.state
            .lock()
            .map(|state| state.clone())
            .unwrap_or_else(|_| StartupState {
                phase: StartupPhase::Error,
                non_interactive: false,
                error: Some("startup state unavailable".to_owned()),
            })
    }

    pub(crate) fn choose(&self, path: PathBuf, kind: StartupProjectKind) -> Result<(), String> {
        self.ensure_hub_committed()?;
        if path.as_os_str().is_empty() {
            return Err("project path is empty".to_owned());
        }
        let path = match kind {
            StartupProjectKind::Open => resolve_project_open_path(path),
            StartupProjectKind::New => path,
        };
        let mut startup_state = self
            .state
            .lock()
            .map_err(|_| "startup state lock poisoned".to_owned())?;
        if startup_state.phase != StartupPhase::Hub && startup_state.phase != StartupPhase::Error {
            return Err(
                "startup project selection is not available in the current phase".to_owned(),
            );
        }
        let mut pending = self
            .path
            .lock()
            .map_err(|_| "startup selection lock poisoned".to_owned())?;
        if pending.is_some() {
            return Err("startup project selection is already pending".to_owned());
        }
        if matches!(kind, StartupProjectKind::New) {
            match std::fs::symlink_metadata(&path) {
                Ok(_) => {
                    return Err(
                        "choose a new project name; replacing an existing project is not supported"
                            .to_owned(),
                    );
                }
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("cannot reserve new project path: {error}"));
                }
                Err(_) => {}
            }
            // An empty file reserves a single-file project on every OS (ADR 0108); boot
            // packs the first commit into it.
            std::fs::File::create_new(&path)
                .map(drop)
                .map_err(|error| format!("cannot reserve new project path: {error}"))?;
        } else if !is_existing_project(&path) {
            return Err("the selected path is not an existing Float project".to_owned());
        }
        *pending = Some(SelectedProject {
            path,
            force_new: matches!(kind, StartupProjectKind::New),
        });
        startup_state.phase = StartupPhase::Loading;
        startup_state.error = None;
        drop(pending);
        drop(startup_state);
        self.ready.notify_all();
        Ok(())
    }
}

/// Returns true for a directory-form project or a single-file project container.
pub(crate) fn is_existing_project(path: &Path) -> bool {
    if path.is_file() {
        return float_persist::container::is_project_container(path);
    }
    path.is_dir()
        && ["project.json", "project.json.bak", "manifests/current.json"]
            .iter()
            .any(|name| path.join(name).is_file())
}

/// Maps a path chosen for opening onto its `.floatproj` directory.
///
/// A legacy directory-form project (old macOS packages, folder projects) cannot be picked
/// as one file by the native dialog, so users may pick a file inside it (e.g.
/// `project.json`) instead of the directory itself. Paths
/// that do not name a known project file are returned unchanged and validated later.
pub(crate) fn resolve_project_open_path(path: PathBuf) -> PathBuf {
    if !path.is_file() {
        return path;
    }
    let file_name = path.file_name().and_then(|name| name.to_str());
    let parent = path.parent();
    let project_dir = match file_name {
        Some("project.json" | "project.json.bak") => parent,
        Some("current.json")
            if parent
                .and_then(Path::file_name)
                .is_some_and(|name| name == "manifests") =>
        {
            parent.and_then(Path::parent)
        }
        _ => None,
    };
    match project_dir {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => path,
    }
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
        project_path: Option<&std::path::Path>,
    ) -> Result<(), Self::Error>;

    /// A successor whose termination could not be confirmed forbids session rollback.
    fn successor_cleanup_failed(&self) -> bool {
        false
    }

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
    if env.successor_cleanup_failed() {
        return HandoffFailure::Fatal(format!(
            "{cause} The successor could not be stopped safely; the session cannot be restored."
        ));
    }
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
    project_path: Option<&std::path::Path>,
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
    pub(crate) acp: acp::AcpHost,
    pub(crate) audio: Mutex<Option<AudioHost>>,
    pub(crate) bridge: Mutex<Option<BridgeServer>>,
    pub(crate) http: Mutex<Option<ResidentHttpServer>>,
    pub(crate) facade: DesktopFacade,
    pub(crate) session: Mutex<Option<float_persist::SessionGuard>>,
    pub(crate) http_auth: HttpAuthRegistry,
    pub(crate) _service: Arc<EngineServiceThread>,
    pub(crate) shutdown_requested: Arc<std::sync::atomic::AtomicBool>,
    pub(crate) background_threads: Mutex<Vec<std::thread::JoinHandle<()>>>,
    pub(crate) shutdown_lock: Mutex<()>,
    /// Automation subscribers to mirror shell-initiated progress events into (when enabled).
    pub(crate) mirror_sink: Mutex<Option<Arc<dyn crate::events::DynEventSink>>>,
    pub(crate) catalog: crate::plugin_catalog::PluginCatalogManager,
    pub(crate) drafts: float_tools::DraftStore,
    pub(crate) agent_adapter: Arc<crate::agent_adapter::DesktopAgentAdapter>,
}

impl DesktopRuntime {
    /// Installs a secondary sink that every shell-initiated progress event is mirrored to.
    pub fn set_mirror_sink(&self, sink: Arc<dyn crate::events::DynEventSink>) {
        if let Ok(mut slot) = self.mirror_sink.lock() {
            *slot = Some(sink);
        }
    }

    /// Wraps a shell sink so progress events also reach automation subscribers.
    pub fn sink_with<S: EventSink>(&self, primary: S) -> crate::events::FanOutSink<S> {
        let secondary = self.mirror_sink.lock().ok().and_then(|slot| slot.clone());
        crate::events::FanOutSink::new(primary, secondary)
    }

    /// Returns the facade every shell (Tauri, headless, automation) drives.
    pub fn facade(&self) -> &DesktopFacade {
        &self.facade
    }

    /// Returns the engine service thread handle (for output-tap capture and metrics).
    pub fn service(&self) -> &Arc<EngineServiceThread> {
        &self._service
    }

    /// Returns the resident HTTP MCP grant registry.
    pub fn http_auth(&self) -> &HttpAuthRegistry {
        &self.http_auth
    }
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
        let now = crate::boot::now_unix_seconds();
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
    /// Stops project-writing imports and the sound-library probe worker before release.
    ///
    /// Must run before `close_session`: once the guard is gone another process may open the
    /// project, and an import worker still writing proxies or peaks into it would corrupt
    /// media the new owner is reading. Sound probes are cancelled without joining their
    /// potentially slow isolated renderer; they only retain the app-level sound library.
    pub fn shutdown_imports(&self) {
        self.facade.shutdown_imports();
        self.facade.shutdown_sound_capture();
    }

    /// Stops runtime-owned workers and retires plugin hosts before releasing the project lock.
    pub fn shutdown(&self) -> Result<(), String> {
        self.shutdown_runtime(true)
    }

    fn shutdown_runtime(&self, release_session: bool) -> Result<(), String> {
        let _shutdown = self
            .shutdown_lock
            .lock()
            .map_err(|error| format!("runtime shutdown lock poisoned: {error}"))?;
        // Stop both project-writing imports and the independent plug-in probe worker before
        // releasing the engine or session lock. Cancellation waits at most 250 ms for an
        // active worker; isolated probes cannot mutate the live project.
        self.shutdown_imports();
        // A single-file project's working copy is only scratch space once everything is
        // packed; keep it whenever unsaved work (or a handed-off session) may need it.
        let discard_working_copy = release_session
            && self.facade.container().is_some()
            && matches!(self.facade.has_unsaved_changes(), Ok(false))
            && self.session.lock().is_ok_and(|session| session.is_some());
        self.shutdown_requested
            .store(true, std::sync::atomic::Ordering::Release);
        self.acp.close();
        let mut shutdown_error = None;
        let workers = match self.background_threads.lock() {
            Ok(mut workers) => workers.drain(..).collect::<Vec<_>>(),
            Err(error) => {
                shutdown_error = Some(format!("background worker lock poisoned: {error}"));
                error.into_inner().drain(..).collect::<Vec<_>>()
            }
        };
        for worker in workers {
            worker.thread().unpark();
            if worker.join().is_err() && shutdown_error.is_none() {
                shutdown_error = Some("background worker panicked during shutdown".to_owned());
            }
        }
        macro_rules! take_runtime_resource {
            ($slot:expr, $name:literal) => {
                match $slot.lock() {
                    Ok(mut value) => {
                        value.take();
                    }
                    Err(error) => {
                        error.into_inner().take();
                        if shutdown_error.is_none() {
                            shutdown_error = Some(concat!($name, " lock poisoned").to_owned());
                        }
                    }
                }
            };
        }
        take_runtime_resource!(self.audio, "audio host");
        take_runtime_resource!(self.bridge, "bridge");
        take_runtime_resource!(self.http, "HTTP server");
        let service_stopped = match self._service.shutdown_shared() {
            Ok(_) => true,
            Err(error) => {
                if shutdown_error.is_none() {
                    shutdown_error = Some(format!("failed to stop engine service: {error}"));
                }
                false
            }
        };
        if let Err(error) = self.facade.clear_preview_audio_cache()
            && shutdown_error.is_none()
        {
            shutdown_error = Some(format!("failed to clear preview audio cache: {error}"));
        }
        if release_session && service_stopped && shutdown_error.is_none() {
            match self.close_session() {
                Ok(()) if discard_working_copy => {
                    float_persist::container::discard_work_dir(self.facade.project_dir());
                }
                Ok(()) => {}
                Err(error) => shutdown_error = Some(error),
            }
        }
        shutdown_error.map_or(Ok(()), Err)
    }

    pub(crate) fn register_background_thread(&self, worker: std::thread::JoinHandle<()>) {
        match self.background_threads.lock() {
            Ok(mut workers) => workers.push(worker),
            Err(error) => {
                self.shutdown_requested
                    .store(true, std::sync::atomic::Ordering::Release);
                for existing in error.into_inner().drain(..) {
                    existing.thread().unpark();
                    let _ = existing.join();
                }
                worker.thread().unpark();
                let _ = worker.join();
            }
        }
    }
}

impl Drop for DesktopRuntime {
    fn drop(&mut self) {
        self.drafts.clear_agent_adapter();
        let _ = self.shutdown_runtime(false);
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum DesktopEvent {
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
    SaveStatus {
        status: crate::facade::SaveStatusView,
    },
    PluginHealth {
        plugin_health: Vec<float_tools::PluginHealthView>,
    },
    Backend {
        backend: BackendStatusView,
    },
}

/// Keeps the VST3 scan cache in the settings directory. It used to live in
/// the system temporary folder, which macOS empties on restart: every VST3
/// plug-in in a project then failed to load until the next scan, while the
/// plug-in catalog still listed it as available.
fn use_persistent_vst3_scan_cache() {
    let directory = headless::config_dir();
    if std::fs::create_dir_all(&directory).is_err() {
        return;
    }
    // Carry over a cache written to the temporary folder by an older build.
    for name in ["float-vst3-scan-cache.json", "float-vst3-blacklist.json"] {
        let target = directory.join(name);
        let legacy = std::env::temp_dir().join(name);
        if !target.exists() && legacy.is_file() {
            let _ = std::fs::copy(&legacy, &target);
        }
    }
    float_plugin::use_vst3_cache_dir(directory);
}

/// Builds and runs the Phase 0 desktop application.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "macos")]
    if tauri::is_dev()
        && let Some(code) = handoff_supervisor::run_if_requested(std::env::args_os())
    {
        std::process::exit(code);
    }
    use_persistent_vst3_scan_cache();
    let args = match LaunchArgs::from_process() {
        Ok(args) => args,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::exit(2);
        }
    };

    if args.mcp_stdio {
        let proj_path = args.project.clone().expect("validated by LaunchArgs");
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        if let Err(error) = rt.block_on(float_tools::run_mcp_stdio_server(proj_path, args.no_audio))
        {
            eprintln!("float-desktop mcp error: {error}");
            std::process::exit(1);
        }
        std::process::exit(0);
    }

    if args.headless {
        match headless::run_headless(&args) {
            Ok(()) => std::process::exit(0),
            Err(error) => {
                eprintln!("Float DAW headless startup aborted: {error}");
                std::process::exit(1);
            }
        }
    }

    let hub_gate = hub_handoff::ChildGate::from_env();
    let launch_document = Arc::new(LaunchDocument {
        hub_handoff: Mutex::new(hub_gate),
        ..LaunchDocument::default()
    });
    let handoff_successor = Arc::new(HandoffSuccessor::default());
    let handoff_windows = Arc::new(HandoffWindows::default());
    if let Ok(mut state) = launch_document.state.lock() {
        state.non_interactive = !args.dialogs_allowed();
    }
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(Arc::clone(&launch_document))
        .manage(Arc::clone(&handoff_successor))
        .manage(Arc::clone(&handoff_windows))
        .manage(Arc::new(CloseInProgress::default()))
        .manage(app_update::AppUpdater::default())
        .manage(HandoffAudioPolicy {
            no_audio: args.no_audio,
        })
        .manage(crate::native_plugin_editors::NativeEditors::default());
    let builder = manage_app_level_state(builder);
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
    let startup_args = args.clone();
    let exit_code = builder
        .on_menu_event(|app, event| {
            let action = event.id().as_ref();
            if action == "app.quit" {
                if app.try_state::<Arc<DesktopRuntime>>().is_some() {
                    begin_close(app.clone());
                } else {
                    app.exit(0);
                }
            } else if NATIVE_MENU_ACTIONS.contains(&action) {
                if matches!(action, "edit.undo" | "edit.redo" | "edit.select_all") {
                    if let Some(window) = app
                        .webview_windows()
                        .into_values()
                        .find(|window| window.is_focused().unwrap_or(false))
                    {
                        let _ = app.emit_to(
                            window.label(),
                            "float://native-menu-action",
                            action.to_owned(),
                        );
                    }
                } else {
                    let _ = app.emit_to("main", "float://native-menu-action", action.to_owned());
                }
            }
        })
        .setup(move |app| {
            let app_handle = app.handle().clone();
            #[cfg(target_os = "macos")]
            macos_terminate::install(&app_handle)?;
            // The menu reads settings through the path resolver, which Tauri
            // only manages after the builder's menu hook has already run.
            app.set_menu(build_native_menu(&app_handle)?)?;
            #[cfg(float_update_test_feed)]
            app_update::test_feed::drive(&app_handle);
            if let Some(window) = app.get_webview_window("main") {
                if let Some(geom) = load_window_geometry(&app_handle)
                    && geom.width.is_finite()
                    && geom.height.is_finite()
                    && (960.0..=16_384.0).contains(&geom.width)
                    && (640.0..=16_384.0).contains(&geom.height)
                {
                    let _ = window.set_size(tauri::LogicalSize::new(geom.width, geom.height));
                }
                // Single bounded worker coalesces the resize burst; the handler
                // itself performs no filesystem I/O (see `window_geometry`).
                let geometry = spawn_geometry_persister(&app_handle);
                if let Some(geometry) = geometry.as_ref() {
                    app.manage(std::sync::Arc::clone(geometry));
                }
                let win = window.clone();
                let close_app = app_handle.clone();
                window.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event
                        && close_app.try_state::<Arc<DesktopRuntime>>().is_some()
                        && !close_app
                            .state::<Arc<CloseInProgress>>()
                            .approved
                            .load(std::sync::atomic::Ordering::Acquire)
                    {
                        api.prevent_close();
                        begin_close(close_app.clone());
                    }
                    if let tauri::WindowEvent::Resized(_) = event
                        && let (Ok(size), Ok(scale)) = (win.inner_size(), win.scale_factor())
                        && let Some(geometry) = geometry.as_ref()
                    {
                        let logical = size.to_logical::<f64>(scale);
                        geometry.request_save(crate::window_geometry::WindowGeometry::new(
                            logical.width,
                            logical.height,
                        ));
                    }
                    // Flush the latest coalesced size when the window goes away, so
                    // durability never depends on the debounced worker winning a race
                    // with process exit. `shutdown` is idempotent; the owner may still
                    // call it (or `flush`) from `RunEvent::Exit` as backup.
                    if matches!(event, tauri::WindowEvent::Destroyed)
                        && let Some(geometry) = geometry.as_ref()
                    {
                        geometry.shutdown();
                    }
                });
            }
            let startup_document = Arc::clone(&startup_document);
            let startup_args = startup_args.clone();
            std::thread::Builder::new()
                .name("float-desktop-startup".to_owned())
                .spawn(move || {
                    if let Err(error) = initialize_desktop_runtime(
                        app_handle.clone(),
                        &startup_args,
                        &startup_document,
                    ) {
                        eprintln!("Float DAW desktop startup aborted: {error}");
                        app_handle.exit(0);
                    }
                })
                .expect("failed to spawn desktop startup thread");
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build Float DAW desktop")
        .run_return(move |app_handle, event| {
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
                    if app_handle.try_state::<Arc<DesktopRuntime>>().is_some() {
                        begin_warm_open_handoff(app_handle.clone(), path);
                    } else if matches!(
                        launch_document.state().phase,
                        StartupPhase::Hub | StartupPhase::Error
                    ) {
                        let _ = launch_document.choose(path, StartupProjectKind::Open);
                    }
                }
            }
            if let tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::Destroyed,
                ..
            } = &event
                && let Some(code) = handoff_windows.destroyed(label)
            {
                app_handle.exit(code);
            }
            if let tauri::RunEvent::ExitRequested {
                code: None, api, ..
            } = &event
                && app_handle.try_state::<Arc<DesktopRuntime>>().is_some()
                && !app_handle
                    .state::<Arc<CloseInProgress>>()
                    .approved
                    .load(std::sync::atomic::Ordering::Acquire)
            {
                api.prevent_exit();
                begin_close(app_handle.clone());
            }
            if let tauri::RunEvent::Exit = event {
                if let Some(document) = app_handle.try_state::<Arc<LaunchDocument>>()
                    && let Ok(mut gate) = document.hub_handoff.lock()
                {
                    gate.take();
                }
                if let Some(geometry) =
                    app_handle.try_state::<Arc<crate::window_geometry::GeometryPersister>>()
                {
                    geometry.shutdown();
                }
                if let Some(editors) =
                    app_handle.try_state::<crate::native_plugin_editors::NativeEditors>()
                {
                    editors.shutdown();
                }
                if let Some(server) = app_handle.try_state::<crate::automation::AutomationServer>()
                {
                    server.remove_discovery();
                }
                if let Some(registry) =
                    app_handle.try_state::<crate::ai_provider::AiRequestRegistry>()
                {
                    registry.cancel_all();
                }
                if let Some(runtime) = app_handle.try_state::<Arc<DesktopRuntime>>() {
                    let _ = runtime.shutdown();
                }
            }
        });
    // Tauri CLI owns Vite for exactly as long as its original app process lives.
    // Finish normal Tauri/runtime cleanup first, then keep that process alive until
    // its successor closes. Waiting inside the event callback would block WebView
    // teardown and retain the old project's native resources.
    #[cfg(target_os = "macos")]
    if tauri::is_dev() {
        handoff_successor.exec_supervisor();
    }
    handoff_successor.wait();
    std::process::exit(exit_code);
}

#[cfg(target_os = "macos")]
mod handoff_supervisor;

/// Tracks a development handoff without keeping the old Tauri event loop alive.
#[derive(Default)]
struct HandoffSuccessor {
    child: Mutex<Option<std::process::Child>>,
    cleanup_failed: std::sync::atomic::AtomicBool,
}

impl HandoffSuccessor {
    fn spawn_ready_hub(
        &self,
        command: &mut std::process::Command,
        development: bool,
    ) -> Result<(), String> {
        let mut child = self.child.lock().map_err(|_| "handoff lock poisoned")?;
        if child.is_some() {
            return Err("a project handoff is already in progress".into());
        }
        let successor =
            hub_handoff::spawn_hub(command, Duration::from_secs(180)).map_err(|error| {
                self.cleanup_failed.store(
                    error.child_may_be_alive,
                    std::sync::atomic::Ordering::Release,
                );
                error.to_string()
            })?;
        if development {
            *child = Some(successor);
        }
        Ok(())
    }

    fn spawn(&self, command: &mut std::process::Command, development: bool) -> Result<(), String> {
        // Acquire before spawning: any failure must leave the existing handoff
        // rollback path in charge, without an untracked successor process.
        let mut child = self.child.lock().map_err(|_| "handoff lock poisoned")?;
        if child.is_some() {
            return Err("a project handoff is already in progress".into());
        }
        let successor = command.spawn().map_err(|error| error.to_string())?;
        if development {
            *child = Some(successor);
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn exec_supervisor(&self) {
        let child = self
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(child) = child.as_ref() {
            handoff_supervisor::exec_or_hide(std::env::current_exe(), child.id());
        }
    }

    fn wait(&self) {
        let child = self
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(mut child) = child {
            // A successful spawn already transferred the session. The old app
            // must stay closed even if waiting for its successor fails.
            if let Err(error) = child.wait() {
                eprintln!("Could not wait for the project handoff process: {error}");
            }
        }
    }
}

/// Audio-device policy survives transitions to the hub and other projects.
struct HandoffAudioPolicy {
    no_audio: bool,
}

fn handoff_command(
    exe: &std::path::Path,
    project_path: Option<&std::path::Path>,
    no_audio: bool,
) -> std::process::Command {
    let mut command = std::process::Command::new(exe);
    command.env_remove(hub_handoff::HANDOFF_ENV);
    if let Some(project_path) = project_path {
        command.arg("--project").arg(project_path);
    }
    if no_audio {
        command.arg("--no-audio");
    }
    command
}

#[derive(Default)]
struct HandoffWindows {
    pending: Mutex<Option<(std::collections::HashSet<String>, i32)>>,
}

impl HandoffWindows {
    fn begin(&self, labels: impl IntoIterator<Item = String>, code: i32) -> bool {
        let labels: std::collections::HashSet<_> = labels.into_iter().collect();
        if labels.is_empty() {
            return false;
        }
        *self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((labels, code));
        true
    }

    fn destroyed(&self, label: &str) -> Option<i32> {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (labels, _) = pending.as_mut()?;
        if !labels.remove(label) || !labels.is_empty() {
            return None;
        }
        pending.take().map(|(_, code)| code)
    }
}

fn request_development_handoff_exit<W>(
    windows: impl IntoIterator<Item = (String, W)>,
    state: &HandoffWindows,
    code: i32,
    mut destroy: impl FnMut(W),
    exit: impl FnOnce(),
) {
    let windows: Vec<_> = windows.into_iter().collect();
    if !state.begin(windows.iter().map(|(label, _)| label.clone()), code) {
        exit();
        return;
    }
    for (_, window) in windows {
        destroy(window);
    }
}

/// Real-process implementation of [`HandoffEnv`].
///
/// Holds owned handles only, so it can be constructed on the worker thread that actually runs
/// the handoff rather than borrowing anything from the main-thread event callback.
struct TauriHandoffEnv<'a, R: tauri::Runtime> {
    runtime: &'a DesktopRuntime,
    app_handle: &'a tauri::AppHandle<R>,
}

/// Keeps native-editor admission and the serialized project mutation gate closed through handoff.
struct HandoffEditLease {
    gate: Option<ProjectEditGate>,
    editors: native_plugin_editors::NativeEditors,
    facade: DesktopFacade,
    agent_adapter: Arc<crate::agent_adapter::DesktopAgentAdapter>,
    release_on_drop: bool,
}

impl HandoffEditLease {
    fn seal(&self) -> Result<(), String> {
        self.gate
            .as_ref()
            .ok_or_else(|| "project handoff gate is no longer active".to_owned())?
            .seal_for_handoff()
            .map_err(|error| error.to_string())
    }

    fn keep_frozen_for_exit(mut self) {
        if let Some(gate) = self.gate.take() {
            gate.keep_frozen();
        }
        self.release_on_drop = false;
        // The process is exiting, so editor admission remains closed as well.
    }
}

impl Drop for HandoffEditLease {
    fn drop(&mut self) {
        if !self.release_on_drop {
            return;
        }
        if let Some(gate) = self.gate.take() {
            // Explicit release waits for Service ordering before native editors may reopen.
            if gate.release().is_err() {
                return;
            }
        }
        if !self.facade.resume_imports_after_handoff() {
            return;
        }
        let _ = self.agent_adapter.set_handoff_active(false);
        self.editors.end_handoff();
    }
}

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
        self.runtime.facade.pause_imports_for_handoff();
        // Retire every transport ticket and queued press of this project before the successor can open it.
        self.runtime.facade.transport_seal_for_handoff();
        self.runtime.close_session()
    }

    fn reacquire_session(&self) -> Result<(), Self::Error> {
        // Admission reopens only once the session guard is back; a failed reacquire stays sealed.
        self.runtime.reacquire_session()?;
        self.runtime.facade.transport_reopen_after_handoff();
        Ok(())
    }

    fn current_exe(&self) -> Result<std::path::PathBuf, Self::Error> {
        std::env::current_exe().map_err(|e| e.to_string())
    }

    fn spawn_child(
        &self,
        exe: &std::path::Path,
        project_path: Option<&std::path::Path>,
    ) -> Result<(), Self::Error> {
        let no_audio = self.app_handle.state::<HandoffAudioPolicy>().no_audio;
        let mut command = handoff_command(exe, project_path, no_audio);
        let successor = self.app_handle.state::<Arc<HandoffSuccessor>>();
        if project_path.is_none() {
            successor.spawn_ready_hub(&mut command, tauri::is_dev())
        } else {
            successor.spawn(&mut command, tauri::is_dev())
        }
    }

    fn successor_cleanup_failed(&self) -> bool {
        self.app_handle
            .state::<Arc<HandoffSuccessor>>()
            .cleanup_failed
            .load(std::sync::atomic::Ordering::Acquire)
    }

    fn exit(&self, code: i32) {
        self.app_handle
            .state::<Arc<CloseInProgress>>()
            .approved
            .store(true, std::sync::atomic::Ordering::Release);
        if tauri::is_dev() {
            let app = self.app_handle.clone();
            if self
                .app_handle
                .run_on_main_thread(move || {
                    // Destroy is queued by Wry. Keep the loop alive until the
                    // native Destroyed events arrive; only then request exit.
                    // Wry may independently exit after its last window event.
                    request_development_handoff_exit(
                        app.webview_windows(),
                        &app.state::<Arc<HandoffWindows>>(),
                        code,
                        |window| {
                            if let Err(error) = window.destroy() {
                                eprintln!("Could not destroy handoff window: {error}");
                            }
                        },
                        || app.exit(code),
                    );
                })
                .is_ok()
            {
                return;
            }
        }
        self.app_handle.exit(code);
    }
}

/// Shows a non-blocking error dialog. Safe to call from the main thread.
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
fn run_warm_open_handoff<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    path: Option<PathBuf>,
    lease: HandoffEditLease,
) {
    // Runtime state is re-acquired here rather than captured: the dialog the user just
    // answered may have been open for minutes.
    let Some(runtime) = app.try_state::<Arc<DesktopRuntime>>() else {
        return;
    };
    if let Err(error) = validate_handoff_quiescent(&runtime) {
        show_error_dialog(
            &app,
            "Could not open project",
            format!("{error}\n\nThe current project remains open."),
        );
        return;
    }
    if let Err(error) = lease.seal() {
        show_error_dialog(
            &app,
            "Could not open project",
            format!(
                "Could not seal the current project before handoff: {error}\n\nThe current project remains open."
            ),
        );
        return;
    }
    let env = TauriHandoffEnv {
        runtime: &runtime,
        app_handle: &app,
    };
    match execute_handoff(&env, path.as_deref()) {
        Ok(()) => lease.keep_frozen_for_exit(),
        Err(failure @ HandoffFailure::Recoverable(_)) => {
            show_error_dialog(&app, "Could not open project", failure.message().to_owned());
        }
        Err(failure @ HandoffFailure::Fatal(_)) => {
            // The old process no longer owns the session lock; keep edit admission closed until
            // the fatal dialog exits the process rather than allowing unguarded writes.
            lease.keep_frozen_for_exit();
            exit_after_fatal_handoff_failure(app.clone(), failure.message().to_owned());
        }
    }
}

// A single in-flight close decision covers simultaneous window-close and OS-quit events.
#[derive(Default)]
struct CloseInProgress {
    busy: std::sync::atomic::AtomicBool,
    approved: std::sync::atomic::AtomicBool,
}
struct CloseGuard(Arc<CloseInProgress>);
impl Drop for CloseGuard {
    fn drop(&mut self) {
        self.0
            .busy
            .store(false, std::sync::atomic::Ordering::Release);
    }
}
enum TransitionTarget {
    Handoff(Option<PathBuf>),
    Close(CloseGuard),
}
impl CloseInProgress {
    fn try_begin(self: &Arc<Self>) -> Option<CloseGuard> {
        self.busy
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .ok()
            .map(|_| CloseGuard(Arc::clone(self)))
    }
}
fn begin_close<R: tauri::Runtime>(app: tauri::AppHandle<R>) {
    let state = app.state::<Arc<CloseInProgress>>().inner().clone();
    if let Some(guard) = state.try_begin() {
        begin_project_transition(app, TransitionTarget::Close(guard));
    }
}
fn finish_transition<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    target: TransitionTarget,
    lease: HandoffEditLease,
) {
    match target {
        TransitionTarget::Handoff(path) => spawn_handoff_thread(app, path, lease),
        TransitionTarget::Close(_guard) => {
            if let Err(error) = lease.seal() {
                show_error_dialog(
                    &app,
                    "Could not close project",
                    format!("{error}\n\nThe current project remains open."),
                );
                return;
            }
            lease.keep_frozen_for_exit();
            app.state::<Arc<CloseInProgress>>()
                .approved
                .store(true, std::sync::atomic::Ordering::Release);
            app.exit(0);
        }
    }
}

/// Entry point for a warm open: asks about unsaved changes if needed, then hands off.
///
/// Returns immediately; all work happens on worker threads or dialog callbacks.
#[cfg(target_os = "macos")]
fn begin_warm_open_handoff<R: tauri::Runtime>(app: tauri::AppHandle<R>, path: PathBuf) {
    begin_project_transition(app, TransitionTarget::Handoff(Some(path)));
}

/// Starts a safe child-process transition back to the project hub.
pub(crate) fn begin_return_to_startup_hub<R: tauri::Runtime>(app: tauri::AppHandle<R>) {
    begin_project_transition(app, TransitionTarget::Handoff(None));
}

fn begin_project_transition<R: tauri::Runtime>(app: tauri::AppHandle<R>, target: TransitionTarget) {
    let worker_app = app.clone();
    if std::thread::Builder::new()
        .name("float-settle-before-handoff".to_owned())
        .spawn(move || {
            let Some(runtime) = worker_app.try_state::<Arc<DesktopRuntime>>() else {
                return;
            };
            let lease = match acquire_project_transition(&worker_app, &runtime) {
                Ok(lease) => lease,
                Err(error) => {
                    show_error_dialog(
                        &worker_app,
                        "Could not open project",
                        format!("{error}\n\nThe current project remains open."),
                    );
                    return;
                }
            };
            continue_warm_open_handoff(worker_app, target, lease);
        })
        .is_err()
    {
        show_error_dialog(
            &app,
            "Could not open project",
            "Could not start the project handoff worker. The current project remains open."
                .to_owned(),
        );
    }
}

/// Shares the native editor, import and Service mutation fence with updater restarts.
fn acquire_project_transition<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    runtime: &DesktopRuntime,
) -> Result<HandoffEditLease, String> {
    let editors = app
        .try_state::<native_plugin_editors::NativeEditors>()
        .ok_or_else(|| "The native editor registry is unavailable.".to_owned())?;
    // Drain the last editor gestures and import commits before freezing the Service.
    editors.begin_handoff()?;
    runtime.facade.pause_imports_for_handoff();
    let gate = match runtime._service.freeze_project_edits() {
        Ok(gate) => gate,
        Err(error) => {
            if runtime.facade.resume_imports_after_handoff() {
                editors.end_handoff();
            }
            return Err(error.to_string());
        }
    };
    if runtime.agent_adapter.set_handoff_active(true).is_err() {
        let _ = gate.release();
        if runtime.facade.resume_imports_after_handoff() {
            editors.end_handoff();
        }
        return Err("Could not close output-capture admission.".to_owned());
    }
    Ok(HandoffEditLease {
        gate: Some(gate),
        editors: editors.inner().clone(),
        facade: runtime.facade.clone(),
        agent_adapter: Arc::clone(&runtime.agent_adapter),
        release_on_drop: true,
    })
}

fn continue_warm_open_handoff<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    target: TransitionTarget,
    lease: HandoffEditLease,
) {
    let Some(runtime) = app.try_state::<Arc<DesktopRuntime>>() else {
        return;
    };
    if let Err(error) = validate_handoff_quiescent(&runtime) {
        show_error_dialog(
            &app,
            "Could not open project",
            format!("{error}\n\nThe current project remains open."),
        );
        return;
    }
    let has_unsaved = match runtime.facade.has_unsaved_changes() {
        Ok(has_unsaved) => has_unsaved,
        Err(error) => {
            show_error_dialog(
                &app,
                "Could not open project",
                format!(
                    "Could not verify whether the current project is saved: {error}\n\nThe current project remains open."
                ),
            );
            return;
        }
    };

    if !has_unsaved {
        finish_transition(app, target, lease);
        return;
    }

    let returning_to_hub = matches!(&target, TransitionTarget::Handoff(None));
    let japanese = native_menu_is_japanese(&app);
    let unsaved_message = if matches!(&target, TransitionTarget::Close(_)) {
        native_menu_text(
            japanese,
            "未保存の変更があります。終了する前に保存しますか？",
            "You have unsaved changes. Save them before closing?",
        )
    } else if returning_to_hub {
        native_menu_text(
            japanese,
            "未保存の変更があります。保存してプロジェクト選択画面に戻りますか？",
            "You have unsaved changes. Save them before returning to the project hub?",
        )
    } else {
        native_menu_text(
            japanese,
            "未保存の変更があります。保存して別のプロジェクトを開きますか？",
            "You have unsaved changes. Save them before opening another project?",
        )
    };
    let builder = app
        .dialog()
        .message(unsaved_message)
        .title(native_menu_text(
            japanese,
            "未保存の変更",
            "Unsaved Changes",
        ))
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::YesNoCancelCustom(
            "Save".to_owned(),
            "Don't Save".to_owned(),
            "Cancel".to_owned(),
        ));
    builder.show_with_result(move |choice| match decide_handoff(true, &choice) {
        HandoffDecision::SaveAndSpawn => {
            let worker_app = app.clone();
            if std::thread::Builder::new()
                .name("float-save-before-handoff".to_owned())
                .spawn(move || {
                    let saved = worker_app
                        .try_state::<Arc<DesktopRuntime>>()
                        .map(|runtime| {
                            runtime
                                .facade
                                .save_complete_project()
                                .map_err(|error| error.to_string())
                        });
                    match saved {
                        Some(Ok(_)) => finish_transition(worker_app, target, lease),
                        Some(Err(e)) => show_error_dialog(
                            &worker_app,
                            "Could not save project",
                            format!(
                                "Failed to save project: {e}\n\nThe current project remains open."
                            ),
                        ),
                        None => {}
                    }
                })
                .is_err()
            {
                show_error_dialog(
                    &app,
                    "Could not save project",
                    "Could not start the save worker. The current project remains open.".to_owned(),
                );
            }
        }
        HandoffDecision::SpawnWithoutSaving => finish_transition(app, target, lease),
        HandoffDecision::Cancel => drop(lease),
    });
}

/// Refuses to hand off while runtime work still owns data that needs an explicit finish.
///
/// The serialized edit freeze rejects an active transport recording, but a finalized take can
/// remain pending for retry after a failed commit. Export and output-capture jobs also live
/// outside the project edit gate, so check their production status explicitly.
fn validate_handoff_quiescent(runtime: &DesktopRuntime) -> Result<(), String> {
    let facade = &runtime.facade;
    let state = facade
        .query_state()
        .map_err(|error| format!("Could not inspect project runtime state: {error}"))?;
    if state.recording.recording || state.recording.recording_session_id.is_some() {
        return Err(
            "Finish or retry the current recording before returning to the project hub.".to_owned(),
        );
    }
    if state.transport.plugin_state_capture_active {
        return Err(
            "Wait for plug-in state capture to finish before returning to the project hub."
                .to_owned(),
        );
    }

    if runtime._service.export_active() {
        return Err(
            "Wait for audio export to finish before returning to the project hub.".to_owned(),
        );
    }
    if facade.output_tap().is_capturing() {
        return Err("Stop output capture before returning to the project hub.".to_owned());
    }
    Ok(())
}

/// Runs [`run_warm_open_handoff`] on a named worker thread.
fn spawn_handoff_thread<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    path: Option<PathBuf>,
    lease: HandoffEditLease,
) {
    let recovery_app = app.clone();
    if std::thread::Builder::new()
        .name("float-warm-open-handoff".to_owned())
        .spawn(move || run_warm_open_handoff(app, path, lease))
        .is_err()
    {
        // The dropped lease restores edit admission; nothing has been released yet.
        show_error_dialog(
            &recovery_app,
            "Could not open project",
            "Could not start the project handoff worker. The current project remains open."
                .to_owned(),
        );
    }
}

/// Manages the state the startup screen and Settings use before a project
/// opens: plug-in catalog, AI provider and keys, and AI request tracking.
/// Project state (`DesktopRuntime`) is managed once a project has opened.
fn manage_app_level_state<R: tauri::Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    builder
        .manage(crate::plugin_catalog::PluginCatalogManager::default())
        .manage(std::sync::Arc::new(crate::ai_provider::RealAiProvider)
            as std::sync::Arc<dyn crate::ai_provider::AiProvider>)
        .manage(crate::ai_provider::AiRequestRegistry::new())
        .manage(crate::secrets::AiSecretManager::new())
}

/// Production command surface (no diagnostic/test commands).
#[cfg(not(feature = "e2e"))]
fn base_invoke_handler() -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static
{
    tauri::generate_handler![
        commands::wait_until_ready,
        commands::get_startup_state,
        commands::choose_startup_project,
        commands::return_to_startup_hub,
        commands::get_recent_projects,
        commands::remove_recent_project,
        commands::list_project_templates,
        commands::create_startup_from_template,
        commands::create_project_from_template,
        commands::save_project_template,
        commands::get_project_storage,
        commands::convert_project_to_single_file,
        commands::open_plugin_editor,
        commands::close_plugin_editor,
        commands::open_musical_typing,
        commands::close_musical_typing,
        commands::musical_typing_input,
        commands::musical_typing_state,
        commands::transport_register,
        commands::transport_release,
        commands::transport_toggle,
        commands::get_plugin_editor_state,
        commands::get_audio_runtime_metrics,
        commands::get_plugin_editor_meters,
        commands::focus_drum_midi_clip,
        commands::preview_plugin_editor_parameter,
        commands::trigger_instrument_note,
        commands::load_instrument_sample,
        commands::load_factory_drum_kit,
        commands::load_factory_instrument,
        commands::clear_instrument_sample,
        commands::set_plugin_editor_parameter,
        commands::plugin_editor_setting,
        commands::set_plugin_editor_enabled,
        commands::set_plugin_editor_parameters,
        commands::get_plugin_catalog,
        commands::start_plugin_scan,
        commands::get_plugin_scan_status,
        commands::set_plugin_preferences,
        commands::search_loop_library,
        commands::get_loop_library_index_status,
        commands::inspect_loop_library_item,
        commands::refresh_loop_library_index,
        commands::reanalyze_loop_library,
        commands::get_loop_waveform,
        commands::get_embedding_model_status,
        commands::download_embedding_model,
        commands::apply_batch,
        commands::duplicate_tracks,
        commands::preview_track_param,
        commands::preview_automation_value,
        commands::query_state,
        commands::get_plugin_bus_layouts,
        commands::reinstantiate_plugins,
        commands::subscribe_events,
        commands::import_media,
        commands::pick_audio_file,
        commands::pick_import_files,
        commands::inspect_import_files,
        commands::apply_import_tempo,
        commands::import_midi_file,
        commands::import_media_to_track,
        commands::import_media_new_track,
        commands::cancel_import,
        commands::create_midi_clip,
        commands::save_project,
        commands::app_update_status,
        commands::check_app_update,
        commands::download_app_update,
        commands::apply_app_update,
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
        commands::analyze_project,
        commands::compare_preview,
        commands::get_preview_audio,
        commands::clean_drafts,
        commands::refine_draft,
        commands::refine_ai_draft,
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
        commands::export_midi,
        commands::cancel_export,
        commands::consolidate_clips,
        commands::recording_inputs,
        commands::arm_recording,
        commands::start_recording,
        commands::stop_recording,
        commands::inject_midi,
        commands::get_app_settings,
        commands::set_app_settings,
        commands::list_loop_library,
        commands::read_audio_preview,
        commands::add_loop_folder,
        commands::remove_loop_folder,
        commands::output_devices,
        commands::save_ai_secret,
        commands::delete_ai_secret,
        commands::has_ai_secret,
        commands::ai_secret_source,
        commands::chatgpt_plan_sign_in,
        commands::chatgpt_plan_cancel_sign_in,
        commands::chatgpt_plan_status,
        commands::chatgpt_plan_sign_out,
        commands::chatgpt_plan_acknowledge_welcome,
        commands::open_chatgpt_usage,
        commands::list_ai_models,
        commands::chat_ai,
        commands::acp_request,
        commands::agent_call,
        commands::get_agent_tools,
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
        commands::get_startup_state,
        commands::choose_startup_project,
        commands::return_to_startup_hub,
        commands::get_recent_projects,
        commands::remove_recent_project,
        commands::list_project_templates,
        commands::create_startup_from_template,
        commands::create_project_from_template,
        commands::save_project_template,
        commands::get_project_storage,
        commands::convert_project_to_single_file,
        commands::open_plugin_editor,
        commands::close_plugin_editor,
        commands::open_musical_typing,
        commands::close_musical_typing,
        commands::musical_typing_input,
        commands::musical_typing_state,
        commands::transport_register,
        commands::transport_release,
        commands::transport_toggle,
        commands::get_plugin_editor_state,
        commands::get_audio_runtime_metrics,
        commands::get_plugin_editor_meters,
        commands::focus_drum_midi_clip,
        commands::preview_plugin_editor_parameter,
        commands::trigger_instrument_note,
        commands::load_instrument_sample,
        commands::load_factory_drum_kit,
        commands::load_factory_instrument,
        commands::clear_instrument_sample,
        commands::set_plugin_editor_parameter,
        commands::plugin_editor_setting,
        commands::set_plugin_editor_enabled,
        commands::set_plugin_editor_parameters,
        commands::get_plugin_catalog,
        commands::start_plugin_scan,
        commands::get_plugin_scan_status,
        commands::set_plugin_preferences,
        commands::search_loop_library,
        commands::get_loop_library_index_status,
        commands::inspect_loop_library_item,
        commands::refresh_loop_library_index,
        commands::reanalyze_loop_library,
        commands::get_loop_waveform,
        commands::get_embedding_model_status,
        commands::download_embedding_model,
        commands::apply_batch,
        commands::duplicate_tracks,
        commands::preview_track_param,
        commands::preview_automation_value,
        commands::query_state,
        commands::get_plugin_bus_layouts,
        commands::reinstantiate_plugins,
        commands::subscribe_events,
        commands::import_media,
        commands::pick_audio_file,
        commands::pick_import_files,
        commands::inspect_import_files,
        commands::apply_import_tempo,
        commands::import_midi_file,
        commands::import_media_to_track,
        commands::import_media_new_track,
        commands::cancel_import,
        commands::create_midi_clip,
        commands::save_project,
        commands::app_update_status,
        commands::check_app_update,
        commands::download_app_update,
        commands::apply_app_update,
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
        commands::analyze_project,
        commands::compare_preview,
        commands::get_preview_audio,
        commands::clean_drafts,
        commands::refine_draft,
        commands::refine_ai_draft,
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
        commands::export_midi,
        commands::cancel_export,
        commands::consolidate_clips,
        commands::recording_inputs,
        commands::arm_recording,
        commands::start_recording,
        commands::stop_recording,
        commands::inject_midi,
        commands::get_app_settings,
        commands::set_app_settings,
        commands::list_loop_library,
        commands::read_audio_preview,
        commands::add_loop_folder,
        commands::remove_loop_folder,
        commands::output_devices,
        commands::ui_health_enabled,
        commands::frontend_log,
        commands::report_ui_health,
        commands::save_ai_secret,
        commands::delete_ai_secret,
        commands::has_ai_secret,
        commands::ai_secret_source,
        commands::chatgpt_plan_sign_in,
        commands::chatgpt_plan_cancel_sign_in,
        commands::chatgpt_plan_status,
        commands::chatgpt_plan_sign_out,
        commands::chatgpt_plan_acknowledge_welcome,
        commands::open_chatgpt_usage,
        commands::list_ai_models,
        commands::chat_ai,
        commands::acp_request,
        commands::agent_call,
        commands::get_agent_tools,
        commands::test_ai_provider,
        commands::mcp_endpoint_info,
        commands::cancel_ai_request,
    ]
}

/// Dialog-backed [`StartupPrompter`] for the interactive Tauri shell.
struct DialogPrompter<'a, R: tauri::Runtime> {
    app: &'a tauri::AppHandle<R>,
}

impl<R: tauri::Runtime> StartupPrompter for DialogPrompter<'_, R> {
    fn confirm_autosave_recovery(&self, message: &str) -> RecoveryChoice {
        let accepted = self
            .app
            .dialog()
            .message(message)
            .title("Float DAW recovery")
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::YesNo)
            .blocking_show();
        // Historical behaviour: declining the proposal aborts the launch.
        if accepted {
            RecoveryChoice::Restore
        } else {
            RecoveryChoice::Abort
        }
    }

    fn confirm_backup(&self, notice: &str) -> bool {
        self.app
            .dialog()
            .message(notice)
            .title("Float DAW backup available")
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::YesNo)
            .blocking_show()
    }

    fn report_recovery_required(&self, notice: &str) {
        self.app
            .dialog()
            .message(notice)
            .title("Project recovery required")
            .kind(MessageDialogKind::Error)
            .buttons(MessageDialogButtons::Ok)
            .blocking_show();
    }
}

const NATIVE_MENU_ACTIONS: &[&str] = &[
    "project.new",
    "project.open",
    "project.save",
    "project.save_template",
    "project.return_to_hub",
    "transport.export",
    "project.export_midi",
    "edit.undo",
    "edit.redo",
    "edit.select_all",
    "transport.play",
    "transport.stop",
    "transport.record",
    "view.toggle_left_sidebar",
    "view.toggle_right_sidebar",
    "view.toggle_bottom_panel",
    "view.partner",
    "view.settings",
    "view.zoom_in",
    "view.zoom_out",
    "view.zoom_fit",
    "view.zoom_in_vertical",
    "view.zoom_out_vertical",
    "help.shortcuts",
];

fn native_menu_is_japanese<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> bool {
    config_dir_for_app(app)
        .ok()
        .and_then(|directory| crate::settings::load_settings(&directory.join("settings.json")).ok())
        .is_some_and(|settings| settings.general.language == "ja")
}

fn native_menu_text(japanese: bool, ja: &'static str, en: &'static str) -> &'static str {
    if japanese { ja } else { en }
}

/// Horizontal zoom, fit, and the piano roll's vertical zoom. The WebView routes each to the
/// focused editor; vertical zoom does nothing outside the piano roll.
const VIEW_ZOOM_MENU_ITEMS: [(&str, &str, &str); 5] = [
    ("view.zoom_in", "拡大", "Zoom In"),
    ("view.zoom_out", "縮小", "Zoom Out"),
    ("view.zoom_fit", "全体表示", "Zoom to Fit"),
    ("view.zoom_in_vertical", "縦に拡大", "Zoom In Vertically"),
    ("view.zoom_out_vertical", "縦に縮小", "Zoom Out Vertically"),
];

fn build_native_menu<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
) -> tauri::Result<tauri::menu::Menu<R>> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};

    let japanese = native_menu_is_japanese(app);
    let encoder_notice = "MP3 export uses LAME (https://lame.sourceforge.io), licensed under the LGPL. Its license text, source code and build instructions are included in the app resources under third-party/lame. M4A export uses an Apple Lossless encoder adapted from alac-encoder (MIT or Apache-2.0); see third-party/alac.";
    let about = PredefinedMenuItem::about(
        app,
        None,
        Some(tauri::menu::AboutMetadata {
            name: Some("Float DAW".into()),
            version: Some(app.package_info().version.to_string()),
            comments: Some(encoder_notice.into()),
            credits: Some(encoder_notice.into()),
            ..Default::default()
        }),
    )?;
    let new_project = MenuItem::with_id(
        app,
        "project.new",
        native_menu_text(japanese, "新規プロジェクト", "New Project"),
        true,
        Some("CmdOrCtrl+N"),
    )?;
    let open_project = MenuItem::with_id(
        app,
        "project.open",
        native_menu_text(japanese, "プロジェクトを開く…", "Open Project…"),
        true,
        Some("CmdOrCtrl+O"),
    )?;
    let save_project = MenuItem::with_id(
        app,
        "project.save",
        native_menu_text(japanese, "保存", "Save"),
        true,
        Some("CmdOrCtrl+S"),
    )?;
    let save_template = MenuItem::with_id(
        app,
        "project.save_template",
        native_menu_text(japanese, "テンプレートとして保存…", "Save as Template…"),
        true,
        None::<&str>,
    )?;
    let return_to_hub = MenuItem::with_id(
        app,
        "project.return_to_hub",
        native_menu_text(japanese, "プロジェクト選択へ戻る", "Back to Project Hub"),
        true,
        None::<&str>,
    )?;
    let undo = MenuItem::with_id(
        app,
        "edit.undo",
        native_menu_text(japanese, "元に戻す", "Undo"),
        true,
        Some("CmdOrCtrl+Z"),
    )?;
    let redo = MenuItem::with_id(
        app,
        "edit.redo",
        native_menu_text(japanese, "やり直す", "Redo"),
        true,
        Some("CmdOrCtrl+Shift+Z"),
    )?;
    let play = MenuItem::with_id(
        app,
        "transport.play",
        native_menu_text(japanese, "再生", "Play"),
        true,
        None::<&str>,
    )?;
    let stop = MenuItem::with_id(
        app,
        "transport.stop",
        native_menu_text(japanese, "停止", "Stop"),
        true,
        None::<&str>,
    )?;
    let record = MenuItem::with_id(
        app,
        "transport.record",
        native_menu_text(japanese, "録音", "Record"),
        true,
        None::<&str>,
    )?;
    let export = MenuItem::with_id(
        app,
        "transport.export",
        native_menu_text(japanese, "オーディオを書き出し…", "Export Audio…"),
        true,
        None::<&str>,
    )?;
    let export_midi = MenuItem::with_id(
        app,
        "project.export_midi",
        native_menu_text(japanese, "MIDIを書き出し…", "Export MIDI…"),
        true,
        None::<&str>,
    )?;
    let zoom_item = |(id, ja, en)| {
        MenuItem::with_id(
            app,
            id,
            native_menu_text(japanese, ja, en),
            true,
            None::<&str>,
        )
    };
    let [
        zoom_in,
        zoom_out,
        zoom_fit,
        zoom_in_vertical,
        zoom_out_vertical,
    ] = VIEW_ZOOM_MENU_ITEMS.map(zoom_item);
    let (zoom_in, zoom_out, zoom_fit) = (zoom_in?, zoom_out?, zoom_fit?);
    let (zoom_in_vertical, zoom_out_vertical) = (zoom_in_vertical?, zoom_out_vertical?);
    let left_sidebar = MenuItem::with_id(
        app,
        "view.toggle_left_sidebar",
        native_menu_text(japanese, "左サイドバー", "Left Sidebar"),
        true,
        None::<&str>,
    )?;
    let right_sidebar = MenuItem::with_id(
        app,
        "view.toggle_right_sidebar",
        native_menu_text(japanese, "右サイドバー", "Right Sidebar"),
        true,
        None::<&str>,
    )?;
    let bottom_panel = MenuItem::with_id(
        app,
        "view.toggle_bottom_panel",
        native_menu_text(japanese, "下部パネル", "Bottom Panel"),
        true,
        None::<&str>,
    )?;
    let partner = MenuItem::with_id(
        app,
        "view.partner",
        native_menu_text(japanese, "AIパートナー", "AI Partner"),
        true,
        None::<&str>,
    )?;
    let settings = MenuItem::with_id(
        app,
        "view.settings",
        native_menu_text(japanese, "設定…", "Settings…"),
        true,
        Some("CmdOrCtrl+,"),
    )?;
    let shortcuts = MenuItem::with_id(
        app,
        "help.shortcuts",
        native_menu_text(japanese, "キーボードショートカット", "Keyboard Shortcuts"),
        true,
        None::<&str>,
    )?;

    #[cfg(target_os = "macos")]
    let app_menu = Submenu::with_items(
        app,
        "Float DAW",
        true,
        &[
            &about,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, None)?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(
                app,
                "app.quit",
                native_menu_text(japanese, "Float DAWを終了", "Quit Float DAW"),
                true,
                Some("CmdOrCtrl+Q"),
            )?,
        ],
    )?;
    let file = Submenu::with_items(
        app,
        native_menu_text(japanese, "ファイル", "File"),
        true,
        &[
            &new_project,
            &open_project,
            &PredefinedMenuItem::separator(app)?,
            &save_project,
            &save_template,
            &export,
            &export_midi,
            &PredefinedMenuItem::separator(app)?,
            &return_to_hub,
        ],
    )?;
    let edit = Submenu::with_items(
        app,
        native_menu_text(japanese, "編集", "Edit"),
        true,
        &[
            &undo,
            &redo,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            // Leave the physical shortcut to the focused WebView control.
            &MenuItem::with_id(
                app,
                "edit.select_all",
                native_menu_text(japanese, "すべてを選択", "Select All"),
                true,
                None::<&str>,
            )?,
        ],
    )?;
    let transport = Submenu::with_items(
        app,
        native_menu_text(japanese, "トランスポート", "Transport"),
        true,
        &[&play, &stop, &record],
    )?;
    let view = Submenu::with_items(
        app,
        native_menu_text(japanese, "表示", "View"),
        true,
        &[
            &left_sidebar,
            &right_sidebar,
            &bottom_panel,
            &PredefinedMenuItem::separator(app)?,
            &zoom_in,
            &zoom_out,
            &zoom_fit,
            &zoom_in_vertical,
            &zoom_out_vertical,
            &PredefinedMenuItem::separator(app)?,
            &partner,
            &settings,
        ],
    )?;
    #[cfg(target_os = "macos")]
    let help = Submenu::with_items(
        app,
        native_menu_text(japanese, "ヘルプ", "Help"),
        true,
        &[&shortcuts],
    )?;
    #[cfg(not(target_os = "macos"))]
    let help = Submenu::with_items(
        app,
        native_menu_text(japanese, "ヘルプ", "Help"),
        true,
        &[&about, &shortcuts],
    )?;

    let window_menu = Submenu::with_items(
        app,
        native_menu_text(japanese, "ウインドウ", "Window"),
        true,
        &[
            &PredefinedMenuItem::minimize(app, None)?,
            &PredefinedMenuItem::maximize(app, None)?,
            &PredefinedMenuItem::fullscreen(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::close_window(app, None)?,
        ],
    )?;

    #[cfg(target_os = "macos")]
    let menu = Menu::with_items(
        app,
        &[
            &app_menu,
            &file,
            &edit,
            &transport,
            &view,
            &window_menu,
            &help,
        ],
    )?;
    #[cfg(not(target_os = "macos"))]
    let menu = Menu::with_items(app, &[&file, &edit, &transport, &view, &window_menu, &help])?;
    Ok(menu)
}

fn initialize_desktop_runtime(
    app: tauri::AppHandle,
    args: &LaunchArgs,
    launch_document: &LaunchDocument,
) -> Result<(), Box<dyn std::error::Error>> {
    debug_assert_eq!(
        std::thread::current().name(),
        Some("float-desktop-startup"),
        "desktop startup must not run on the main thread"
    );

    let config_dir = config_dir_for_app(&app).map_err(std::io::Error::other)?;
    // Retired Partner memory and Jev credential: removed once; never blocks startup.
    if let Some(secrets) = app.try_state::<crate::secrets::AiSecretManager>() {
        for failure in crate::retired_data::retire_partner_memory_and_jev(&config_dir, || {
            secrets.purge_retired_jev_secret()
        }) {
            eprintln!("Float DAW retired-data cleanup skipped: {failure}");
        }
    }
    let builtin_only = crate::headless::builtin_only_catalog(
        args.no_audio,
        std::env::var_os("FLOAT_MUSIC_MAKING_ENGINE").as_deref(),
    );
    let catalog = app.try_state::<crate::plugin_catalog::PluginCatalogManager>();
    discover_native_startup(&config_dir, catalog.as_deref(), builtin_only);

    if args.project.is_none() {
        let window = app
            .get_webview_window("main")
            .ok_or_else(|| std::io::Error::other("project hub main window is unavailable"))?;
        window.show()?;
        window.set_focus()?;
        launch_document.set_state(StartupPhase::Hub, None);
        loop {
            let selected = select_project_dir(args, launch_document)?;
            launch_document.set_state(StartupPhase::Loading, None);
            match initialize_selected_runtime(
                app.clone(),
                args,
                launch_document,
                selected,
                builtin_only,
            ) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    launch_document.set_state(StartupPhase::Error, Some(error.to_string()))
                }
            }
        }
    }
    let selected = select_project_dir(args, launch_document)?;
    initialize_selected_runtime(app, args, launch_document, selected, builtin_only)
}

fn discover_native_startup(
    config_dir: &Path,
    catalog: Option<&crate::plugin_catalog::PluginCatalogManager>,
    builtin_only: bool,
) {
    if let Some(catalog) = catalog {
        let settings = crate::settings::load_settings(&config_dir.join("settings.json"))
            .unwrap_or_else(|_| crate::settings::AppSettings::default());
        if builtin_only {
            catalog.seed_builtin_only(&settings.plugins.disabled);
        } else {
            let _ = catalog.restore_cache(config_dir, &settings.plugins.disabled);
            let _ = catalog.start_scan(&settings.plugins);
        }
    }
    if !builtin_only {
        crate::loop_search::start_background_indexer(config_dir.to_path_buf());
    }
}

fn selected_boot_options(
    selected: SelectedProject,
    app_version: String,
    config_dir: PathBuf,
    work_root: PathBuf,
    no_audio: bool,
    catalog: Option<crate::plugin_catalog::PluginCatalogManager>,
    builtin_only: bool,
) -> BootOptions {
    BootOptions {
        project_dir: selected.path,
        force_new: selected.force_new,
        app_version,
        config_dir,
        work_root,
        audio: if no_audio {
            AudioMode::Null
        } else {
            AudioMode::Device
        },
        plugin_catalog: if builtin_only { None } else { catalog },
    }
}

fn initialize_selected_runtime(
    app: tauri::AppHandle,
    args: &LaunchArgs,
    launch_document: &LaunchDocument,
    selected: SelectedProject,
    builtin_only: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let options = selected_boot_options(
        selected,
        app.package_info().version.to_string(),
        config_dir_for_app(&app).map_err(std::io::Error::other)?,
        crate::headless::work_root(),
        args.no_audio,
        app.try_state::<crate::plugin_catalog::PluginCatalogManager>()
            .map(|catalog| catalog.inner().clone()),
        builtin_only,
    );
    let booted = if args.dialogs_allowed() {
        boot_runtime(&options, &DialogPrompter { app: &app })
    } else {
        boot_runtime(
            &options,
            &crate::boot::NonInteractivePrompter {
                on_unclean: args.on_unclean,
                on_backup: args.on_backup,
            },
        )
    };
    let booted = booted?;
    record_recent_project(&options.config_dir, &options.project_dir);
    let BootedRuntime {
        runtime,
        facade,
        drafts,
    } = booted;
    let runtime = Arc::new(runtime);
    runtime
        .agent_adapter
        .set_event_sink(Arc::new(TauriSink(app.clone())));
    let editor_app = app.clone();
    let editor_facade = facade.clone();
    runtime
        .agent_adapter
        .set_editor_opener(Arc::new(move |instance| {
            crate::plugin_editors::open(&editor_app, &editor_facade, instance)
            .map_err(|_| float_tools::ToolError::new(
                float_tools::ToolErrorCode::NotAvailable,
                "The plug-in editor could not be opened; inspect plug-in health and try again.",
            ))
            .and_then(|opened| serde_json::to_value(opened).map_err(|_| float_tools::ToolError::new(
                float_tools::ToolErrorCode::Internal,
                "The plug-in editor result could not be encoded.",
            )))
        }));
    let computer_app = app.clone();
    let computer_facade = facade.clone();
    runtime.agent_adapter.set_editor_computer(Arc::new(move |method, params| {
        let editors = computer_app.state::<crate::native_plugin_editors::NativeEditors>();
        match method {
            "get_plugin_editor_snapshot" => {
                let args: crate::agent_plugin_computer::SnapshotArgs = float_tools::decode_operation_arguments(params, "Expected instance_id.")?;
                editors.computer_snapshot(&computer_facade, args.instance_id)
            }
            "plugin_editor_input" => {
                let args: crate::agent_plugin_computer::InputArgs = float_tools::decode_operation_arguments(params, "Expected instance_id, snapshot_id, expected_revision and bounded input.")?;
                editors.computer_input(&computer_facade, args.instance_id, args.snapshot_id, args.expected_revision, args.input.into())
            }
            _ => Err(float_tools::ToolError::new(float_tools::ToolErrorCode::NotAvailable, "Unknown plug-in computer operation.")),
        }
    }));
    // The runtime shares the app-level catalog the builder already manages.
    if args.automation {
        let events = crate::events::EventBroadcaster::default();
        runtime.register_background_thread(spawn_event_pump(
            events.clone(),
            facade.clone(),
            Arc::clone(&runtime.shutdown_requested),
        ));
        // GUI-initiated progress → RPC subscribers, and RPC-initiated progress → webview.
        runtime.set_mirror_sink(Arc::new(events.clone()));
        let server = match crate::automation::AutomationServer::start(
            Arc::clone(&runtime),
            events,
            crate::automation::AutomationConfig::from_launch(
                args,
                &facade,
                options.config_dir.clone(),
            )
            .with_mirror_sink(Arc::new(TauriSink(app.clone())))
            .with_editor_windows(Arc::new(plugin_editors::DesktopEditorWindows(app.clone()))),
        ) {
            Ok(server) => server,
            Err(error) => {
                // Leave the project cleanly closed; otherwise the next open reports an
                // unclean shutdown for what was a startup failure.
                let _ = runtime.shutdown();
                return Err(error);
            }
        };
        // RPC `shutdown` must end the GUI process too, not just flip a flag.
        let shutdown_app = app.clone();
        let shutdown_ctx = server.context();
        std::thread::Builder::new()
            .name("float-automation-shutdown".to_owned())
            .spawn(move || {
                while !shutdown_ctx.shutdown_requested() {
                    std::thread::sleep(Duration::from_millis(100));
                }
                shutdown_app.exit(0);
            })
            .ok();
        app.manage(server);
    }
    let _ = &drafts;

    // The AI provider, request registry, and secret manager are app-level
    // state managed by the builder. The runtime is managed last because
    // `wait_until_ready` treats its presence as readiness.
    app.manage(Arc::clone(&runtime));
    launch_document.set_state(StartupPhase::Ready, None);
    runtime.register_background_thread(spawn_autosave_timer(
        facade.clone(),
        Arc::clone(&runtime.shutdown_requested),
    ));
    runtime.register_background_thread(spawn_event_pump(
        TauriSink(app.clone()),
        facade,
        Arc::clone(&runtime.shutdown_requested),
    ));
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

fn record_recent_project(config_dir: &std::path::Path, project_dir: &std::path::Path) {
    let path = config_dir.join("settings.json");
    let name = project_dir
        .file_stem()
        .or_else(|| project_dir.file_name())
        .and_then(|value| value.to_str())
        .unwrap_or("Untitled")
        .to_owned();
    let _ = crate::settings::update_settings(&path, |settings| {
        settings
            .recent_projects
            .retain(|entry| entry.path != project_dir);
        settings.recent_projects.insert(
            0,
            crate::settings::RecentProject {
                path: project_dir.to_path_buf(),
                name,
                last_opened_unix: now_unix_seconds(),
            },
        );
        settings.recent_projects.truncate(12);
        Ok(())
    });
}

/// Headless-visible wrapper for the UI event pump.
pub(crate) fn spawn_event_pump_public<S: EventSink>(
    sink: S,
    facade: DesktopFacade,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
) -> std::thread::JoinHandle<()> {
    spawn_event_pump(sink, facade, shutdown)
}

/// Headless-visible wrapper for the autosave timer.
pub(crate) fn spawn_autosave_timer_public(
    facade: DesktopFacade,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
) -> std::thread::JoinHandle<()> {
    spawn_autosave_timer(facade, shutdown)
}

/// Whether the next autosave interval should write a generation.
///
/// Stopped projects containing external plug-ins also capture opaque vendor state
/// periodically, even when no CommandBus revision changed. During playback that
/// capture is deferred, so an unchanged revision does not trigger redundant writes.
fn should_autosave(
    revision: u64,
    last_revision: Option<u64>,
    has_external_plugins: bool,
    is_playing: bool,
) -> bool {
    last_revision != Some(revision) || (has_external_plugins && !is_playing)
}

/// v3 §8: rotating autosave every 2 minutes, including stopped vendor-state capture.
fn spawn_autosave_timer(
    facade: DesktopFacade,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("float-autosave".to_owned())
        .spawn(move || {
            let mut sequence = 0u64;
            let mut last_revision = None;
            loop {
                std::thread::park_timeout(Duration::from_secs(120));
                if shutdown.load(std::sync::atomic::Ordering::Acquire) {
                    return;
                }
                let Ok((revision, has_external_plugins, is_playing)) = facade.autosave_status()
                else {
                    // A transient Service error must not permanently disable recovery.
                    continue;
                };
                if !should_autosave(revision, last_revision, has_external_plugins, is_playing) {
                    continue;
                }
                sequence = sequence.wrapping_add(1);
                if facade.autosave(sequence).is_ok() {
                    // Capturing vendor state can commit a newer revision itself.
                    last_revision = facade.revision().ok();
                }
            }
        })
        .expect("failed to spawn autosave timer")
}

struct SelectedProject {
    path: PathBuf,
    force_new: bool,
}

fn select_project_dir(
    args: &LaunchArgs,
    launch_document: &LaunchDocument,
) -> Result<SelectedProject, Box<dyn std::error::Error>> {
    let force_new = args.new_project;

    if let Some(path) = args.project.clone() {
        return Ok(SelectedProject { path, force_new });
    }

    if !args.dialogs_allowed() {
        // LaunchArgs already rejects this combination; keep the invariant explicit here so no
        // future refactor can reach the dialog below in non-interactive mode.
        return Err(crate::launch::LaunchArgsError::ProjectRequired.into());
    }

    if force_new {
        let path =
            std::env::temp_dir().join(format!("float-daw-{}.floatproj", uuid::Uuid::new_v4()));
        return Ok(SelectedProject { path, force_new });
    }

    let mut pending = launch_document
        .path
        .lock()
        .map_err(|_| "startup selection lock poisoned")?;
    while pending.is_none() {
        pending = launch_document
            .ready
            .wait(pending)
            .map_err(|_| "startup selection lock poisoned")?;
    }
    Ok(pending.take().expect("startup selection checked above"))
}

fn spawn_event_pump<S: EventSink>(
    app: S,
    facade: DesktopFacade,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
) -> std::thread::JoinHandle<()> {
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
            let mut save_status = None;
            let mut plugin_health = Vec::new();
            let mut projection_stale = false;
            let mut health_poll_tick = 0u8;
            const PLUGIN_HEALTH_POLL_TICKS: u8 = 15; // approximately once per second
            loop {
                if shutdown.load(std::sync::atomic::Ordering::Acquire) {
                    return;
                }
                while let Ok(revision) = revisions.try_recv() {
                    app.emit_event(
                        events::event_name(),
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
                    app.emit_event(events::event_name(), DesktopEvent::DraftsChanged { drafts });
                }
                let current_transport = facade.query_ui_transport(&projection);
                if let Ok(current) = facade.query_ui_save_status(&projection)
                    && save_status.as_ref() != Some(&current)
                {
                    app.emit_event(
                        events::event_name(),
                        DesktopEvent::SaveStatus {
                            status: current.clone(),
                        },
                    );
                    save_status = Some(current);
                }
                if transport.as_ref() != Some(&current_transport) {
                    app.emit_event(
                        events::event_name(),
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
                    app.emit_event(
                        events::event_name(),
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
                    app.emit_event(
                        events::event_name(),
                        DesktopEvent::Backend {
                            backend: current_backend.clone(),
                        },
                    );
                    backend = Some(current_backend);
                }
                std::thread::park_timeout(Duration::from_millis(66));
                if shutdown.load(std::sync::atomic::Ordering::Acquire) {
                    return;
                }
            }
        })
        .expect("failed to spawn UI event pump")
}

#[cfg(test)]
mod startup_tests {
    #[test]
    fn native_view_zoom_menu_items_are_forwarded_and_localized() {
        let items = super::VIEW_ZOOM_MENU_ITEMS;
        assert_eq!(
            items.map(|(id, _, _)| id),
            [
                "view.zoom_in",
                "view.zoom_out",
                "view.zoom_fit",
                "view.zoom_in_vertical",
                "view.zoom_out_vertical"
            ]
        );
        for (id, ja, en) in items {
            assert!(super::NATIVE_MENU_ACTIONS.contains(&id));
            assert_eq!(super::native_menu_text(true, ja, en), ja);
            assert_eq!(super::native_menu_text(false, ja, en), en);
            assert_ne!(ja, en);
        }
    }

    #[test]
    fn overlapping_close_and_quit_share_one_decision_and_cancel_reopens_admission() {
        let state = std::sync::Arc::new(super::CloseInProgress::default());
        let first = state.try_begin().expect("first close admitted");
        assert!(
            state.try_begin().is_none(),
            "concurrent quit must not prompt twice"
        );
        drop(first);
        assert!(
            state.try_begin().is_some(),
            "cancel or failure must allow retry"
        );
    }

    use super::*;

    #[test]
    fn hub_frontend_readiness_gates_project_selection_and_template_writes() {
        let projects = tempfile::tempdir().unwrap();
        let pending_project = projects.path().join("pending.floatproj");
        let directory =
            std::env::temp_dir().join(format!("float-hub-handoff-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        let document = LaunchDocument {
            hub_handoff: Mutex::new(Some(hub_handoff::ChildGate::new(directory.clone()))),
            ..LaunchDocument::default()
        };
        assert_eq!(
            document.frontend_startup_state().unwrap().phase,
            StartupPhase::Loading
        );
        assert!(!directory.join("ready").exists());
        document.set_state(StartupPhase::Hub, None);
        document.frontend_startup_state().unwrap();
        assert!(directory.join("ready").exists());
        assert!(
            document
                .choose(pending_project.clone(), StartupProjectKind::New)
                .is_err()
        );
        let prepared = std::sync::atomic::AtomicBool::new(false);
        assert!(
            document
                .prepare_project(pending_project.clone(), || {
                    prepared.store(true, std::sync::atomic::Ordering::Relaxed);
                    Ok(())
                })
                .is_err()
        );
        assert!(!prepared.load(std::sync::atomic::Ordering::Relaxed));
        assert!(!pending_project.exists());
        assert_eq!(document.state().phase, StartupPhase::Hub);
        assert!(document.path.lock().unwrap().is_none());
        std::fs::write(directory.join("committed"), b"committed").unwrap();
        document
            .choose(
                projects.path().join("accepted.floatproj"),
                StartupProjectKind::New,
            )
            .unwrap();
        assert_eq!(document.state().phase, StartupPhase::Loading);
        assert!(!directory.exists());
    }

    #[test]
    #[ignore = "subprocess fixture for development handoff supervision"]
    fn handoff_successor_child() {
        use std::io::Read;
        let ready = std::env::var_os("FLOAT_HANDOFF_TEST_READY").expect("fixture path");
        std::fs::write(ready, b"ready").unwrap();
        let mut release = [0];
        std::io::stdin().read_exact(&mut release).unwrap();
    }

    #[test]
    fn development_handoff_keeps_launcher_alive_until_successor_closes() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        use std::sync::mpsc;
        use std::time::Instant;

        let directory = tempfile::tempdir().unwrap();
        let ready = directory.path().join("ready");
        let successor = Arc::new(HandoffSuccessor::default());
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                "startup_tests::handoff_successor_child",
                "--ignored",
            ])
            .env("FLOAT_HANDOFF_TEST_READY", &ready)
            .stdin(Stdio::piped())
            .stdout(Stdio::null());
        successor.spawn(&mut command, true).unwrap();
        let mut release = successor
            .child
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .stdin
            .take()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready.exists() {
            assert!(Instant::now() < deadline, "successor did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        // A second transition cannot replace the process that owns the new hub.
        assert!(successor.spawn(&mut command, true).is_err());
        let (done, result) = mpsc::channel();
        let waiter = Arc::clone(&successor);
        let worker = std::thread::spawn(move || {
            waiter.wait();
            done.send(()).unwrap();
        });
        assert!(result.recv_timeout(Duration::from_millis(50)).is_err());
        release.write_all(b"x").unwrap();
        result.recv_timeout(Duration::from_secs(10)).unwrap();
        worker.join().unwrap();
        assert!(successor.child.lock().unwrap().is_none());
    }

    #[test]
    fn development_handoff_waits_for_destroyed_events_before_exit() {
        let actions = std::cell::RefCell::new(Vec::new());
        let state = HandoffWindows::default();
        request_development_handoff_exit(
            [("main".into(), "main"), ("secondary".into(), "secondary")],
            &state,
            0,
            |window| actions.borrow_mut().push(window),
            || actions.borrow_mut().push("exit"),
        );
        assert_eq!(*actions.borrow(), ["main", "secondary"]);
        assert_eq!(state.destroyed("unrelated"), None);
        assert_eq!(state.destroyed("main"), None);
        assert_eq!(state.destroyed("main"), None);
        assert_eq!(state.destroyed("secondary"), Some(0));
        assert_eq!(state.destroyed("secondary"), None);
    }

    #[test]
    fn development_handoff_without_windows_exits_immediately() {
        let state = HandoffWindows::default();
        let exited = std::cell::Cell::new(false);
        request_development_handoff_exit(
            std::iter::empty::<(String, ())>(),
            &state,
            0,
            |_| panic!("no window"),
            || exited.set(true),
        );
        assert!(exited.get());
    }

    #[test]
    fn failed_handoff_spawn_does_not_leave_a_successor_to_wait_for() {
        let successor = HandoffSuccessor::default();
        let directory = tempfile::tempdir().unwrap();
        let mut command = std::process::Command::new(directory.path().join("missing-executable"));
        assert!(successor.spawn(&mut command, true).is_err());
        assert!(successor.child.lock().unwrap().is_none());
        successor.wait();
    }

    #[test]
    fn successor_preserves_no_audio_for_hub_and_project_handoffs() {
        for project in [None, Some(std::path::Path::new("test.floatproj"))] {
            for no_audio in [false, true] {
                let command =
                    handoff_command(std::path::Path::new("float-test"), project, no_audio);
                let argv: Vec<_> = command
                    .get_args()
                    .map(|arg| arg.to_string_lossy().into_owned())
                    .collect();
                let parsed = LaunchArgs::parse(argv, false).unwrap();
                assert_eq!(parsed.no_audio, no_audio);
                assert_eq!(parsed.project.as_deref(), project);
            }
        }
    }

    #[test]
    fn handoff_without_project_starts_the_startup_hub() {
        struct SpawnHub(std::sync::atomic::AtomicBool);
        impl HandoffEnv for SpawnHub {
            type Error = String;

            fn close_session(&self) -> Result<(), String> {
                Ok(())
            }

            fn reacquire_session(&self) -> Result<(), String> {
                Ok(())
            }

            fn current_exe(&self) -> Result<PathBuf, String> {
                Ok(PathBuf::from("float-test"))
            }

            fn spawn_child(
                &self,
                _: &std::path::Path,
                project_path: Option<&std::path::Path>,
            ) -> Result<(), String> {
                self.0
                    .store(project_path.is_none(), std::sync::atomic::Ordering::Release);
                Ok(())
            }

            fn exit(&self, _: i32) {}
        }

        let env = SpawnHub(std::sync::atomic::AtomicBool::new(false));
        execute_handoff(&env, None).unwrap();
        assert!(env.0.load(std::sync::atomic::Ordering::Acquire));
    }

    #[test]
    fn music_private_catalog_boot_excludes_cached_foreign_plugins() {
        const CHILD: &str = "FLOAT_TEST_MUSIC_CATALOG_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let mut failures = Vec::new();
            for engine in [None, Some("1")] {
                let mut child = std::process::Command::new(std::env::current_exe().unwrap());
                child
                    .args([
                        "startup_tests::music_private_catalog_boot_excludes_cached_foreign_plugins",
                        "--exact",
                        "--nocapture",
                    ])
                    .env(CHILD, "1")
                    .env_remove("FLOAT_MUSIC_MAKING_ENGINE");
                if let Some(engine) = engine {
                    child.env("FLOAT_MUSIC_MAKING_ENGINE", engine);
                }
                let output = child.output().unwrap();
                if !output.status.success() {
                    failures.push(format!(
                        "engine={engine:?}: {}\n{}",
                        String::from_utf8_lossy(&output.stdout),
                        String::from_utf8_lossy(&output.stderr)
                    ));
                }
            }
            assert!(failures.is_empty(), "{}", failures.join("\n"));
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("config");
        std::fs::create_dir(&config).unwrap();
        let id = "vst3:00112233445566778899AABBCCDDEEFF";
        std::fs::write(
            config.join("plugin-catalog.json"),
            serde_json::to_vec(&vec![crate::plugin_catalog::PluginCatalogEntry {
                id: id.into(),
                name: "Cached instrument".into(),
                backend: float_plugin::BackendKind::Vst3,
                support: float_plugin::BackendKind::Vst3.support_level(),
                role: float_plugin::PluginCapability::Instrument,
                available: true,
                availability_reason: None,
                enabled: true,
                bundle_path: None,
            }])
            .unwrap(),
        )
        .unwrap();
        let scan_guard = crate::plugin_catalog::AdmissionGuard::new();
        let index_guard = crate::loop_search::AdmissionGuard::new();
        let music = Some(std::ffi::OsStr::new("1"));
        for (no_audio, engine) in [
            (true, Some(std::ffi::OsStr::new("0"))),
            (false, None),
            (false, music),
        ] {
            let catalog = crate::plugin_catalog::PluginCatalogManager::default();
            let scan_before = scan_guard.count();
            let index_before = index_guard.count();
            let builtin_only = crate::headless::builtin_only_catalog(no_audio, engine);
            discover_native_startup(&config, Some(&catalog), builtin_only);
            assert_eq!(scan_guard.count() - scan_before, 1);
            assert_eq!(index_guard.count() - index_before, 1);
            assert!(catalog.snapshot().plugins.iter().any(|p| p.id == id));
            let options = selected_boot_options(
                SelectedProject {
                    path: directory.path().join("ordinary"),
                    force_new: true,
                },
                "test".into(),
                config.clone(),
                directory.path().join("work"),
                no_audio,
                Some(catalog),
                builtin_only,
            );
            assert!(options.plugin_catalog.is_some());
            assert!(if no_audio {
                matches!(options.audio, AudioMode::Null)
            } else {
                matches!(options.audio, AudioMode::Device)
            });
        }
        let catalog = crate::plugin_catalog::PluginCatalogManager::default();
        let engine = std::env::var_os("FLOAT_MUSIC_MAKING_ENGINE");
        assert_eq!(
            crate::engine_policy::resolve_engine(engine.as_deref()),
            Ok(crate::engine_policy::ApplicationEngine::Music)
        );
        let builtin_only = crate::headless::builtin_only_catalog(true, engine.as_deref());
        let scan_before = scan_guard.count();
        let index_before = index_guard.count();
        discover_native_startup(&config, Some(&catalog), builtin_only);
        let app_snapshot = catalog.snapshot();
        let app_has_builtin = app_snapshot
            .plugins
            .iter()
            .any(|p| p.id == "builtin:float.synth" && p.available && p.enabled);
        let app_has_foreign = app_snapshot.plugins.iter().any(|p| p.id == id);
        let options = selected_boot_options(
            SelectedProject {
                path: directory.path().join("catalog-boot"),
                force_new: true,
            },
            "test".into(),
            config,
            directory.path().join("work"),
            true,
            Some(catalog),
            builtin_only,
        );
        assert_eq!(
            (
                scan_guard.count() - scan_before,
                index_guard.count() - index_before,
                app_has_builtin,
                app_has_foreign,
            ),
            (0, 0, true, false)
        );
        assert!(matches!(options.audio, AudioMode::Null));
        assert!(options.plugin_catalog.is_none());
        let scan_before = scan_guard.count();
        let index_before = index_guard.count();
        let booted =
            boot_runtime(&options, &crate::boot::NonInteractivePrompter::default()).unwrap();
        assert_eq!(scan_guard.count(), scan_before);
        assert_eq!(index_guard.count(), index_before);
        let snapshot = booted.runtime.catalog.snapshot();
        assert!(
            snapshot
                .plugins
                .iter()
                .any(|p| p.id == "builtin:float.synth" && p.available && p.enabled)
        );
        assert!(!snapshot.plugins.iter().any(|p| p.id == id));
        booted.runtime.shutdown().unwrap();
        drop(booted);
        directory.close().unwrap();
    }

    #[test]
    fn headless_boot_restores_catalog_before_background_sound_learning() {
        let directory = tempfile::tempdir().unwrap();
        let config = directory.path().join("config");
        std::fs::create_dir(&config).unwrap();
        let id = "vst3:00112233445566778899AABBCCDDEEFF";
        std::fs::write(
            config.join("plugin-catalog.json"),
            serde_json::to_vec(&vec![crate::plugin_catalog::PluginCatalogEntry {
                id: id.into(),
                name: "Cached instrument".into(),
                backend: float_plugin::BackendKind::Vst3,
                support: float_plugin::BackendKind::Vst3.support_level(),
                role: float_plugin::PluginCapability::Instrument,
                available: true,
                availability_reason: None,
                enabled: true,
                bundle_path: None,
            }])
            .unwrap(),
        )
        .unwrap();
        let booted = crate::boot::boot_legacy_fixture(
            &BootOptions {
                project_dir: directory.path().join("catalog-boot"),
                force_new: true,
                app_version: "test".into(),
                config_dir: config,
                work_root: directory.path().join("work"),
                audio: AudioMode::Null,
                plugin_catalog: None,
            },
            &crate::boot::NonInteractivePrompter::default(),
        )
        .unwrap();
        // No catalog/Agent request has run: saved-state learning must already
        // have the installed identities it needs to select instrument states.
        assert!(
            booted
                .runtime
                .catalog
                .snapshot()
                .plugins
                .iter()
                .any(|p| p.id == id)
        );
        booted.runtime.shutdown().unwrap();
    }

    #[test]
    fn runtime_shutdown_cancels_the_sound_capture_worker() {
        let directory = tempfile::tempdir().unwrap();
        let booted = boot_runtime(
            &BootOptions {
                project_dir: directory.path().join("sound-capture-shutdown.floatproj"),
                force_new: true,
                app_version: "test".into(),
                config_dir: directory.path().join("config"),
                work_root: directory.path().join("work"),
                audio: AudioMode::Null,
                plugin_catalog: None,
            },
            &crate::boot::NonInteractivePrompter::default(),
        )
        .unwrap();
        let runtime = booted.runtime;
        assert_eq!(
            runtime.facade.plugin_sound_capture_status()["enabled"],
            true
        );
        runtime.shutdown().unwrap();
        assert_eq!(
            runtime.facade.plugin_sound_capture_status()["cancelled"],
            true
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cancelled_handoff_cannot_reopen_imports_during_runtime_shutdown() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("cancel-during-shutdown.floatproj");
        let booted = boot_runtime(
            &BootOptions {
                project_dir: project,
                force_new: true,
                app_version: "test".into(),
                config_dir: directory.path().join("config"),
                work_root: directory.path().join("work"),
                audio: AudioMode::Null,
                plugin_catalog: None,
            },
            &crate::boot::NonInteractivePrompter::default(),
        )
        .unwrap();
        let runtime = Arc::new(booted.runtime);
        let editors = native_plugin_editors::NativeEditors::default();
        editors.begin_handoff().unwrap();
        runtime.facade.pause_imports_for_handoff();
        runtime.agent_adapter.set_handoff_active(true).unwrap();
        let lease = HandoffEditLease {
            gate: Some(runtime.service().freeze_project_edits().unwrap()),
            editors,
            facade: runtime.facade().clone(),
            agent_adapter: Arc::clone(&runtime.agent_adapter),
            release_on_drop: true,
        };
        let (release_worker, hold_worker) = std::sync::mpsc::channel();
        runtime.register_background_thread(std::thread::spawn(move || {
            hold_worker.recv().unwrap();
        }));
        let shutdown_runtime = runtime.clone();
        let shutdown = std::thread::spawn(move || shutdown_runtime.shutdown());
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !runtime
            .shutdown_requested
            .load(std::sync::atomic::Ordering::Acquire)
        {
            assert!(
                std::time::Instant::now() < deadline,
                "runtime never reached its background join"
            );
            std::thread::yield_now();
        }
        // The Service remains alive while teardown joins its background worker. Cancelling
        // can still receive a thaw ACK, but that must not reopen the writer registry.
        drop(lease);
        let wav = directory.path().join("source.wav");
        float_media::write_f32_wave(&wav, &[0.0; 128], 2, 48_000).unwrap();
        let import = runtime.facade().import_media_path(&wav);
        release_worker.send(()).unwrap();
        shutdown.join().unwrap().unwrap();
        assert!(
            matches!(import, Err(DesktopError::ImportsShuttingDown)),
            "a Cancel callback admitted a new disk writer after terminal shutdown already drained imports"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn handoff_cancel_and_recoverable_spawn_failure_restore_import_admission() {
        struct FailedSpawn<'a>(&'a DesktopRuntime);
        impl HandoffEnv for FailedSpawn<'_> {
            type Error = String;
            fn close_session(&self) -> Result<(), String> {
                self.0.facade.pause_imports_for_handoff();
                self.0.close_session()
            }
            fn reacquire_session(&self) -> Result<(), String> {
                self.0.reacquire_session()
            }
            fn current_exe(&self) -> Result<PathBuf, String> {
                Ok(PathBuf::from("float-test"))
            }
            fn spawn_child(
                &self,
                _: &std::path::Path,
                _: Option<&std::path::Path>,
            ) -> Result<(), String> {
                Err("injected spawn failure".into())
            }
            fn exit(&self, _: i32) {
                panic!("a failed spawn must keep the current process alive");
            }
        }
        for fail_spawn in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let project = directory.path().join("handoff.floatproj");
            let booted = boot_runtime(
                &BootOptions {
                    project_dir: project.clone(),
                    force_new: true,
                    app_version: "test".into(),
                    config_dir: directory.path().join("config"),
                    work_root: directory.path().join("work"),
                    audio: AudioMode::Null,
                    plugin_catalog: None,
                },
                &crate::boot::NonInteractivePrompter::default(),
            )
            .unwrap();
            let runtime = booted.runtime;
            let editors = native_plugin_editors::NativeEditors::default();
            editors.begin_handoff().unwrap();
            runtime.facade.pause_imports_for_handoff();
            let gate = runtime.service().freeze_project_edits().unwrap();
            runtime.agent_adapter.set_handoff_active(true).unwrap();
            let lease = HandoffEditLease {
                gate: Some(gate),
                editors: editors.clone(),
                facade: runtime.facade().clone(),
                agent_adapter: Arc::clone(&runtime.agent_adapter),
                release_on_drop: true,
            };
            if fail_spawn {
                lease.seal().unwrap();
                assert!(matches!(
                    execute_handoff(&FailedSpawn(&runtime), Some(&project)),
                    Err(HandoffFailure::Recoverable(_))
                ));
            }
            let wav = directory.path().join("source.wav");
            float_media::write_f32_wave(&wav, &[0.0; 128], 2, 48_000).unwrap();
            assert!(matches!(
                runtime.facade().import_media_path(&wav),
                Err(DesktopError::ImportsShuttingDown)
            ));
            drop(lease);
            // Thaw has a Service acknowledgement before admission reopens: the first import
            // can commit successfully, and a recovered session still owns its project lock.
            assert!(float_persist::SessionGuard::acquire(&project, 0).is_err());
            runtime.facade().import_media_path(&wav).unwrap();
            editors.begin_handoff().unwrap();
            editors.end_handoff();
            runtime.shutdown().unwrap();
        }
    }

    #[test]
    fn autosave_retries_stopped_external_state_without_revision_change() {
        assert!(should_autosave(7, Some(7), true, false));
    }

    #[test]
    fn autosave_skips_unchanged_external_state_during_playback() {
        assert!(!should_autosave(7, Some(7), true, true));
    }

    #[test]
    fn autosave_keeps_revision_changes_and_initial_save_behavior() {
        assert!(should_autosave(8, Some(7), false, true));
        assert!(should_autosave(7, None, false, false));
    }

    #[test]
    fn autosave_skips_unchanged_builtin_only_project() {
        assert!(!should_autosave(7, Some(7), false, false));
    }

    #[test]
    fn startup_document_accepts_one_selection_and_enters_loading() {
        let document = LaunchDocument::default();
        let first =
            std::env::temp_dir().join(format!("float-first-{}.floatproj", uuid::Uuid::new_v4()));
        document.set_state(StartupPhase::Hub, None);
        document
            .choose(first.clone(), StartupProjectKind::New)
            .unwrap();
        assert_eq!(document.state().phase, StartupPhase::Loading);
        assert!(
            document
                .choose(
                    PathBuf::from("/tmp/other.floatproj"),
                    StartupProjectKind::Open
                )
                .is_err()
        );
        document.path.lock().unwrap().take();
        let _ = std::fs::remove_dir(&first);
        document.set_state(StartupPhase::Error, Some("load failed".to_owned()));
        let retry =
            std::env::temp_dir().join(format!("float-retry-{}.floatproj", uuid::Uuid::new_v4()));
        document
            .choose(retry.clone(), StartupProjectKind::New)
            .unwrap();
        assert!(
            document
                .choose(
                    PathBuf::from("/tmp/third.floatproj"),
                    StartupProjectKind::Open
                )
                .is_err()
        );
        document.path.lock().unwrap().take();
        let _ = std::fs::remove_dir(&retry);
    }

    #[test]
    fn new_project_rejects_existing_path() {
        let document = LaunchDocument::default();
        document.set_state(StartupPhase::Hub, None);
        let path =
            std::env::temp_dir().join(format!("float-startup-test-{}", uuid::Uuid::new_v4()));
        std::fs::write(&path, b"occupied").unwrap();
        let result = document.choose(path.clone(), StartupProjectKind::New);
        let _ = std::fs::remove_file(path);
        assert!(result.is_err());
    }

    #[test]
    fn open_project_accepts_a_file_inside_the_project_directory() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("picked.floatproj");
        std::fs::create_dir_all(project.join("manifests")).unwrap();
        std::fs::write(project.join("project.json"), b"{}").unwrap();
        std::fs::write(project.join("manifests/current.json"), b"{}").unwrap();

        assert_eq!(
            resolve_project_open_path(project.join("project.json")),
            project
        );
        assert_eq!(
            resolve_project_open_path(project.join("manifests/current.json")),
            project
        );
        assert_eq!(resolve_project_open_path(project.clone()), project);

        let document = LaunchDocument::default();
        document.set_state(StartupPhase::Hub, None);
        document
            .choose(project.join("project.json"), StartupProjectKind::Open)
            .unwrap();
        let pending = document.path.lock().unwrap();
        let selected = pending.as_ref().unwrap();
        assert_eq!(selected.path, project);
        assert!(!selected.force_new);
    }

    #[test]
    fn new_project_reserves_a_single_file_container_on_every_platform() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("Reserved.floatproj");
        let document = LaunchDocument::default();
        document.set_state(StartupPhase::Hub, None);
        document
            .choose(project.clone(), StartupProjectKind::New)
            .unwrap();
        // No cfg: macOS must reserve a file as well (ADR 0108).
        assert!(project.is_file());
        assert_eq!(std::fs::metadata(&project).unwrap().len(), 0);
    }

    #[test]
    fn open_project_accepts_single_file_projects_only_when_packed() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source.floatproj");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("project.json"), b"{}").unwrap();
        let packed = directory.path().join("Packed.floatproj");
        float_persist::container::pack_container(&source, &packed).unwrap();
        let empty = directory.path().join("Empty.floatproj");
        std::fs::write(&empty, b"").unwrap();

        assert!(is_existing_project(&packed));
        assert!(is_existing_project(&source));
        assert!(!is_existing_project(&empty));

        let document = LaunchDocument::default();
        document.set_state(StartupPhase::Hub, None);
        assert!(document.choose(empty, StartupProjectKind::Open).is_err());
        document
            .choose(packed.clone(), StartupProjectKind::Open)
            .unwrap();
        let pending = document.path.lock().unwrap();
        assert_eq!(pending.as_ref().unwrap().path, packed);
    }

    #[test]
    fn open_project_leaves_unrelated_files_unresolved() {
        let directory = tempfile::tempdir().unwrap();
        let stray = directory.path().join("notes.txt");
        std::fs::write(&stray, b"x").unwrap();
        assert_eq!(resolve_project_open_path(stray.clone()), stray);

        let document = LaunchDocument::default();
        document.set_state(StartupPhase::Hub, None);
        assert!(document.choose(stray, StartupProjectKind::Open).is_err());
    }

    #[test]
    fn settings_state_exists_before_a_project_opens() {
        // Settings is reachable from the startup screen; every state its
        // plug-in and AI commands require must exist without a project.
        let app = manage_app_level_state(tauri::test::mock_builder())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        assert!(
            app.try_state::<crate::plugin_catalog::PluginCatalogManager>()
                .is_some()
        );
        assert!(
            app.try_state::<std::sync::Arc<dyn crate::ai_provider::AiProvider>>()
                .is_some()
        );
        assert!(
            app.try_state::<crate::ai_provider::AiRequestRegistry>()
                .is_some()
        );
        assert!(app.try_state::<crate::secrets::AiSecretManager>().is_some());
        assert!(app.try_state::<std::sync::Arc<DesktopRuntime>>().is_none());
    }

    #[test]
    fn open_project_rejects_missing_path() {
        let document = LaunchDocument::default();
        document.set_state(StartupPhase::Hub, None);
        let path =
            std::env::temp_dir().join(format!("float-missing-{}.floatproj", uuid::Uuid::new_v4()));
        assert!(!path.exists());
        assert!(document.choose(path, StartupProjectKind::Open).is_err());
    }

    #[test]
    fn template_preparation_excludes_other_selection_and_keeps_failure_visible() {
        let document = LaunchDocument::default();
        document.set_state(StartupPhase::Hub, None);
        let path = std::env::temp_dir().join(format!("template-{}", uuid::Uuid::new_v4()));
        let result = document.prepare_project(path.clone(), || {
            assert_eq!(document.state().phase, StartupPhase::Loading);
            assert!(
                document
                    .choose(path.clone(), StartupProjectKind::New)
                    .is_err()
            );
            Err("missing template".into())
        });
        assert!(result.is_err());
        assert_eq!(document.state().phase, StartupPhase::Error);
        assert_eq!(document.state().error.as_deref(), Some("missing template"));
        assert!(document.path.lock().unwrap().is_none());
        assert!(!path.exists());
        document.prepare_project(path.clone(), || Ok(())).unwrap();
        let pending = document.path.lock().unwrap().take().unwrap();
        assert_eq!(pending.path, path);
        assert!(!pending.force_new);
    }

    #[test]
    fn concurrent_new_selection_has_one_winner() {
        let document = std::sync::Arc::new(LaunchDocument::default());
        document.set_state(StartupPhase::Hub, None);
        let path =
            std::env::temp_dir().join(format!("float-race-{}.floatproj", uuid::Uuid::new_v4()));
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let document = std::sync::Arc::clone(&document);
            let barrier = std::sync::Arc::clone(&barrier);
            let path = path.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                document.choose(path, StartupProjectKind::New).is_ok()
            }));
        }
        let winners = handles
            .into_iter()
            .filter_map(|handle| handle.join().ok())
            .filter(|won| *won)
            .count();
        assert_eq!(winners, 1);
        document.path.lock().unwrap().take();
        let _ = std::fs::remove_dir(path);
    }

    #[test]
    fn overlapping_runtime_shutdown_waits_for_workers_before_releasing_session() {
        use crate::boot::{
            BackupPolicy, BootOptions, NonInteractivePrompter, UncleanShutdownPolicy, boot_runtime,
        };
        use crate::runtime::AudioMode;
        use std::sync::mpsc;
        use std::time::Instant;

        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("overlapping-shutdown.floatproj");
        let options = BootOptions {
            project_dir: project.clone(),
            force_new: true,
            app_version: "shutdown-test".to_owned(),
            config_dir: directory.path().join("config"),
            work_root: directory.path().join("work"),
            audio: AudioMode::Null,
            plugin_catalog: None,
        };
        let prompter = NonInteractivePrompter {
            on_unclean: UncleanShutdownPolicy::Discard,
            on_backup: BackupPolicy::Abort,
        };
        let runtime = Arc::new(boot_runtime(&options, &prompter).unwrap().runtime);
        runtime.register_background_thread(spawn_autosave_timer(
            runtime.facade().clone(),
            Arc::clone(&runtime.shutdown_requested),
        ));
        let (release_worker, hold_worker) = mpsc::channel();
        let (worker_ready, wait_worker) = mpsc::channel();
        runtime.register_background_thread(std::thread::spawn(move || {
            worker_ready.send(()).unwrap();
            let _ = hold_worker.recv();
        }));
        wait_worker
            .recv_timeout(Duration::from_secs(2))
            .expect("test worker did not start");

        let (first_done, first_result) = mpsc::channel();
        let first_runtime = Arc::clone(&runtime);
        std::thread::spawn(move || {
            let _ = first_done.send(first_runtime.shutdown());
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while !runtime
            .shutdown_requested
            .load(std::sync::atomic::Ordering::Acquire)
        {
            assert!(Instant::now() < deadline, "shutdown did not begin");
            std::thread::yield_now();
        }

        let (second_done, second_result) = mpsc::channel();
        let (second_started, wait_second) = mpsc::channel();
        let second_runtime = Arc::clone(&runtime);
        std::thread::spawn(move || {
            second_started.send(()).unwrap();
            let _ = second_done.send(second_runtime.shutdown());
        });
        wait_second
            .recv_timeout(Duration::from_secs(2))
            .expect("second shutdown thread did not start");
        std::thread::sleep(Duration::from_millis(30));
        assert!(first_result.try_recv().is_err());
        assert!(second_result.try_recv().is_err());
        assert!(
            float_persist::SessionGuard::acquire(&project, 0).is_err(),
            "session lock must remain held while the first shutdown joins its worker"
        );

        release_worker.send(()).unwrap();
        first_result
            .recv_timeout(Duration::from_secs(3))
            .expect("first shutdown did not finish")
            .unwrap();
        second_result
            .recv_timeout(Duration::from_secs(3))
            .expect("second shutdown did not wait for completion")
            .unwrap();
        let (guard, _) = float_persist::SessionGuard::acquire(&project, 0).unwrap();
        guard.close().unwrap();
    }
}
