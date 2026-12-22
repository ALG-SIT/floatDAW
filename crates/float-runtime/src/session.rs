//! Session lifetime and workers shared by the desktop and headless shells.
use crate::acp;
use crate::events::{self, EventSink};
use crate::facade::{BackendStatusView, DesktopFacade, TransportView};
use crate::headless;
use crate::runtime::{AudioHost, ResidentHttpServer};
use float_engine::EngineServiceThread;
use float_tools::{BridgeServer, HttpAuthRegistry};
use serde::Serialize;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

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

impl Default for StartupState {
    fn default() -> Self {
        Self {
            phase: StartupPhase::Loading,
            non_interactive: false,
            error: None,
        }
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

/// A shell request decoded using the same ACP protocol as automation.
#[derive(serde::Deserialize)]
#[serde(transparent)]
pub struct AcpRequest(crate::acp::Request);

impl DesktopRuntime {
    /// Stops imports and transport clients before releasing the session.
    pub fn close_for_handoff(&self) -> Result<(), String> {
        // Stop and join every import worker before releasing the lock, so no background thread
        // is still writing into a project the successor process is about to take over.
        self.facade.pause_imports_for_handoff();
        // Retire every transport ticket and queued press of this project before the successor can open it.
        self.facade.transport_seal_for_handoff();
        self.close_session()
    }

    /// Restores the session lock before reopening transport admission.
    pub fn restore_after_handoff(&self) -> Result<(), String> {
        // Admission reopens only once the session guard is back; a failed reacquire stays sealed.
        self.reacquire_session()?;
        self.facade.transport_reopen_after_handoff();
        Ok(())
    }

    /// Returns the session adapter used to install GUI callbacks.
    pub fn agent_adapter(&self) -> &Arc<crate::agent_adapter::DesktopAgentAdapter> {
        &self.agent_adapter
    }

    /// Starts event delivery under the session shutdown barrier.
    pub fn start_event_pump(&self, sink: impl EventSink, facade: DesktopFacade) {
        self.register_background_thread(spawn_event_pump(
            sink,
            facade,
            Arc::clone(&self.shutdown_requested),
        ));
    }

    /// Registers periodic persistence with the session lifetime.
    pub fn start_autosave(&self, facade: DesktopFacade) {
        self.register_background_thread(spawn_autosave_timer(
            facade,
            Arc::clone(&self.shutdown_requested),
        ));
    }

    /// Applies live output and metronome settings outside the audio callback.
    pub fn apply_audio_settings(
        &self,
        audio: &crate::settings::AudioSettings,
        input_period_changed: bool,
    ) -> Result<(), String> {
        // The audio mutex only guards the host handle; it must stay held while the
        // reconfigure round trip runs because that is the sole way to reach the host.
        if let Some(host) = self
            .audio
            .lock()
            .map_err(|_| "audio host lock poisoned")?
            .as_ref()
        {
            // Match startup: an unset rate request preserves the project rate. Applying
            // a device/buffer change must not silently resample a 48 kHz project.
            let project_rate = self
                .service()
                .snapshot()
                .map_err(|error| error.to_string())?
                .project()
                .meta()
                .sample_rate();
            // An unapplied metronome change is not a period-only edit either.
            let skip_if_unchanged = input_period_changed
                && audio.metronome_volume == self.service().transport().metronome_volume();
            host.apply_settings(audio, project_rate, skip_if_unchanged)?;
        }
        // Read the metronome flag straight from the shared transport atomics instead of
        // building a full project state snapshot through the Service thread.
        let enabled = self.service().transport().is_metronome_enabled();
        self.facade
            .set_metronome(enabled, audio.metronome_volume)
            .map_err(|error| error.to_string())
    }

    /// Returns the resident MCP endpoint when the service is running.
    pub fn mcp_url(&self) -> Result<Option<String>, String> {
        let http = self.http.lock().map_err(|e| e.to_string())?;
        Ok(http
            .as_ref()
            .and_then(|h| h.address())
            .map(|addr| format!("http://{addr}/mcp")))
    }

    /// Dispatches an ACP request against this session’s project.
    pub async fn acp_request(&self, request: AcpRequest) -> Result<serde_json::Value, String> {
        self.acp.request(request.0, self.facade.clone()).await
    }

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

    #[cfg(any(test, feature = "test-support"))]
    /// Observes the catalog actually selected during boot.
    pub fn catalog_snapshot(&self) -> crate::plugin_catalog::PluginCatalogSnapshot {
        self.catalog.snapshot()
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Reports entry into shutdown before background workers are joined.
    pub fn is_shutdown_requested(&self) -> bool {
        self.shutdown_requested
            .load(std::sync::atomic::Ordering::Acquire)
    }

    #[cfg(any(test, feature = "test-support"))]
    /// Installs a controlled worker to exercise shutdown and handoff races.
    pub fn register_test_worker(&self, worker: std::thread::JoinHandle<()>) {
        self.register_background_thread(worker);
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
pub fn use_persistent_vst3_scan_cache() {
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

/// Seeds the private catalog or starts discovery and loop indexing.
pub fn discover_native_startup(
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
mod tests {
    use super::*;
    use crate::boot::{BootOptions, boot_runtime};
    use crate::runtime::AudioMode;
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
