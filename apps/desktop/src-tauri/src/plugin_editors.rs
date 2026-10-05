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
use tauri::Manager;

/// Window transport selected for the editor.
#[derive(Clone, Debug, Serialize)]
pub struct EditorOpened {
    /// Generic application editor or child-owned native editor.
    pub kind: &'static str,
    /// Application window label, absent for a native plugin child window.
    pub window_label: Option<String>,
}

pub(crate) fn label(instance: InstanceId) -> String {
    format!("plugin-editor-{}", instance.as_uuid())
}

/// Main may select an instance; detached windows can access only their own instance.
pub(crate) fn authorize(window_label: &str, instance: InstanceId) -> Result<(), String> {
    if window_label == "main" || window_label == label(instance) {
        Ok(())
    } else {
        Err("this editor cannot access another plugin instance".to_owned())
    }
}

pub(crate) fn open(
    app: &tauri::AppHandle,
    facade: &crate::DesktopFacade,
    instance: InstanceId,
) -> Result<EditorOpened, String> {
    let state = facade.plugin_editor_state(instance)?;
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
    let title = format!("{display_name} — {track_name} ({slot}) — Float DAW");
    if app
        .state::<crate::native_plugin_editors::NativeEditors>()
        .open(facade, &state, &title)?
    {
        // A generic window may already exist from an earlier open while the
        // native view was unavailable. Yield it so one instance never ends up
        // with two live editors fighting over revision-fenced gestures.
        if let Some(stale) = app.get_webview_window(&label) {
            let _ = stale.close();
        }
        return Ok(EditorOpened {
            kind: "native",
            window_label: None,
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
        let window = owned
            .unwrap_or_else(make_builder)
            .build()
            .map_err(|_| "plugin editor could not be opened")?;
        let closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let destroyed = closed.clone();
        window.on_window_event(move |event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                destroyed.store(true, std::sync::atomic::Ordering::Release);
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
            let _ = window.close();
            return Err("plugin editor lifecycle could not start".into());
        }
    }
    Ok(EditorOpened {
        kind: "generic",
        window_label: Some(label),
    })
}

pub(crate) fn close(app: &tauri::AppHandle, instance: InstanceId) -> Result<(), String> {
    app.state::<crate::native_plugin_editors::NativeEditors>()
        .close(instance)?;
    if let Some(window) = app.get_webview_window(&label(instance)) {
        window
            .close()
            .map_err(|_| "plugin editor could not be closed")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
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
