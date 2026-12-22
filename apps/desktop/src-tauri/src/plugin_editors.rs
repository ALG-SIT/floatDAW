//! Detached editors share the current processor and only receive instance-scoped IPC.
//!
//! Generic editor windows are owned by the main window so they stay in front of
//! the DAW. Native (sandboxed) editor windows live in a separate sandbox process
//! and cannot be reparented across processes; the sandbox instead floats them
//! (NSFloatingWindowLevel / HWND_TOPMOST) while Float DAW is the active
//! application and restores the normal level otherwise (ADR-0089, "Native editor
//! stacking"). The host only passes its pid via `FLOAT_HOST_PID` at spawn time.

use float_core::InstanceId;
use serde::Serialize;
use tauri::{Emitter, Manager};

use crate::facade::DesktopFacade;
use crate::native_plugin_editors::NativeEditors;

/// Connects Automation RPC to the existing desktop editor window operations.
pub(crate) struct DesktopEditorWindows(pub(crate) tauri::AppHandle);

impl crate::automation::EditorWindows for DesktopEditorWindows {
    fn open(
        &self,
        facade: &DesktopFacade,
        instance: InstanceId,
    ) -> Result<serde_json::Value, String> {
        let opened = open(&self.0, facade, instance)?;
        serde_json::to_value(opened).map_err(|error| error.to_string())
    }

    fn close(&self, instance: InstanceId) -> Result<(), String> {
        close(&self.0, instance)
    }
}

/// Window transport selected for the editor.
#[derive(Clone, Debug, Serialize)]
pub struct EditorOpened {
    /// Generic application editor or child-owned native editor.
    pub kind: &'static str,
    /// Application window label, absent for a native plugin child window.
    pub window_label: Option<String>,
    /// Product title. Use the instance identifier, not this label, for targeting.
    pub window_title: String,
    /// Track containing this instance.
    pub track_name: String,
    /// One-based chain position.
    pub slot: usize,
    /// Actual owning application and process for native computer-use targeting.
    pub owner: Option<EditorOwner>,
    /// Availability of the Float-provided capture/input backend on this platform.
    pub computer_use: EditorComputerUse,
}

/// Platform-neutral availability of scoped editor capture and input.
#[derive(Clone, Debug, Serialize)]
pub struct EditorComputerUse {
    /// Both snapshot and input are supported for this native editor and OS.
    pub available: bool,
    /// Explanation and fallback when the backend is unavailable.
    pub reason: Option<&'static str>,
}

fn computer_use(native: bool) -> EditorComputerUse {
    let available = native && float_engine::NativePluginEditor::computer_use_supported();
    EditorComputerUse {
        available,
        reason: if available {
            None
        } else {
            Some(
                "Scoped vendor-screen capture/input requires a native editor and macOS 14.4+ or a Windows Graphics Capture capable Windows 10 version 1903+/11 system. Check window visibility and OS capture policy. AU is macOS-only.",
            )
        },
    }
}

/// Application identity captured from the running editor's host.
#[derive(Clone, Debug, Serialize)]
pub struct EditorOwner {
    /// Owning process identifier; it can change after a host restart.
    pub process_id: u32,
    /// Actual launched executable, including explicit helper overrides.
    pub executable: std::path::PathBuf,
    /// Enclosing macOS application bundle, when the executable belongs to one.
    pub app_path: Option<std::path::PathBuf>,
}

fn editor_owner((process_id, executable): (u32, std::path::PathBuf)) -> EditorOwner {
    let app_path = executable
        .ancestors()
        .find(|path| path.extension().is_some_and(|extension| extension == "app"))
        .map(std::path::Path::to_owned);
    EditorOwner {
        process_id,
        executable,
        app_path,
    }
}

pub(crate) fn label(instance: InstanceId) -> String {
    format!("plugin-editor-{}", instance.as_uuid())
}

/// Resolves a MIDI clip within the drum instance scope before notifying the main editor.
pub(crate) fn focus_drum_midi_clip(
    app: &tauri::AppHandle,
    facade: &crate::facade::DesktopFacade,
    instance: InstanceId,
    clip_id: float_core::ClipId,
) -> Result<(), String> {
    let (project, _) = facade.project_snapshot().map_err(|e| e.to_string())?;
    let exists = project.tracks().iter().any(|track| {
        track.chain().iter().any(|effect| {
            effect.id() == instance
                && effect.plugin_id().backend == float_core::PluginBackendKind::BuiltIn
                && effect.plugin_id().id == "float.drums"
        }) && track.clips().iter().any(|clip| {
            clip.id == clip_id && matches!(clip.content, float_core::ClipContent::Midi(_))
        })
    });
    if !exists {
        return Err("MIDI clip does not belong to this drum editor".to_owned());
    }
    let main = app
        .get_webview_window("main")
        .ok_or("main window not found")?;
    main.emit_to("main", "float://focus-drum-midi-clip", clip_id)
        .map_err(|e| e.to_string())?;
    if let Some(editor) = app.get_webview_window(&label(instance)) {
        editor.hide().map_err(|e| e.to_string())?;
    }
    main.set_focus().map_err(|e| e.to_string())
}

/// Main may select an instance; detached windows can access only their own instance.
pub(crate) fn authorize(window_label: &str, instance: InstanceId) -> Result<(), String> {
    if window_label == "main" || window_label == label(instance) {
        Ok(())
    } else {
        Err("this editor cannot access another plugin instance".to_owned())
    }
}

/// Only the main window and detached plug-in editor windows may request a transport toggle.
pub(crate) fn authorize_transport_toggle(window_label: &str) -> Result<(), String> {
    if window_label == "main" || window_label.starts_with("plugin-editor-") {
        Ok(())
    } else {
        Err("this window cannot request a transport toggle".to_owned())
    }
}

/// Which concrete detached editor window currently owns each label.
///
/// A label is reused when an editor is closed and opened again, but every concrete window gets a new,
/// never-repeated generation. Transport tickets are bound to that generation, and a window's destruction
/// retires only its own generation, so a late `Destroyed` of an old window cannot touch a newer one.
#[derive(Debug, Default)]
pub(crate) struct EditorWindows {
    next: u64,
    live: std::collections::HashMap<String, u64>,
}

impl EditorWindows {
    /// A new concrete window takes `label`; the previous generation (if any) is no longer current.
    pub(crate) fn begin(&mut self, label: &str) -> u64 {
        self.next += 1;
        self.live.insert(label.to_owned(), self.next);
        self.next
    }

    /// The window of `generation` is gone. Only clears the label if that generation still owns it.
    pub(crate) fn end(&mut self, label: &str, generation: u64) -> bool {
        if self.live.get(label) == Some(&generation) {
            self.live.remove(label);
            true
        } else {
            false
        }
    }

    /// The generation owning `label` for IPC admission: the main window is always 0, a detached editor
    /// must be a live registered window, anything else is refused.
    pub(crate) fn admission(&self, label: &str) -> Result<u64, String> {
        if label == "main" {
            return Ok(0);
        }
        self.live
            .get(label)
            .copied()
            .ok_or_else(|| "this editor window is not live".to_owned())
    }
}

fn editor_windows() -> &'static std::sync::Mutex<EditorWindows> {
    static WINDOWS: std::sync::OnceLock<std::sync::Mutex<EditorWindows>> =
        std::sync::OnceLock::new();
    WINDOWS.get_or_init(Default::default)
}

/// Window generation of the calling window for transport IPC (see [`EditorWindows::admission`]).
pub(crate) fn transport_window_generation(window_label: &str) -> Result<u64, String> {
    authorize_transport_toggle(window_label)?;
    editor_windows()
        .lock()
        .map_err(|_| "editor window registry is unavailable".to_owned())?
        .admission(window_label)
}

/// A new concrete window takes `label`; its generation exists before the page can register a ticket.
pub(crate) fn window_opened(label: &str) -> Result<u64, String> {
    Ok(editor_windows()
        .lock()
        .map_err(|_| "editor window registry is unavailable".to_owned())?
        .begin(label))
}

/// Runs `operation` only while the concrete window `generation` of `label` is still live.
///
/// The registry guard is held across `operation`, so admission and the ledger work it performs cannot
/// interleave with [`window_destroyed`]: a command that captured `generation` before its window was
/// destroyed is refused afterwards, even when a newer window now owns the same label. Lock order is always
/// registry, then facade ledger.
pub(crate) fn with_live_window<R>(
    label: &str,
    generation: u64,
    operation: impl FnOnce() -> R,
) -> Result<R, String> {
    let windows = editor_windows()
        .lock()
        .map_err(|_| "editor window registry is unavailable".to_owned())?;
    if windows.admission(label) != Ok(generation) {
        return Err("this editor window is not live".to_owned());
    }
    let result = operation();
    drop(windows);
    Ok(result)
}

/// Destruction of the concrete window `generation` of `label`: forgets it and retires only its tickets.
///
/// Both steps happen under the registry guard (see [`with_live_window`]), so no registration of this
/// generation can land after the retirement.
pub(crate) fn window_destroyed(facade: &crate::DesktopFacade, label: &str, generation: u64) {
    let mut windows = editor_windows()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    windows.end(label, generation);
    facade.transport_retire_window(label, generation);
}

fn require_running_processor(
    health: Option<float_tools::PluginHealthStatus>,
) -> Result<(), String> {
    use float_tools::PluginHealthStatus;
    match health {
        Some(PluginHealthStatus::Unavailable | PluginHealthStatus::Crashed | PluginHealthStatus::IntentionallyClosed) => Err(
            "plugin processor is unavailable; check plug-in health and the matching float-plugin-host executable, then retry the plug-in before opening its editor".into(),
        ),
        // Built-ins and disabled inserts may have no health entry. A running
        // processor without a vendor view can still use the generic editor.
        _ => Ok(()),
    }
}

pub(crate) fn open(
    app: &tauri::AppHandle,
    facade: &crate::facade::DesktopFacade,
    instance: InstanceId,
) -> Result<EditorOpened, String> {
    open_for_ui(app, facade, instance, true)
}

pub(crate) fn open_for_ui(
    app: &tauri::AppHandle,
    facade: &crate::facade::DesktopFacade,
    instance: InstanceId,
    prefer_native: bool,
) -> Result<EditorOpened, String> {
    let editors = app.state::<NativeEditors>();
    editors.with_window_operation(instance, || {
        open_window(app, &editors, facade, instance, prefer_native, None)
    })
}

fn prefers_native(backend: float_core::PluginBackendKind, requested: bool) -> bool {
    requested || uses_native_bar(backend)
}

fn uses_native_bar(backend: float_core::PluginBackendKind) -> bool {
    use float_core::PluginBackendKind::{Au, Vst3};
    backend == Vst3 || (cfg!(target_os = "macos") && backend == Au)
}

// The caller holds the per-instance *window* gate, not the supervisor's
// lifecycle gate. A committed preset may have replaced the processor.
pub(crate) fn open_window(
    app: &tauri::AppHandle,
    editors: &NativeEditors,
    facade: &crate::facade::DesktopFacade,
    instance: InstanceId,
    prefer_native: bool,
    resume: Option<crate::native_plugin_editors::settings::Controller>,
) -> Result<EditorOpened, String> {
    let state = facade.plugin_editor_state(instance)?;
    let instance_id = instance.as_uuid().to_string();
    require_running_processor(
        facade
            .query_ui_plugin_health()
            .map_err(|_| "plugin health could not be checked")?
            .into_iter()
            .find(|entry| entry.instance_id == instance_id)
            .map(|entry| entry.status),
    )?;
    let label = label(instance);
    let (track_name, slot) = facade.plugin_editor_location(instance)?;
    let backend = match state.plugin_id.backend {
        float_core::PluginBackendKind::BuiltIn => "builtin",
        float_core::PluginBackendKind::Au => "au",
        float_core::PluginBackendKind::Vst3 => "vst3",
        float_core::PluginBackendKind::Clap => "clap",
    };
    let key = format!("{backend}:{}", state.plugin_id.id);
    let catalog = app
        .state::<crate::plugin_catalog::PluginCatalogManager>()
        .snapshot();
    let display_name = catalog
        .plugins
        .iter()
        .find(|entry| entry.id == key)
        .map(|entry| entry.name.clone())
        .unwrap_or_else(|| crate::facade::friendly_plugin_name(&state.plugin_id));
    // The editor label and native session carry identity, not the visible title.
    let title = display_name;
    let bar = uses_native_bar(state.plugin_id.backend)
        .then(|| crate::native_plugin_editors::settings::Controller::new(app, &state, resume));
    if editors.prepare_window(
        facade,
        &state,
        &title,
        prefers_native(state.plugin_id.backend, prefer_native),
        bar,
    )? {
        // A generic window may already exist from an earlier open while the
        // native view was unavailable. Yield it so one instance never ends up
        // with two live editors fighting over revision-fenced gestures.
        if let Err(error) = close_generic_window(app, &label) {
            let _ = editors.close(instance);
            return Err(error);
        }
        return Ok(EditorOpened {
            kind: "native",
            computer_use: computer_use(true),
            window_label: None,
            window_title: title,
            track_name,
            slot,
            owner: editors.owner_process(instance).map(editor_owner),
        });
    }
    let builtin = state.plugin_id.backend == float_core::PluginBackendKind::BuiltIn;
    if let Some(window) = app.get_webview_window(&label) {
        window
            .set_title(&title)
            .map_err(|_| "plugin editor title could not be updated")?;
        window
            .show()
            .map_err(|_| "plugin editor could not be shown")?;
        window
            .set_focus()
            .map_err(|_| "plugin editor could not be focused")?;
    } else {
        let theme = crate::appearance::saved_preference(app);
        let make_builder = || {
            tauri::WebviewWindowBuilder::new(
                app,
                &label,
                tauri::WebviewUrl::App(
                    format!("index.html?plugin-editor={}", instance.as_uuid()).into(),
                ),
            )
            .title(&title)
            // Built-in devices draw a display, meters and a control row side by side.
            .inner_size(
                if builtin { 780.0 } else { 620.0 },
                if builtin { 600.0 } else { 520.0 },
            )
            .min_inner_size(360.0, 280.0)
            .theme(crate::appearance::native_theme(theme))
        };
        // Owned/child window: stays above the DAW window (macOS child window,
        // Windows owner window, Linux transient) without becoming globally
        // always-on-top. If the main window is unavailable or the platform
        // rejects the parent, fall back to an independent window.
        let owned = app
            .get_webview_window("main")
            .and_then(|main| make_builder().parent(&main).ok());
        // The generation exists before the page can register a ticket.
        let generation = window_opened(&label)?;
        let window = match owned.unwrap_or_else(make_builder).build() {
            Ok(window) => window,
            Err(_) => {
                window_destroyed(facade, &label, generation);
                return Err("plugin editor could not be opened".into());
            }
        };
        let closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let destroyed = closed.clone();
        let destroyed_facade = facade.clone();
        let destroyed_label = label.clone();
        window.on_window_event(move |event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                destroyed.store(true, std::sync::atomic::Ordering::Release);
                // The webview's own cleanup is not guaranteed to run: retire this window's tickets here.
                window_destroyed(&destroyed_facade, &destroyed_label, generation);
            }
        });
        let facade = facade.clone();
        let tracked_window = window.clone();
        // Track this concrete window's lifetime, never a reused label from a newer window.
        let started = std::thread::Builder::new()
            .name("float-editor-lifecycle".to_owned())
            .spawn(move || {
                while !closed.load(std::sync::atomic::Ordering::Acquire) {
                    if !facade.plugin_instance_exists(instance).unwrap_or(false) {
                        if !closed.load(std::sync::atomic::Ordering::Acquire) {
                            let _ = tracked_window.close();
                        }
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
            });
        if started.is_err() {
            let _ = close_generic_window(app, &label);
            return Err("plugin editor lifecycle could not start".into());
        }
    }
    Ok(EditorOpened {
        kind: "generic",
        computer_use: computer_use(false),
        window_label: Some(label),
        window_title: title,
        track_name,
        slot,
        owner: std::env::current_exe()
            .ok()
            .map(|executable| editor_owner((std::process::id(), executable))),
    })
}

pub(crate) fn close(app: &tauri::AppHandle, instance: InstanceId) -> Result<(), String> {
    let editors = app.state::<NativeEditors>();
    editors.with_window_operation(instance, || {
        editors.close(instance)?;
        close_generic_window(app, &label(instance))
    })
}

fn close_generic_window(app: &tauri::AppHandle, label: &str) -> Result<(), String> {
    let Some(window) = app.get_webview_window(label) else {
        return Ok(());
    };
    let (destroyed, done) = std::sync::mpsc::sync_channel(1);
    window.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::Destroyed) {
            let _ = destroyed.try_send(());
        }
    });
    // Tauri only queues close. Keep the instance gate until the old label is
    // gone so a concurrent open cannot refocus a webview already being closed.
    if window.close().is_ok() && app.get_webview_window(label).is_some() {
        let _ = done.recv_timeout(std::time::Duration::from_secs(2));
    }
    if app.get_webview_window(label).is_some() {
        return Err("plugin editor could not be closed".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_open_prefers_vst3_and_macos_au_only() {
        use float_core::PluginBackendKind::*;
        for requested in [false, true] {
            assert!(prefers_native(Vst3, requested));
            assert_eq!(
                prefers_native(Au, requested),
                requested || cfg!(target_os = "macos")
            );
            for backend in [Clap, BuiltIn] {
                assert_eq!(prefers_native(backend, requested), requested);
            }
        }
    }
    #[test]
    fn failed_processors_cannot_report_generic_editor_success() {
        use float_tools::PluginHealthStatus;
        for status in [
            PluginHealthStatus::Unavailable,
            PluginHealthStatus::Crashed,
            PluginHealthStatus::IntentionallyClosed,
        ] {
            assert!(require_running_processor(Some(status)).is_err());
        }
        for status in [
            None,
            Some(PluginHealthStatus::Available),
            Some(PluginHealthStatus::BypassedUnhealthy),
        ] {
            assert!(require_running_processor(status).is_ok());
        }
    }
    #[test]
    fn computer_use_targets_the_inner_host_bundle_and_preserves_raw_executables() {
        let executable = std::path::PathBuf::from(
            "/Applications/Float DAW.app/Contents/Helpers/FloatPluginHost.app/Contents/MacOS/float-plugin-host",
        );
        let owner = editor_owner((42, executable.clone()));
        assert_eq!(owner.process_id, 42);
        assert_eq!(owner.executable, executable);
        assert_eq!(
            owner.app_path.unwrap(),
            std::path::PathBuf::from(
                "/Applications/Float DAW.app/Contents/Helpers/FloatPluginHost.app"
            )
        );
        assert!(
            editor_owner((43, std::path::PathBuf::from("/opt/float-plugin-host")))
                .app_path
                .is_none()
        );
    }

    #[test]
    fn a_late_destroyed_of_an_old_window_does_not_clear_a_newer_window_with_the_same_label() {
        let mut windows = EditorWindows::default();
        let old = windows.begin("plugin-editor-a");
        let other = windows.begin("plugin-editor-b");
        let newer = windows.begin("plugin-editor-a");
        assert_ne!(old, newer);
        assert!(
            !windows.end("plugin-editor-a", old),
            "stale Destroyed is ignored"
        );
        assert_eq!(windows.admission("plugin-editor-a"), Ok(newer));
        assert_eq!(windows.admission("plugin-editor-b"), Ok(other));
        assert!(windows.end("plugin-editor-a", newer));
        assert!(
            windows.admission("plugin-editor-a").is_err(),
            "a destroyed window is not admitted"
        );
        assert_eq!(windows.admission("main"), Ok(0));
        assert!(windows.admission("plugin-editor-unregistered").is_err());
    }

    #[test]
    fn detached_window_scope_cannot_cross_instances_or_use_lookalike_labels() {
        let a = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let b = InstanceId::from_uuid(uuid::Uuid::new_v4());
        assert!(authorize("main", a).is_ok());
        assert!(authorize(&label(a), a).is_ok());
        assert!(authorize(&label(a), b).is_err());
        assert!(authorize(&format!("{}-extra", label(a)), a).is_err());
        assert!(authorize("untrusted", a).is_err());
    }
}

#[cfg(test)]
mod transport_window_tests {
    use super::{transport_window_generation, window_destroyed, window_opened};
    use crate::facade::transport_lifecycle_tests::{boot, live};

    #[test]
    fn a_command_that_captured_a_window_generation_cannot_register_after_destroyed() {
        use crate::commands::{
            transport_register_blocking, transport_release_blocking, transport_toggle_blocking,
        };
        let directory = tempfile::tempdir().unwrap();
        let booted = boot(&directory);
        let facade = &booted.facade;
        let label = format!("plugin-editor-{}", uuid::Uuid::new_v4());
        assert_eq!(label.len(), 50, "the real InstanceId label");
        let other_label = format!("plugin-editor-{}", uuid::Uuid::new_v4());
        let other_generation = window_opened(&other_label).unwrap();
        let other = transport_register_blocking(facade, &other_label, other_generation).unwrap();
        for cycle in 0..100 {
            let generation = window_opened(&label).unwrap();
            // The async command read the generation, then its blocking closure was delayed.
            let captured = transport_window_generation(&label).unwrap();
            assert_eq!(captured, generation);
            let ticket = transport_register_blocking(facade, &label, captured).unwrap();
            window_destroyed(facade, &label, generation);
            assert_eq!(live(facade), 1, "cycle {cycle}: only the other window");
            // Late closures of the dead generation: register, release and toggle are all refused.
            assert!(transport_register_blocking(facade, &label, captured).is_err());
            assert!(transport_release_blocking(facade, &label, captured, &ticket).is_err());
            assert!(
                transport_toggle_blocking(facade, &label, captured, &format!("{ticket}:1"))
                    .is_err()
            );
            assert_eq!(live(facade), 1, "cycle {cycle}: no leaked ticket");
            // A newer window with the same label is not admitted for the old generation either.
            let newer = window_opened(&label).unwrap();
            assert!(transport_register_blocking(facade, &label, captured).is_err());
            assert_eq!(live(facade), 1);
            let fresh = transport_register_blocking(facade, &label, newer).unwrap();
            assert_eq!(live(facade), 2);
            window_destroyed(facade, &label, newer);
            assert!(
                transport_toggle_blocking(facade, &label, newer, &format!("{fresh}:1")).is_err()
            );
        }
        assert_eq!(live(facade), 1);
        assert!(
            transport_toggle_blocking(
                facade,
                &other_label,
                other_generation,
                &format!("{other}:1")
            )
            .is_ok(),
            "another window keeps its ticket"
        );
        window_destroyed(facade, &other_label, other_generation);
        // The main window is generation 0 and needs no registry entry.
        let main = transport_register_blocking(facade, "main", 0).unwrap();
        assert!(transport_toggle_blocking(facade, "main", 0, &format!("{main}:1")).is_ok());
        assert!(transport_register_blocking(facade, "plugin-editor-unknown", 1).is_err());
        booted.runtime.close_session().unwrap();
    }

    #[test]
    fn destroyed_racing_late_registrations_leaves_no_live_ticket() {
        use crate::commands::transport_register_blocking;
        let directory = tempfile::tempdir().unwrap();
        let booted = boot(&directory);
        let facade = &booted.facade;
        let label = format!("plugin-editor-{}", uuid::Uuid::new_v4());
        for cycle in 0..100 {
            let generation = window_opened(&label).unwrap();
            let barrier = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    barrier.wait();
                    // May win or lose; either way Destroyed must leave nothing behind.
                    let _ = transport_register_blocking(facade, &label, generation);
                });
                barrier.wait();
                window_destroyed(facade, &label, generation);
            });
            assert!(transport_register_blocking(facade, &label, generation).is_err());
            assert_eq!(live(facade), 0, "cycle {cycle}");
        }
        booted.runtime.close_session().unwrap();
    }
}
