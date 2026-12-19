use float_core::{ActionId, ActionSource, Batch, ClipId, InstanceId, MediaId, TrackId, TrackParam};
use float_tools::{
    CommitView, ComparePreviewResult, DraftView, HttpGrant, ParameterMetadata, PreviewResult,
    ProposalResult, RejectDraftResult, SampleRange, TransportStateView,
};
use serde::Serialize;
use std::sync::Arc;
use std::time::Duration;
use tauri::{Emitter, Manager, State};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use uuid::Uuid;

use crate::DesktopRuntime;
use crate::ai_planning::ChatAiResult;
pub(crate) use crate::ai_planning::UnregisterGuard;
use crate::facade::{
    DesktopSemanticSummary, DesktopStateView, HistoryMoveView, MediaResolutionAction,
    TransportAction,
};

// Facade calls wait synchronously for the serialized Service thread. Foreign
// plug-in initialization and state capture can take seconds; never occupy an
// async executor thread while waiting, even for nominally cheap snapshots.
async fn run_service_call<T: Send + 'static>(
    operation: &'static str,
    call: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(call)
        .await
        .map_err(|_| format!("{operation} worker failed"))?
}

const EVENT_NAME: &str = "float://event";

/// Invokes a shared production operation through the same API as external agents.
#[tauri::command]
pub async fn agent_call(
    state: State<'_, Arc<DesktopRuntime>>,
    method: String,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let facade = state.facade.clone();
    run_service_call("agent_call", move || {
        facade.agent_call(method, params).map_err(error_string)
    })
    .await
}

/// Returns operation descriptions and schemas shared with MCP and headless clients.
#[tauri::command]
pub async fn get_agent_tools(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<Vec<float_tools::AgentToolDescription>, String> {
    let facade = state.facade.clone();
    run_service_call("get_agent_tools", move || Ok(facade.get_agent_tools())).await
}

#[derive(Clone, Debug, Serialize)]
pub struct SubscriptionView {
    event_name: &'static str,
    transport_hz: u8,
}

#[derive(Clone, Debug, Serialize)]
pub struct ApprovedHttpGrant {
    grant: HttpGrant,
    token: String,
}

#[tauri::command]
pub async fn wait_until_ready(app: tauri::AppHandle) -> Result<(), String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        if app.try_state::<Arc<DesktopRuntime>>().is_some() {
            return Ok(());
        }
        // A synchronous command runs on Tauri's main thread. Yielding here is
        // essential: the native folder picker also needs that thread to deliver
        // its completion callback during startup.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Err("desktop runtime did not become ready before timeout".to_owned())
}

/// Returns the project hub/loading/ready state before a project runtime exists.
#[tauri::command]
pub async fn get_startup_state(
    state: State<'_, std::sync::Arc<crate::LaunchDocument>>,
) -> Result<crate::StartupState, String> {
    state.frontend_startup_state()
}

/// Selects a project for the startup worker. The native picker is used only when no path is supplied.
#[tauri::command]
pub async fn choose_startup_project(
    app: tauri::AppHandle,
    state: State<'_, std::sync::Arc<crate::LaunchDocument>>,
    kind: String,
    path: Option<String>,
) -> Result<(), String> {
    state.ensure_hub_committed()?;
    let kind = match kind.as_str() {
        "new" => crate::StartupProjectKind::New,
        "open" => crate::StartupProjectKind::Open,
        _ => return Err("kind must be new or open".to_owned()),
    };
    let path = if let Some(path) = path {
        std::path::PathBuf::from(path)
    } else {
        let selected = match kind {
            crate::StartupProjectKind::New => app
                .dialog()
                .file()
                .set_title("Create Float DAW Project")
                .set_file_name("Untitled.floatproj")
                .add_filter("Float DAW Project", &["floatproj"])
                .blocking_save_file(),
            // Single-file projects are picked as one file. Legacy directory projects (old
            // macOS packages, folder projects) are opened by picking their project.json,
            // which `LaunchDocument::choose` maps back to the folder.
            crate::StartupProjectKind::Open => app
                .dialog()
                .file()
                .set_title("Open Float DAW Project")
                .add_filter("Float DAW Project", &["floatproj"])
                .add_filter("Float DAW project folder (project.json)", &["json"])
                .blocking_pick_file(),
        };
        let Some(selected) = selected else {
            return Ok(());
        };
        selected.into_path().map_err(error_string)?
    };
    let mut path = path;
    if matches!(kind, crate::StartupProjectKind::New)
        && path
            .extension()
            .is_none_or(|extension| extension != "floatproj")
    {
        path.set_extension("floatproj");
    }
    state.choose(path, kind).map_err(|error| error.to_owned())
}

/// Returns to the project hub after the user settles unsaved work.
#[tauri::command]
pub async fn return_to_startup_hub(app: tauri::AppHandle) -> Result<(), String> {
    if app
        .try_state::<std::sync::Arc<crate::LaunchDocument>>()
        .is_some_and(|state| state.state().non_interactive)
    {
        return Err("returning to the project hub is unavailable in non-interactive mode".into());
    }
    crate::begin_return_to_startup_hub(app);
    Ok(())
}

/// Lists projects remembered by the startup hub, including availability.
#[tauri::command]
pub async fn get_recent_projects(app: tauri::AppHandle) -> Result<Vec<serde_json::Value>, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    let settings = crate::settings::load_settings(&config_dir.join("settings.json"))?;
    Ok(settings
        .recent_projects
        .into_iter()
        .map(|entry| {
            serde_json::json!({
                "path": entry.path,
                "name": entry.name,
                "last_opened_unix": entry.last_opened_unix,
                "available": entry.path.exists(),
            })
        })
        .collect())
}

/// Removes one path from the startup hub's recent-project list.
#[tauri::command]
pub async fn remove_recent_project(app: tauri::AppHandle, path: String) -> Result<(), String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    let settings_path = config_dir.join("settings.json");
    run_service_call("remove_recent_project", move || {
        crate::settings::update_settings(&settings_path, |settings| {
            settings
                .recent_projects
                .retain(|entry| entry.path.to_string_lossy() != path);
            Ok(())
        })
    })
    .await
}

/// Lists immutable factory starting points and the user's saved templates.
#[tauri::command]
pub async fn list_project_templates(
    app: tauri::AppHandle,
) -> Result<Vec<float_tools::ProjectTemplateEntry>, String> {
    float_tools::list_project_templates(&crate::config_dir_for_app(&app)?).map_err(error_string)
}

/// Creates a template copy at a new destination and submits it to the startup worker.
#[tauri::command]
pub async fn create_startup_from_template(
    app: tauri::AppHandle,
    state: State<'_, Arc<crate::LaunchDocument>>,
    template_id: String,
    path: Option<String>,
) -> Result<(), String> {
    state.ensure_hub_committed()?;
    if !matches!(
        state.state().phase,
        crate::StartupPhase::Hub | crate::StartupPhase::Error
    ) {
        return Err("return to the project home before creating a project".into());
    }
    let mut destination = if let Some(path) = path {
        std::path::PathBuf::from(path)
    } else {
        let selected = app
            .dialog()
            .file()
            .set_title("Create project from template")
            .set_file_name("Untitled.floatproj")
            .add_filter("Float DAW Project", &["floatproj"])
            .blocking_save_file();
        let Some(selected) = selected else {
            return Ok(());
        };
        selected.into_path().map_err(error_string)?
    };
    if destination.extension().is_none_or(|ext| ext != "floatproj") {
        destination.set_extension("floatproj");
    }
    let config = crate::config_dir_for_app(&app)?;
    let version = app.package_info().version.to_string();
    let state = Arc::clone(state.inner());
    tauri::async_runtime::spawn_blocking(move || {
        state.prepare_project(destination.clone(), || {
            create_container_from_template(&config, &template_id, &destination, &version)
        })
    })
    .await
    .map_err(|_| "template creation could not finish".to_owned())?
}

/// Materializes a template as a directory project in scratch space, then packs it into a
/// new single-file project at `destination`.
fn create_container_from_template(
    config: &std::path::Path,
    template_id: &str,
    destination: &std::path::Path,
    version: &str,
) -> Result<(), String> {
    if std::fs::symlink_metadata(destination).is_ok() {
        return Err(
            "choose a new project name; replacing an existing project is not supported".into(),
        );
    }
    let scratch = crate::headless::work_root().join(format!("template-{}", uuid::Uuid::new_v4()));
    let project = scratch.join("project.floatproj");
    let result = std::fs::create_dir_all(&scratch)
        .map_err(error_string)
        .and_then(|()| {
            float_tools::create_project_from_template(config, template_id, &project, version)
                .map_err(error_string)
        })
        .and_then(|_| {
            float_persist::container::pack_new_container(&project, destination)
                .map_err(error_string)
        });
    let _ = std::fs::remove_dir_all(&scratch);
    result
}

/// Creates a separate project copy without changing the currently open project.
#[tauri::command]
pub async fn create_project_from_template(
    app: tauri::AppHandle,
    template_id: String,
    path: std::path::PathBuf,
) -> Result<serde_json::Value, String> {
    float_tools::create_project_from_template(
        &crate::config_dir_for_app(&app)?,
        &template_id,
        &path,
        crate::headless::APP_VERSION,
    )
    .map_err(error_string)?;
    Ok(serde_json::json!({"path": path}))
}

/// Captures and saves the current project before making a self-contained user template.
#[tauri::command]
pub async fn save_project_template(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
    editors: State<'_, crate::native_plugin_editors::NativeEditors>,
    name: String,
    description: String,
) -> Result<float_tools::ProjectTemplateEntry, String> {
    let editors = editors.inner().clone();
    tauri::async_runtime::spawn_blocking(move || editors.flush_pending_gestures())
        .await
        .map_err(|_| "template editor gesture flush worker failed".to_owned())??;
    let runtime = Arc::clone(state.inner());
    run_service_call("save_project_template", move || {
        save_template_snapshot(
            &runtime,
            &crate::config_dir_for_app(&app)?,
            &name,
            &description,
        )
    })
    .await
}

pub(crate) fn save_template_snapshot(
    runtime: &DesktopRuntime,
    config_dir: &std::path::Path,
    name: &str,
    description: &str,
) -> Result<float_tools::ProjectTemplateEntry, String> {
    // Engine save captures external plugin state through its CommandBus before
    // persistence. Loading this committed generation avoids a later edit racing
    // between snapshot acquisition and state-blob capture.
    runtime
        .facade
        .save_complete_project()
        .map_err(error_string)?;
    let loaded = float_persist::load_project(runtime.facade.project_dir())
        .into_loaded()
        .ok_or_else(|| "the saved project could not be read".to_owned())?;
    float_tools::save_project_template(
        config_dir,
        runtime.facade.project_dir(),
        loaded.project(),
        name,
        description,
        crate::headless::APP_VERSION,
    )
    .map_err(error_string)
}

/// Shown when MCP connection management is used before a project is open.
const MCP_NEEDS_PROJECT: &str = "Open a project to manage MCP connections.";

#[tauri::command]
pub async fn approve_http_grant(
    app: tauri::AppHandle,
    label: String,
) -> Result<ApprovedHttpGrant, String> {
    // The MCP server belongs to the open project; before one is open there is
    // nothing to connect to.
    let state = app
        .try_state::<Arc<DesktopRuntime>>()
        .ok_or_else(|| MCP_NEEDS_PROJECT.to_owned())?;
    let (grant, token) = state.http_auth.issue_named_connection_token(label);
    Ok(ApprovedHttpGrant { grant, token })
}

#[tauri::command]
pub async fn list_http_grants(app: tauri::AppHandle) -> Result<Vec<HttpGrant>, String> {
    // No project means no MCP server and therefore no grants yet.
    Ok(app
        .try_state::<Arc<DesktopRuntime>>()
        .map(|state| state.http_auth.grants())
        .unwrap_or_default())
}

#[tauri::command]
pub async fn revoke_http_grant(app: tauri::AppHandle, grant_id: String) -> Result<bool, String> {
    let state = app
        .try_state::<Arc<DesktopRuntime>>()
        .ok_or_else(|| MCP_NEEDS_PROJECT.to_owned())?;
    Ok(state.http_auth.revoke_grant(&grant_id))
}

/// Preserves string errors except when an edit requires explicit confirmation.
#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum EditIpcError {
    /// The UI can offer approval for this exact edit.
    Confirmation {
        /// Human-readable compatibility message.
        message: String,
        /// Machine-readable code and affected plug-ins.
        #[serde(flatten)]
        details: crate::facade::EditConfirmationDetails,
    },
    /// Existing human-readable IPC failure.
    Other(String),
}

impl EditIpcError {
    fn from_facade(error: crate::facade::DesktopError) -> Self {
        let message = error.to_string();
        match error.edit_confirmation() {
            Some(details) => Self::Confirmation { message, details },
            None => Self::Other(message),
        }
    }
}

#[tauri::command]
pub async fn apply_batch(
    state: State<'_, Arc<DesktopRuntime>>,
    batch: Batch,
    source: Option<ActionSource>,
    action_id: Option<String>,
    base_revision: Option<u64>,
) -> Result<CommitView, EditIpcError> {
    let facade = state.facade.clone();
    run_service_call("apply_batch", move || {
        Ok(facade
            .apply_batch_with_metadata(
                batch,
                source.unwrap_or(ActionSource::Ui),
                action_id.map(ActionId::new),
                base_revision,
            )
            .map_err(EditIpcError::from_facade))
    })
    .await
    .map_err(EditIpcError::Other)?
}

/// Duplicates the selected tracks atomically and returns the normal batch commit view.
#[tauri::command]
pub async fn duplicate_tracks(
    state: State<'_, Arc<DesktopRuntime>>,
    track_ids: Vec<TrackId>,
    base_revision: u64,
    include_clips: Option<bool>,
) -> Result<CommitView, String> {
    let facade = state.facade.clone();
    run_service_call("duplicate_tracks", move || {
        facade
            .duplicate_tracks(track_ids, base_revision, include_clips.unwrap_or(false))
            .map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn apply_internal_arrangement_batch(
    state: State<'_, Arc<DesktopRuntime>>,
    batch: Batch,
) -> Result<CommitView, String> {
    let facade = state.facade.clone();
    run_service_call("apply_internal_arrangement_batch", move || {
        facade
            .apply_internal_arrangement_batch(batch)
            .map_err(error_string)
    })
    .await
}

/// Auditions an active automation lane without changing project history.
#[tauri::command]
pub async fn preview_automation_value(
    state: State<'_, Arc<DesktopRuntime>>,
    target: float_core::AutomationTarget,
    value: f64,
    end: bool,
) -> Result<(), String> {
    let facade = state.facade.clone();
    run_service_call("preview_automation_value", move || {
        facade
            .preview_automation_value(target, value, end)
            .map_err(error_string)
    })
    .await
}

/// Updates only the active graph's track target atomics.
#[tauri::command]
pub async fn preview_track_param(
    state: State<'_, Arc<DesktopRuntime>>,
    track: TrackId,
    value: TrackParam,
) -> Result<(), String> {
    let facade = state.facade.clone();
    run_service_call("preview_track_param", move || {
        match facade
            .preview_track_param(track, value)
            .map_err(error_string)?
        {
            true => Ok(()),
            false => Err("track parameter is not previewable in the active graph".to_owned()),
        }
    })
    .await
}

#[tauri::command]
pub async fn query_state(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<DesktopStateView, String> {
    let facade = state.facade.clone();
    run_service_call("query_state", move || {
        facade.query_state().map_err(error_string)
    })
    .await
}

/// Returns live negotiated audio bus layouts for hosted plug-ins.
#[tauri::command]
pub async fn get_plugin_bus_layouts(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<Vec<crate::facade::PluginBusLayoutView>, String> {
    let facade = state.facade.clone();
    tauri::async_runtime::spawn_blocking(move || facade.query_plugin_bus_layouts())
        .await
        .map_err(|_| "plugin bus layout query worker failed".to_owned())?
        .map_err(error_string)
}

#[tauri::command]
pub async fn reinstantiate_plugins(
    state: State<'_, Arc<DesktopRuntime>>,
    instance_id: Option<InstanceId>,
) -> Result<u64, String> {
    let facade = state.facade.clone();
    run_service_call("reinstantiate_plugins", move || {
        facade
            .reinstantiate_plugins(instance_id)
            .map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn subscribe_events() -> SubscriptionView {
    SubscriptionView {
        event_name: EVENT_NAME,
        transport_hz: 15,
    }
}

#[tauri::command]
pub async fn import_media(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<Option<CommitView>, String> {
    // The native picker blocks until the user answers, so it runs on the blocking pool together
    // with the import (never on the Tauri main thread; undo/redo already confirm the same way).
    let facade = state.facade.clone();
    run_service_call("import_media", move || {
        let selected = app
            .dialog()
            .file()
            .add_filter(
                "Audio",
                &[
                    "wav", "wave", "aif", "aiff", "flac", "mp3", "m4a", "mp4", "aac", "alac",
                ],
            )
            .blocking_pick_file();
        let Some(selected) = selected else {
            return Ok(None);
        };
        let path = selected.into_path().map_err(error_string)?;
        facade
            .import_media_path(&path)
            .map(Some)
            .map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn pick_audio_file(app: tauri::AppHandle) -> Result<Option<String>, String> {
    let selected = app
        .dialog()
        .file()
        .add_filter(
            "Audio",
            &[
                "wav", "wave", "aif", "aiff", "flac", "mp3", "m4a", "mp4", "aac", "alac",
            ],
        )
        .blocking_pick_file();
    let Some(selected) = selected else {
        return Ok(None);
    };
    let path = selected.into_path().map_err(error_string)?;
    Ok(path.to_str().map(|s| s.to_owned()))
}

#[tauri::command]
pub async fn pick_import_files(app: tauri::AppHandle) -> Result<Vec<String>, String> {
    let selected = app
        .dialog()
        .file()
        .add_filter(
            "Audio and MIDI",
            &[
                "wav", "wave", "aif", "aiff", "aifc", "flac", "mp3", "m4a", "mp4", "aac", "alac",
                "mid", "midi", "smf", "kar", "rmi",
            ],
        )
        .blocking_pick_files();
    let Some(selected) = selected else {
        return Ok(Vec::new());
    };
    Ok(selected
        .into_iter()
        .filter_map(|file| file.into_path().ok())
        .filter_map(|path| path.to_str().map(str::to_owned))
        .collect())
}

#[tauri::command]
pub async fn inspect_import_files(
    state: State<'_, Arc<DesktopRuntime>>,
    paths: Vec<String>,
    anchor_sample: i64,
) -> Result<Vec<crate::facade::ImportFileInfo>, String> {
    let paths: Vec<_> = paths.into_iter().map(std::path::PathBuf::from).collect();
    let facade = state.facade.clone();
    run_service_call("inspect_import_files", move || {
        facade
            .inspect_import_files(&paths, anchor_sample)
            .map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn apply_import_tempo(
    state: State<'_, Arc<DesktopRuntime>>,
    path: String,
    anchor_sample: i64,
) -> Result<crate::facade::ImportTempoApplied, String> {
    let path = std::path::PathBuf::from(path);
    let facade = state.facade.clone();
    run_service_call("apply_import_tempo", move || {
        facade
            .apply_import_tempo(&path, anchor_sample)
            .map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn import_midi_file(
    state: State<'_, Arc<DesktopRuntime>>,
    path: String,
    track_id: Option<TrackId>,
    start_sample: i64,
) -> Result<CommitView, String> {
    let path = std::path::PathBuf::from(path);
    let facade = state.facade.clone();
    run_service_call("import_midi_file", move || {
        facade
            .import_midi_file(&path, track_id, start_sample)
            .map_err(error_string)
    })
    .await
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn import_media_to_track(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
    path: String,
    track_id: TrackId,
    start_sample: i64,
    job_id: String,
    stretch_factor: Option<f64>,
    base_revision: Option<u64>,
) -> Result<String, String> {
    let path = std::path::PathBuf::from(path);
    let facade = state.facade.clone();
    let sink = state.sink_with(app);
    run_service_call("import_media_to_track", move || {
        facade
            .import_media_at(
                sink,
                &path,
                Some(track_id),
                start_sample,
                job_id,
                stretch_factor,
                base_revision,
            )
            .map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn import_media_new_track(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
    path: String,
    start_sample: i64,
    job_id: String,
    stretch_factor: Option<f64>,
    base_revision: Option<u64>,
) -> Result<String, String> {
    let path = std::path::PathBuf::from(path);
    let facade = state.facade.clone();
    let sink = state.sink_with(app);
    run_service_call("import_media_new_track", move || {
        facade
            .import_media_at(
                sink,
                &path,
                None,
                start_sample,
                job_id,
                stretch_factor,
                base_revision,
            )
            .map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn cancel_import(
    state: State<'_, Arc<DesktopRuntime>>,
    job_id: String,
) -> Result<(), String> {
    state.facade.cancel_import(&job_id);
    Ok(())
}

#[tauri::command]
pub async fn create_midi_clip(
    state: State<'_, Arc<DesktopRuntime>>,
    track_id: TrackId,
    clip_id: ClipId,
    start_sample: i64,
    bars: u32,
) -> Result<CommitView, String> {
    let facade = state.facade.clone();
    run_service_call("create_midi_clip", move || {
        facade
            .create_midi_clip(track_id, clip_id, start_sample, bars)
            .map_err(error_string)
    })
    .await
}

/// Reports how the open project is stored on disk: `single_file` or `directory`.
///
/// `directory` projects (old macOS packages, folder projects) keep opening and saving in
/// place; the UI offers `convert_project_to_single_file` for them (ADR 0108).
#[tauri::command]
pub async fn get_project_storage(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<serde_json::Value, String> {
    Ok(project_storage_json(&state.facade))
}

pub(crate) fn project_storage_json(facade: &crate::facade::DesktopFacade) -> serde_json::Value {
    serde_json::json!({
        "form": if facade.is_directory_project() { "directory" } else { "single_file" },
        "path": facade.document_path(),
    })
}

/// Suggests a name for the single-file copy of a directory project, next to it.
fn suggested_single_file_path(project_dir: &std::path::Path) -> std::path::PathBuf {
    let stem = project_dir.file_stem().map_or_else(
        || "Project".to_owned(),
        |s| s.to_string_lossy().into_owned(),
    );
    project_dir.with_file_name(format!("{stem} (single file).floatproj"))
}

/// Writes the open directory-form project as a separate single-file `.floatproj`.
///
/// The directory project is saved first, stays open and is never modified or moved. The
/// native save dialog is used only when no path is supplied; a cancelled dialog returns
/// `{"cancelled": true}`.
#[tauri::command]
pub async fn convert_project_to_single_file(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
    editors: State<'_, crate::native_plugin_editors::NativeEditors>,
    path: Option<String>,
) -> Result<serde_json::Value, String> {
    let facade = state.facade.clone();
    if !facade.is_directory_project() {
        return Err(crate::facade::DesktopError::AlreadySingleFile.to_string());
    }
    let mut destination = if let Some(path) = path {
        std::path::PathBuf::from(path)
    } else {
        let suggested = suggested_single_file_path(facade.project_dir());
        let mut dialog = app
            .dialog()
            .file()
            .set_title("Save a copy as a single file")
            .add_filter("Float DAW Project", &["floatproj"]);
        if let Some(parent) = suggested.parent() {
            dialog = dialog.set_directory(parent);
        }
        if let Some(name) = suggested.file_name() {
            dialog = dialog.set_file_name(name.to_string_lossy());
        }
        let Some(selected) = dialog.blocking_save_file() else {
            return Ok(serde_json::json!({"cancelled": true}));
        };
        selected.into_path().map_err(error_string)?
    };
    if destination.extension().is_none_or(|ext| ext != "floatproj") {
        destination.set_extension("floatproj");
    }
    let editors = editors.inner().clone();
    tauri::async_runtime::spawn_blocking(move || editors.flush_pending_gestures())
        .await
        .map_err(|_| "save editor gesture flush worker failed".to_owned())??;
    let saved = destination.clone();
    run_service_call("convert_project_to_single_file", move || {
        facade
            .convert_to_single_file(&destination)
            .map_err(error_string)
    })
    .await?;
    Ok(serde_json::json!({"cancelled": false, "path": saved}))
}

// Application lifecycle operations belong to the main desktop webview, not auxiliary
// windows. The Automation dispatcher separately denies invoking the update flow.
fn app_update_handle(
    window: &tauri::WebviewWindow,
) -> Result<tauri::AppHandle, crate::app_update::UpdateError> {
    if window.label() != "main" {
        return Err(crate::app_update::UpdateError::DesktopOnly);
    }
    Ok(window.app_handle().clone())
}

#[tauri::command]
pub(crate) async fn app_update_status(
    window: tauri::WebviewWindow,
) -> Result<crate::app_update::UpdateStatus, crate::app_update::UpdateError> {
    crate::app_update::status(app_update_handle(&window)?).await
}

#[tauri::command]
pub(crate) async fn check_app_update(
    window: tauri::WebviewWindow,
) -> Result<crate::app_update::UpdateStatus, crate::app_update::UpdateError> {
    crate::app_update::check(app_update_handle(&window)?).await
}

#[tauri::command]
pub(crate) async fn download_app_update(
    window: tauri::WebviewWindow,
) -> Result<crate::app_update::UpdateStatus, crate::app_update::UpdateError> {
    crate::app_update::download(app_update_handle(&window)?).await
}

#[tauri::command]
pub(crate) async fn apply_app_update(
    window: tauri::WebviewWindow,
    version: String,
) -> Result<(), crate::app_update::UpdateError> {
    crate::app_update::apply(app_update_handle(&window)?, version).await
}

#[tauri::command]
pub async fn save_project(
    state: State<'_, Arc<DesktopRuntime>>,
    editors: State<'_, crate::native_plugin_editors::NativeEditors>,
) -> Result<u64, String> {
    let editors = editors.inner().clone();
    let flush_facade = state.facade.clone();
    // 再生中にエディタの未確定入力が残っていても、確定済みのプロジェクトの保存は止めない。
    // 外部プラグイン状態の取得だけをエンジンが延期し、結果に `plugin_state_capture_deferred` が立つ。
    tauri::async_runtime::spawn_blocking(move || {
        editors.flush_pending_gestures_for_save(|| flush_facade.transport_active())
    })
    .await
    .map_err(|_| "save editor gesture flush worker failed".to_owned())??;
    let facade = state.facade.clone();
    run_service_call("save_project", move || {
        facade.save_project().map_err(error_string)
    })
    .await
}

/// v3 §10.2 Phase 1: applies one non-relink missing-file resolver decision.
#[tauri::command]
pub async fn resolve_missing_media(
    state: State<'_, Arc<DesktopRuntime>>,
    media_id: MediaId,
    action: MediaResolutionAction,
) -> Result<CommitView, String> {
    let facade = state.facade.clone();
    run_service_call("resolve_missing_media", move || {
        facade
            .resolve_missing_media(media_id, action)
            .map_err(error_string)
    })
    .await
}

/// v3 §10.2 Phase 1: native file dialog → hash-verified relink of one original.
#[tauri::command]
pub async fn relink_missing_media(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
    media_id: MediaId,
) -> Result<Option<CommitView>, String> {
    let facade = state.facade.clone();
    run_service_call("relink_missing_media", move || {
        let selected = app
            .dialog()
            .file()
            .add_filter(
                "Audio",
                &[
                    "wav", "wave", "aif", "aiff", "flac", "mp3", "m4a", "mp4", "aac", "alac",
                ],
            )
            .blocking_pick_file();
        let Some(selected) = selected else {
            return Ok(None);
        };
        let path = selected.into_path().map_err(error_string)?;
        facade
            .resolve_missing_media(media_id, MediaResolutionAction::Relink { path })
            .map(Some)
            .map_err(error_string)
    })
    .await
}

/// Returns waveform peak data as a binary `ArrayBuffer` (`bins × 8` bytes: min_f32_LE + max_f32_LE).
#[tauri::command]
pub async fn query_peaks(
    state: State<'_, Arc<DesktopRuntime>>,
    media_id: MediaId,
    channel: u16,
    start_frame: u64,
    end_frame: u64,
    bins: u32,
) -> Result<tauri::ipc::Response, String> {
    let facade = state.facade.clone();
    let bytes = run_service_call("query_peaks", move || {
        facade
            .query_peaks(media_id, channel, start_frame, end_frame, bins)
            .map_err(error_string)
    })
    .await?;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
pub async fn query_peaks_with_coverage(
    state: State<'_, Arc<DesktopRuntime>>,
    media_id: MediaId,
    channel: u16,
    start_frame: u64,
    end_frame: u64,
    bins: u32,
) -> Result<crate::facade::PeakQueryView, String> {
    let facade = state.facade.clone();
    run_service_call("query_peaks_with_coverage", move || {
        facade
            .query_peaks_with_coverage(media_id, channel, start_frame, end_frame, bins)
            .map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn query_track_meters(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<Vec<crate::facade::TrackMeterView>, String> {
    let facade = state.facade.clone();
    run_service_call("query_track_meters", move || {
        facade.query_track_meters().map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn query_master_meter(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<crate::facade::MasterMeterView, String> {
    let facade = state.facade.clone();
    run_service_call("query_master_meter", move || {
        facade.query_master_meter().map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn query_gain_reduction_meters(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<Vec<crate::facade::GainReductionView>, String> {
    let facade = state.facade.clone();
    run_service_call("query_gain_reduction_meters", move || {
        facade.query_gain_reduction_meters().map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn query_master_spectrum(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<crate::facade::MasterSpectrumView, String> {
    let facade = state.facade.clone();
    run_service_call("query_master_spectrum", move || {
        facade.query_master_spectrum().map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn transport_control(
    state: State<'_, Arc<DesktopRuntime>>,
    action: TransportAction,
) -> Result<TransportStateView, String> {
    let started = std::time::Instant::now();
    let facade = state.facade.clone();
    let result = run_service_call("transport_control", move || {
        facade.transport_control(action).map_err(error_string)
    })
    .await;
    if std::env::var_os("FLOAT_TRANSPORT_LATENCY_LOG").is_some() {
        eprintln!(
            "transport_latency command_to_engine_us={}",
            started.elapsed().as_micros()
        );
    }
    result
}

#[tauri::command]
pub async fn list_drafts(state: State<'_, Arc<DesktopRuntime>>) -> Result<Vec<DraftView>, String> {
    let facade = state.facade.clone();
    run_service_call("list_drafts", move || {
        facade.list_drafts().map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn list_action_registry(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<Vec<float_core::ActionDefinition>, String> {
    Ok(state.facade.action_registry())
}

#[tauri::command]
pub async fn edit_draft_plan(
    state: State<'_, Arc<DesktopRuntime>>,
    draft_id: Uuid,
    enabled_command_indices: Vec<usize>,
    strength: f32,
) -> Result<ProposalResult, String> {
    let facade = state.facade.clone();
    run_service_call("edit_draft_plan", move || {
        facade
            .edit_draft_plan(draft_id, enabled_command_indices, strength)
            .map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn propose_ai_batch(
    state: State<'_, Arc<DesktopRuntime>>,
    batch: Batch,
) -> Result<ProposalResult, String> {
    let facade = state.facade.clone();
    run_service_call("propose_ai_batch", move || {
        facade
            .propose_ai_batch(batch)
            .map_err(|error| proposal_error_string(&error))
    })
    .await
}

#[tauri::command]
pub async fn retry_draft(
    state: State<'_, Arc<DesktopRuntime>>,
    draft_id: Uuid,
) -> Result<ProposalResult, String> {
    let facade = state.facade.clone();
    run_service_call("retry_draft", move || {
        facade.retry_draft(draft_id).map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn cancel_draft(
    state: State<'_, Arc<DesktopRuntime>>,
    draft_id: Uuid,
) -> Result<RejectDraftResult, String> {
    let facade = state.facade.clone();
    run_service_call("cancel_draft", move || {
        facade.cancel_draft(draft_id).map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn semantic_summary(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<DesktopSemanticSummary, String> {
    let facade = state.facade.clone();
    run_service_call("semantic_summary", move || {
        facade.semantic_summary().map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn render_preview(
    state: State<'_, Arc<DesktopRuntime>>,
    range: SampleRange,
) -> Result<PreviewResult, String> {
    let facade = state.facade.clone();
    run_service_call("render_preview", move || {
        facade.render_preview(range).map_err(error_string)
    })
    .await
}

/// Read-only offline mix analysis (loudness, spectrum, clipping, stereo image).
#[tauri::command]
pub async fn analyze_project(
    state: State<'_, Arc<DesktopRuntime>>,
    range: Option<SampleRange>,
) -> Result<float_tools::ProjectAnalysisResult, String> {
    let facade = state.facade.clone();
    run_service_call("analyze_project", move || {
        facade.analyze_project(range).map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn compare_preview(
    state: State<'_, Arc<DesktopRuntime>>,
    draft_id: Uuid,
    range: Option<SampleRange>,
) -> Result<ComparePreviewResult, String> {
    let facade = state.facade.clone();
    run_service_call("compare_preview", move || {
        facade
            .compare_preview(draft_id, range)
            .map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn get_preview_audio(
    state: State<'_, Arc<DesktopRuntime>>,
    draft_id: Uuid,
    target: String,
    range: Option<SampleRange>,
) -> Result<tauri::ipc::Response, String> {
    let target = match target.as_str() {
        "base" => float_tools::PreviewAudioTarget::Base,
        "proposed" => float_tools::PreviewAudioTarget::Proposed,
        other => return Err(format!("Invalid preview audio target: {other}")),
    };
    let facade = state.facade.clone();
    let bytes = run_service_call("get_preview_audio", move || {
        facade
            .get_preview_audio(draft_id, target, range)
            .map_err(error_string)
    })
    .await?;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
pub async fn clean_drafts(state: State<'_, Arc<DesktopRuntime>>) -> Result<usize, String> {
    let facade = state.facade.clone();
    run_service_call("clean_drafts", move || {
        facade.clean_drafts().map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn refine_draft(
    state: State<'_, Arc<DesktopRuntime>>,
    parent_draft_id: Uuid,
    routing: float_core::RefineRouting,
    batch_delta: Batch,
    rationale_ref: Option<String>,
) -> Result<ProposalResult, String> {
    let facade = state.facade.clone();
    run_service_call("refine_draft", move || {
        facade
            .refine_draft(parent_draft_id, routing, batch_delta, rationale_ref)
            .map_err(error_string)
    })
    .await
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn refine_ai_draft(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
    provider_boundary: State<'_, std::sync::Arc<dyn crate::ai_provider::AiProvider>>,
    secrets: State<'_, crate::secrets::AiSecretManager>,
    registry: State<'_, crate::ai_provider::AiRequestRegistry>,
    parent_draft_id: Uuid,
    routing: float_core::RefineRouting,
    feedback: String,
    request_id: String,
    provider: crate::ai_provider::AiProviderKind,
    endpoint: Option<String>,
    model: String,
) -> Result<RefineAiResult, String> {
    let feedback = feedback.trim();
    if feedback.is_empty() {
        return Err("Refine feedback must not be empty".to_owned());
    }
    if model.trim().is_empty() {
        return Err("Model ID must be provided".to_owned());
    }
    let config_dir = crate::config_dir_for_app(&app)?;
    let log = crate::conversation_log::ConversationLog::refine(
        &config_dir,
        crate::conversation_log::Origin::App,
        &request_id,
        &provider,
        endpoint.as_deref(),
        &model,
        parent_draft_id,
        &routing,
        feedback,
    );
    let result = refine_ai_draft_request(
        app,
        state,
        provider_boundary,
        secrets,
        registry,
        parent_draft_id,
        routing,
        feedback.to_owned(),
        request_id,
        provider,
        endpoint,
        model,
    )
    .await;
    log.finish_refine(&result);
    result
}

#[allow(clippy::too_many_arguments)]
async fn refine_ai_draft_request(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
    provider_boundary: State<'_, std::sync::Arc<dyn crate::ai_provider::AiProvider>>,
    secrets: State<'_, crate::secrets::AiSecretManager>,
    registry: State<'_, crate::ai_provider::AiRequestRegistry>,
    parent_draft_id: Uuid,
    routing: float_core::RefineRouting,
    feedback: String,
    request_id: String,
    provider: crate::ai_provider::AiProviderKind,
    endpoint: Option<String>,
    model: String,
) -> Result<RefineAiResult, String> {
    let secret = secrets
        .read_secret(&provider)?
        .map(crate::secrets::RedactedSecret);
    let timeout = crate::ai_provider::NO_AI_TIME_LIMIT;
    let (generation, cancellation_token) = registry.register(request_id.clone());
    let _guard = UnregisterGuard {
        registry: &registry,
        request_id: &request_id,
        generation,
    };
    // The proposal card shows the refine stages, like the Partner panel does.
    let progress_app = app.clone();
    let progress_request_id = request_id.clone();
    let progress_cancellation_token = cancellation_token.clone();
    let progress_registry = (*registry).clone();
    let on_progress: AiProgressCallback = Arc::new(move |update| {
        if progress_cancellation_token.is_cancelled() {
            return;
        }
        let mut payload = serde_json::to_value(update).unwrap_or_default();
        if let Some(object) = payload.as_object_mut() {
            object.insert("request_id".into(), serde_json::json!(progress_request_id));
        }
        progress_registry.with_current_request(&progress_request_id, generation, || {
            let _ = progress_app.emit("float://ai-progress", payload);
        });
    });

    refine_ai_draft_core(
        &state.facade,
        &**provider_boundary,
        secret,
        cancellation_token,
        parent_draft_id,
        routing,
        feedback,
        provider,
        endpoint.unwrap_or_default(),
        model,
        timeout,
        Some(on_progress),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn refine_ai_draft_core(
    facade: &crate::facade::DesktopFacade,
    provider_boundary: &dyn crate::ai_provider::AiProvider,
    secret: Option<crate::secrets::RedactedSecret>,
    cancellation_token: tokio_util::sync::CancellationToken,
    parent_draft_id: Uuid,
    routing: float_core::RefineRouting,
    feedback: String,
    provider: crate::ai_provider::AiProviderKind,
    endpoint: String,
    model: String,
    timeout: Duration,
    on_progress: Option<AiProgressCallback>,
) -> Result<RefineAiResult, String> {
    notify_ai_progress(&on_progress, "context_preparation");
    let facade = facade.clone();
    let parent_batch = {
        let facade = facade.clone();
        run_service_call("refine_ai_draft parent", move || {
            facade
                .draft_source_batch(parent_draft_id)
                .map_err(error_string)
        })
        .await?
    };
    let (schema, instruction, model_route) = if routing == float_core::RefineRouting::Adjust {
        (
            serde_json::to_value(schemars::schema_for!(AiRefineStrengthPlan))
                .map_err(|error| format!("Failed to build refine schema: {error}"))?,
            "Return a refine strength between 0 and 1. A request such as 'more subtle' or 'less' must reduce strength; 'stronger' may increase it. Return only the typed tool arguments. The app preserves every parent command, ID, and kind and validates the result.".to_owned(),
            "llm_strength_then_optional_onnx",
        )
    } else {
        let parent_json = serde_json::to_string(&parent_batch)
            .map_err(|error| format!("Failed to serialize parent draft: {error}"))?;
        let constraint = match routing {
            float_core::RefineRouting::Extend => {
                "Preserve every parent command in order and append only the minimum commands required by the feedback."
            }
            float_core::RefineRouting::Replace => {
                "Return a coherent replacement batch. Reuse existing entity IDs only where the parent already targets them."
            }
            float_core::RefineRouting::Adjust => unreachable!(),
        };
        (
            serde_json::to_value(schemars::schema_for!(Batch))
                .map_err(|error| format!("Failed to build refine schema: {error}"))?,
            format!(
                "Refine the trusted parent Draft from the user's feedback. {constraint} Do not invent media IDs. Return only the typed tool arguments.\nParent Batch:\n{parent_json}"
            ),
            "llm_structural_refine",
        )
    };

    let mut messages = vec![crate::ai_provider::AiChatRole {
        role: "user".to_owned(),
        content: feedback.to_owned(),
    }];
    let mut last_error = String::new();
    let mut retained_text = String::new();
    for attempt in 0..=1 {
        notify_ai_progress(&on_progress, "generation");
        let response = tokio::select! {
            result = provider_boundary.chat(
                &provider,
                &endpoint,
                &model,
                secret.as_ref(),
                &messages,
                Some(&instruction),
                Some(schema.clone()),
                None,
                timeout,
                false,
            ) => result,
            _ = cancellation_token.cancelled() => {
                return Err("AI request was cancelled by user".to_owned());
            }
        }?;
        if !response.text.trim().is_empty() {
            if !retained_text.is_empty() {
                retained_text.push_str("\n\n");
            }
            retained_text.push_str(response.text.trim());
        }
        notify_ai_progress(&on_progress, "validation");
        let candidate = response
            .proposed_batch
            .ok_or_else(|| "AI refine response did not contain typed tool arguments".to_owned());
        let proposal = match candidate {
            Ok(value) if routing == float_core::RefineRouting::Adjust => {
                match serde_json::from_value::<AiRefineStrengthPlan>(value)
                    .map_err(|error| format!("Invalid refine strength plan: {error}"))
                {
                    Ok(plan) => {
                        let facade = facade.clone();
                        let rationale = feedback.clone();
                        run_service_call("refine_ai_draft strength", move || {
                            facade
                                .refine_draft_strength(
                                    parent_draft_id,
                                    plan.strength,
                                    Some(rationale),
                                )
                                .map_err(error_string)
                        })
                        .await
                    }
                    Err(error) => Err(error),
                }
            }
            Ok(value) => match serde_json::from_value::<Batch>(value)
                .map_err(|error| format!("Invalid refined batch: {error}"))
            {
                Ok(batch) => {
                    let facade = facade.clone();
                    let rationale = feedback.clone();
                    run_service_call("refine_ai_draft batch", move || {
                        facade
                            .refine_draft_with_model(
                                parent_draft_id,
                                routing,
                                batch,
                                Some(rationale),
                            )
                            .map_err(error_string)
                    })
                    .await
                }
                Err(error) => Err(error),
            },
            Err(error) => Err(error),
        };
        match proposal {
            Ok(proposal) => {
                return Ok(RefineAiResult {
                    draft_id: proposal.draft_id,
                    base_revision: proposal.base_revision,
                    diff: proposal.diff,
                    text: retained_text,
                    model_route,
                });
            }
            Err(error) if attempt == 0 => {
                last_error = error;
                messages.push(crate::ai_provider::AiChatRole {
                    role: "user".to_owned(),
                    content: format!(
                        "The first refine result failed validation: {}. Repair only that failure and return typed tool arguments again.",
                        last_error
                    ),
                });
            }
            Err(error) => return Err(format!("AI refine failed after one repair: {error}")),
        }
    }
    Err(format!("AI refine failed: {last_error}"))
}

#[tauri::command]
pub async fn get_parameter_metadata(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<Vec<ParameterMetadata>, String> {
    let facade = state.facade.clone();
    run_service_call("get_parameter_metadata", move || {
        facade.parameter_metadata().map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn adopt_draft(
    state: State<'_, Arc<DesktopRuntime>>,
    draft_id: Uuid,
    acknowledged_warning: bool,
) -> Result<Option<CommitView>, String> {
    // The trusted UI's Adopt action accepts the edit. It approves losing plug-in state
    // only when the clicked card displayed that warning; a card rendered before the
    // warning appeared sends false and is refused again instead of losing state.
    let facade = state.facade.clone();
    run_service_call("adopt_draft", move || {
        facade
            .adopt_draft(draft_id, acknowledged_warning)
            .map(Some)
            .map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn reject_draft(
    state: State<'_, Arc<DesktopRuntime>>,
    draft_id: Uuid,
) -> Result<RejectDraftResult, String> {
    let facade = state.facade.clone();
    run_service_call("reject_draft", move || {
        facade.reject_draft(draft_id).map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn undo(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
    editors: State<'_, crate::native_plugin_editors::NativeEditors>,
    base_revision: Option<u64>,
    confirmation_copy: Option<HistoryConfirmationCopy>,
) -> Result<Option<HistoryMoveView>, String> {
    let editors = editors.inner().clone();
    let editors_for_retry = editors.clone();
    tauri::async_runtime::spawn_blocking(move || editors.flush_pending_gestures())
        .await
        .map_err(|_| "undo editor gesture flush worker failed".to_owned())??;
    let facade = state.facade.clone();
    run_service_call("undo", move || {
        // A caller that reviewed the history passes the revision it saw, so a
        // concurrent edit is rejected instead of being undone in its place.
        let expected_revision = match base_revision {
            Some(revision) => revision,
            None => facade.revision().map_err(error_string)?,
        };
        match facade.undo_at_revision(expected_revision, false) {
            Ok(result) => Ok(Some(result)),
            Err(error) if requires_confirmation(&error) => {
                if !confirm_history_move(
                    &app,
                    &error,
                    expected_revision,
                    confirmation_copy.as_ref(),
                    "Proceed with undo?",
                ) {
                    return Ok(None);
                }
                editors_for_retry.flush_pending_gestures()?;
                facade
                    .undo_at_revision(expected_revision, true)
                    .map(Some)
                    .map_err(error_string)
            }
            Err(error) => Err(error_string(error)),
        }
    })
    .await
}

#[tauri::command]
pub async fn redo(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
    editors: State<'_, crate::native_plugin_editors::NativeEditors>,
    base_revision: Option<u64>,
    confirmation_copy: Option<HistoryConfirmationCopy>,
) -> Result<Option<HistoryMoveView>, String> {
    let editors = editors.inner().clone();
    let editors_for_retry = editors.clone();
    tauri::async_runtime::spawn_blocking(move || editors.flush_pending_gestures())
        .await
        .map_err(|_| "redo editor gesture flush worker failed".to_owned())??;
    let facade = state.facade.clone();
    run_service_call("redo", move || {
        let expected_revision = match base_revision {
            Some(revision) => revision,
            None => facade.revision().map_err(error_string)?,
        };
        match facade.redo_at_revision(expected_revision, false) {
            Ok(result) => Ok(Some(result)),
            Err(error) if requires_confirmation(&error) => {
                if !confirm_history_move(
                    &app,
                    &error,
                    expected_revision,
                    confirmation_copy.as_ref(),
                    "Proceed with redo?",
                ) {
                    return Ok(None);
                }
                editors_for_retry.flush_pending_gestures()?;
                facade
                    .redo_at_revision(expected_revision, true)
                    .map(Some)
                    .map_err(error_string)
            }
            Err(error) => Err(error_string(error)),
        }
    })
    .await
}

#[tauri::command]
pub async fn confirm_destructive(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
    batch: Batch,
    source: Option<ActionSource>,
    action_id: Option<String>,
    base_revision: Option<u64>,
    confirmation_reason: Option<String>,
) -> Result<Option<CommitView>, String> {
    let facade = state.facade.clone();
    run_service_call("confirm_destructive", move || {
        let Some(revision) =
            confirm_batch(&batch, base_revision, confirmation_reason, |message| {
                native_confirmation(&app, "Apply destructive edit?", message)
            })?
        else {
            return Ok(None);
        };
        facade
            .apply_confirmed_destructive_with_metadata(
                batch,
                true,
                source.unwrap_or(ActionSource::Ui),
                action_id.map(ActionId::new),
                revision,
            )
            .map(Some)
            .map_err(error_string)
    })
    .await
}

fn confirm_batch(
    batch: &Batch,
    base_revision: Option<u64>,
    confirmation_reason: Option<String>,
    confirm: impl FnOnce(&str) -> bool,
) -> Result<Option<u64>, String> {
    let revision = base_revision
        .ok_or_else(|| "destructive confirmation requires a target revision".to_owned())?;
    let details = destructive_batch_details(batch).map_err(error_string)?;
    let reason = confirmation_reason
        .map(|reason| format!("{reason}\n\n"))
        .unwrap_or_default();
    Ok(confirm(&format!("{reason}Target revision: {revision}\n\n{details}")).then_some(revision))
}

/// Batches up to this many commands are shown in full, exactly as before the summary existed.
const CONFIRMATION_FULL_COMMANDS: usize = 20;
/// Upper bound for the batch description inside the native approval dialog.
///
/// A 4096-command batch serializes to hundreds of KiB; an alert that tall can push its buttons
/// off screen. The approval itself still covers the complete batch and revision (ADR-0132).
const CONFIRMATION_DETAILS_MAX_BYTES: usize = 16 * 1024;

/// Describes a destructive batch for the approval dialog without changing what is approved.
///
/// Small batches keep the complete pretty JSON. Larger ones list the command count, a per-kind
/// breakdown, the first [`CONFIRMATION_FULL_COMMANDS`] commands (one JSON line each), and how many
/// more follow. Either form is capped at [`CONFIRMATION_DETAILS_MAX_BYTES`] on a UTF-8 boundary.
fn destructive_batch_details(batch: &Batch) -> Result<String, serde_json::Error> {
    let details = if batch.commands.len() <= CONFIRMATION_FULL_COMMANDS {
        serde_json::to_string_pretty(batch)?
    } else {
        let mut kinds: Vec<(float_core::CommandKind, usize)> = Vec::new();
        for command in &batch.commands {
            let kind = float_core::CommandImpl::kind(command);
            match kinds.iter_mut().find(|(seen, _)| *seen == kind) {
                Some((_, count)) => *count += 1,
                None => kinds.push((kind, 1)),
            }
        }
        let mut details = format!(
            "Batch label: {}\nCommands: {}\n",
            serde_json::to_string(&batch.label)?,
            batch.commands.len()
        );
        for (kind, count) in kinds {
            let name = serde_json::to_value(kind)?;
            let name = name.as_str().unwrap_or_default();
            details.push_str(&format!("  {name} \u{d7}{count}\n"));
        }
        details.push_str(&format!("\nFirst {CONFIRMATION_FULL_COMMANDS} commands:\n"));
        for command in batch.commands.iter().take(CONFIRMATION_FULL_COMMANDS) {
            details.push_str(&serde_json::to_string(command)?);
            details.push('\n');
        }
        details.push_str(&format!(
            "\u{2026}and {} more commands",
            batch.commands.len() - CONFIRMATION_FULL_COMMANDS
        ));
        details
    };
    Ok(cap_utf8(details, CONFIRMATION_DETAILS_MAX_BYTES))
}

/// Shortens `text` to at most `max_bytes` bytes, cutting on a UTF-8 character boundary and
/// ending with a marker that states the full size.
fn cap_utf8(mut text: String, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text;
    }
    let marker = format!("\n\u{2026} (truncated; {} bytes in full)", text.len());
    let mut end = max_bytes.saturating_sub(marker.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str(&marker);
    text
}

#[cfg(test)]
mod destructive_confirmation_tests {
    use super::*;

    #[test]
    fn approval_covers_revision_and_complete_batch_and_can_be_cancelled() {
        let batch = Batch::new(
            "Join",
            vec![float_core::Command::DeleteClip(float_core::DeleteClip {
                clip: float_core::ClipId::from_uuid(uuid::Uuid::nil()),
            })],
        );
        assert!(
            confirm_batch(&batch, None, None, |_| panic!("missing revision must fail")).is_err()
        );
        assert_eq!(
            confirm_batch(
                &batch,
                Some(7),
                Some("Lowpass state was unavailable".to_owned()),
                |message| {
                    assert!(message.contains("Lowpass"));
                    assert!(message.contains("Target revision: 7"));
                    assert!(message.contains("Join"));
                    assert!(message.contains("delete_clip"));
                    false
                }
            )
            .unwrap(),
            None
        );
        assert_eq!(
            confirm_batch(&batch, Some(7), None, |_| true).unwrap(),
            Some(7)
        );
    }

    fn delete_clip(index: usize) -> float_core::Command {
        float_core::Command::DeleteClip(float_core::DeleteClip {
            clip: float_core::ClipId::from_uuid(uuid::Uuid::from_u128(index as u128 + 1)),
        })
    }

    fn set_clip_muted(index: usize) -> float_core::Command {
        float_core::Command::SetClipMuted(float_core::SetClipMuted {
            clip_id: float_core::ClipId::from_uuid(uuid::Uuid::from_u128(index as u128 + 1)),
            muted: true,
        })
    }

    #[test]
    fn small_batches_keep_the_complete_pretty_json() {
        for count in [1, CONFIRMATION_FULL_COMMANDS] {
            let batch = Batch::new("Join", (0..count).map(delete_clip).collect());
            assert_eq!(
                destructive_batch_details(&batch).unwrap(),
                serde_json::to_string_pretty(&batch).unwrap(),
                "{count} commands must be shown as before"
            );
        }
    }

    #[test]
    fn large_batches_show_counts_kinds_and_the_first_commands_only() {
        let commands = (0..4096)
            .map(|index| {
                if index < 120 {
                    delete_clip(index)
                } else {
                    set_clip_muted(index)
                }
            })
            .collect::<Vec<_>>();
        let batch = Batch::new("Clean up", commands);
        let full = serde_json::to_string_pretty(&batch).unwrap();
        assert!(full.len() > CONFIRMATION_DETAILS_MAX_BYTES);

        let details = destructive_batch_details(&batch).unwrap();
        assert!(
            details.len() <= CONFIRMATION_DETAILS_MAX_BYTES,
            "{}",
            details.len()
        );
        assert!(details.starts_with("Batch label: \"Clean up\"\nCommands: 4096\n"));
        assert!(details.contains("  delete_clip \u{d7}120\n"));
        assert!(details.contains("  set_clip_muted \u{d7}3976\n"));
        assert!(details.contains("First 20 commands:\n"));
        assert!(details.ends_with("\u{2026}and 4076 more commands"));
        let first = serde_json::to_string(&batch.commands[0]).unwrap();
        let last_shown = serde_json::to_string(&batch.commands[19]).unwrap();
        let first_hidden = serde_json::to_string(&batch.commands[20]).unwrap();
        assert!(details.contains(&first));
        assert!(details.contains(&last_shown));
        assert!(!details.contains(&first_hidden));

        // One above the full-display threshold switches to the summary.
        let batch = Batch::new(
            "Join",
            (0..=CONFIRMATION_FULL_COMMANDS).map(delete_clip).collect(),
        );
        let details = destructive_batch_details(&batch).unwrap();
        assert!(details.contains("Commands: 21\n  delete_clip \u{d7}21\n"));
        assert!(details.ends_with("\u{2026}and 1 more commands"));
    }

    #[test]
    fn details_are_capped_on_a_utf8_boundary() {
        // A multibyte label longer than the cap: the cut must land between characters.
        let label = "削除".repeat(CONFIRMATION_DETAILS_MAX_BYTES);
        let batch = Batch::new(label.clone(), vec![delete_clip(0)]);
        let details = destructive_batch_details(&batch).unwrap();
        assert!(details.len() <= CONFIRMATION_DETAILS_MAX_BYTES);
        let full_len = serde_json::to_string_pretty(&batch).unwrap().len();
        assert!(details.ends_with(&format!("\n\u{2026} (truncated; {full_len} bytes in full)")));
        assert!(details.contains("削除削除"));

        for max in 40..=48 {
            let capped = cap_utf8("あいうえお".repeat(20), max);
            assert!(capped.len() <= max, "{max}: {}", capped.len());
            assert!(capped.starts_with('あ'));
        }
        assert_eq!(cap_utf8("short".to_owned(), 5), "short");
    }

    #[test]
    fn a_large_batch_approval_still_binds_revision_and_returns_it() {
        let batch = Batch::new("Clean up", (0..4096).map(delete_clip).collect());
        let mut shown = String::new();
        assert_eq!(
            confirm_batch(&batch, Some(9), Some("理由".to_owned()), |message| {
                shown = message.to_owned();
                true
            })
            .unwrap(),
            Some(9)
        );
        assert!(shown.starts_with("理由\n\nTarget revision: 9\n\nBatch label: \"Clean up\""));
        assert!(shown.len() < CONFIRMATION_DETAILS_MAX_BYTES + 64);
    }
}

fn native_confirmation(app: &tauri::AppHandle, title: &str, message: &str) -> bool {
    app.dialog()
        .message(message)
        .title(title)
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::YesNo)
        .blocking_show()
}

fn requires_confirmation(error: &crate::facade::DesktopError) -> bool {
    error.edit_confirmation().is_some()
}

/// Localized display templates from the UI catalog; never part of approval scope.
#[derive(serde::Deserialize)]
pub struct HistoryConfirmationCopy {
    title: String,
    unavailable: String,
    generic: String,
    revision: String,
}

fn confirm_history_move(
    app: &tauri::AppHandle,
    error: &crate::facade::DesktopError,
    revision: u64,
    copy: Option<&HistoryConfirmationCopy>,
    fallback_title: &str,
) -> bool {
    let title = copy.map_or(fallback_title, |copy| copy.title.as_str());
    native_confirmation(
        app,
        title,
        &history_confirmation_message(error, revision, copy),
    )
}

fn history_confirmation_message(
    error: &crate::facade::DesktopError,
    revision: u64,
    copy: Option<&HistoryConfirmationCopy>,
) -> String {
    let reason = match error.edit_confirmation() {
        Some(reason) if !reason.unavailable_plugins.is_empty() => copy
            .map_or(
                "The current state of these plug-ins could not be captured: {plugins}. Reversing this move may not restore their current sound.",
                |copy| copy.unavailable.as_str(),
            )
            .replace("{plugins}", &reason.unavailable_plugins.join(", ")),
        _ => copy
            .map_or("This history move cannot be fully reversed.", |copy| copy.generic.as_str())
            .to_owned(),
    };
    let target = copy
        .map_or("Target revision: {revision}", |copy| copy.revision.as_str())
        .replace("{revision}", &revision.to_string());
    format!("{reason}\n{target}")
}

fn error_string(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Renders a proposal failure including the Tool API's structured detail.
///
/// `ToolError`'s `Display` writes only the controlled summary, so a rejected AI
/// batch reaches the UI as a bare "The command batch failed validation." The
/// `reason` and `hint` fields are the only parts that say which command was
/// wrong, so the proposal boundary expands them.
pub(crate) fn proposal_error_string(error: &crate::facade::DesktopError) -> String {
    let crate::facade::DesktopError::Tool(tool_error) = error else {
        return error.to_string();
    };

    let mut rendered = tool_error.message().to_string();
    if let Some(reason) = tool_error.details().get("reason").and_then(|v| v.as_str()) {
        rendered.push_str(" (");
        rendered.push_str(reason);
        rendered.push(')');
    }
    for (key, value) in tool_error.details() {
        if key != "reason" {
            rendered.push_str(&format!(" [{key}={value}]"));
        }
    }
    if let Some(hint) = tool_error.hint() {
        rendered.push(' ');
        rendered.push_str(hint);
    }
    rendered
}

#[tauri::command]
pub async fn set_metronome(
    state: State<'_, Arc<DesktopRuntime>>,
    enabled: bool,
    volume: f32,
) -> Result<(), String> {
    state
        .facade
        .set_metronome(enabled, volume)
        .map_err(error_string)
}

#[tauri::command]
pub async fn export_audio(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
    config: float_engine::ExportConfig,
) -> Result<(), String> {
    let facade = state.facade.clone();
    let sink = state.sink_with(app);
    run_service_call("export_audio", move || {
        facade.export_audio(sink, config).map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn export_midi(
    state: State<'_, Arc<DesktopRuntime>>,
    output_path: std::path::PathBuf,
    track_ids: Option<Vec<float_core::TrackId>>,
    include_muted: Option<bool>,
    range_kind: Option<float_media::MidiExportRangeKind>,
    overwrite: Option<bool>,
) -> Result<float_media::MidiExportResult, String> {
    let facade = state.facade.clone();
    run_service_call("export_midi", move || {
        let args = float_media::MidiExportArgs {
            output_path,
            track_ids,
            include_muted: include_muted.unwrap_or(false),
            range_kind: range_kind.unwrap_or_default(),
        };
        facade
            .export_midi(&args, overwrite.unwrap_or(false))
            .map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn cancel_export(state: State<'_, Arc<DesktopRuntime>>) -> Result<bool, String> {
    let facade = state.facade.clone();
    run_service_call("cancel_export", move || {
        facade.cancel_export().map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn consolidate_clips(
    state: State<'_, Arc<DesktopRuntime>>,
    clip_ids: Vec<ClipId>,
) -> Result<CommitView, String> {
    let facade = state.facade.clone();
    run_service_call("consolidate_clips", move || {
        facade.consolidate_clips(clip_ids).map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn recording_inputs() -> Result<Vec<float_engine::InputDeviceInfo>, String> {
    tauri::async_runtime::spawn_blocking(crate::facade::available_recording_inputs)
        .await
        .map_err(|_| "input device discovery failed".to_owned())?
        .map_err(error_string)
}

#[tauri::command]
pub async fn arm_recording(
    state: State<'_, Arc<DesktopRuntime>>,
    track: Option<float_core::TrackId>,
    input_source: Option<String>,
    count_in_bars: u8,
    capture_channels: Option<u16>,
) -> Result<float_engine::RecordingStatus, String> {
    let facade = state.facade.clone();
    run_service_call("arm_recording", move || {
        facade
            .arm_recording_with_channels(
                track,
                input_source,
                count_in_bars,
                capture_channels.unwrap_or(1),
            )
            .map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn start_recording(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<float_engine::RecordingStatus, String> {
    let facade = state.facade.clone();
    run_service_call("start_recording", move || {
        facade.start_recording().map_err(error_string)
    })
    .await
}

#[tauri::command]
pub async fn stop_recording(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<float_engine::RecordingStatus, String> {
    let facade = state.facade.clone();
    run_service_call("stop_recording", move || {
        facade.stop_recording().map_err(error_string)
    })
    .await
}

/// Injects MIDI messages into an active automation recording.
#[tauri::command]
pub async fn inject_midi(
    state: State<'_, Arc<DesktopRuntime>>,
    events: Vec<float_engine::InjectedMidiEvent>,
) -> Result<usize, String> {
    let facade = state.facade.clone();
    run_service_call("inject_midi", move || {
        facade.inject_midi(events).map_err(error_string)
    })
    .await
}

pub const fn event_name() -> &'static str {
    EVENT_NAME
}

#[tauri::command]
pub async fn get_app_settings(
    app: tauri::AppHandle,
) -> Result<crate::settings::AppSettings, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    run_service_call("get_app_settings", move || {
        crate::settings::load_settings(&config_dir.join("settings.json"))
    })
    .await
}

#[tauri::command]
pub async fn set_app_settings(
    app: tauri::AppHandle,
    settings: crate::settings::AppSettings,
    apply_audio: bool,
) -> Result<(), String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    let theme = settings.general.theme;
    let window_app = app.clone();
    // Settings file I/O and audio-device reconfiguration (which waits for the audio host thread)
    // both run on the blocking pool so the async executor is never parked on them.
    let saved = run_service_call("set_app_settings", move || {
        let path = config_dir.join("settings.json");
        crate::settings::validate_audio_settings(&settings.audio)?;

        let persist = || crate::settings::update_panel_settings(&path, &settings);
        if !apply_audio {
            return persist();
        }

        if let Some(runtime) = app.try_state::<Arc<DesktopRuntime>>() {
            // The audio mutex only guards the host handle; it must stay held while the
            // reconfigure round trip runs because that is the sole way to reach the host.
            if let Some(audio_host) = runtime.audio.lock().map_err(|e| e.to_string())?.as_ref() {
                // Match startup: an unset request retains the project rate. Applying
                // a device/buffer change must not silently resample a 48 kHz project.
                let project_rate = runtime
                    .service()
                    .snapshot()
                    .map_err(|error| error.to_string())?
                    .project()
                    .meta()
                    .sample_rate();
                let sample_rate = settings.audio.sample_rate_for_project(project_rate);
                let buffer_size = settings.audio.buffer_size.unwrap_or(256);
                let device_id = settings.audio.output_device.clone();
                audio_host.reconfigure(
                    device_id,
                    settings.audio.master_output,
                    sample_rate,
                    buffer_size,
                )?;
            }
            // Read the metronome flag straight from the shared transport atomics instead of
            // building a full project state snapshot through the Service thread.
            let metronome_enabled = runtime.service().transport().is_metronome_enabled();
            runtime
                .facade
                .set_metronome(metronome_enabled, settings.audio.metronome_volume)
                .map_err(|e| e.to_string())?;
        }

        persist()
    })
    .await;
    if saved.is_ok() {
        // Keep native title bars of every window (including plug-in editors) in step.
        crate::appearance::apply_to_windows(&window_app, theme);
        // Rebuild native menu labels after a UI-language change. The builder reads the
        // persisted setting and falls back to English when it is unavailable or unsupported.
        if let Ok(menu) = crate::build_native_menu(&window_app) {
            let _ = window_app.set_menu(menu);
        }
    }
    saved
}

/// Returns the app-level plug-in catalog and scan status without a project runtime.
#[tauri::command]
pub async fn get_plugin_catalog(
    app: tauri::AppHandle,
    state: State<'_, crate::plugin_catalog::PluginCatalogManager>,
) -> Result<crate::plugin_catalog::PluginCatalogSnapshot, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    let catalog = state.inner().clone();
    run_service_call("get_plugin_catalog", move || {
        let settings = crate::settings::load_settings(&config_dir.join("settings.json"))?;
        catalog.restore_cache(&config_dir, &settings.plugins.disabled)?;
        Ok(catalog.snapshot())
    })
    .await
}

/// Starts an isolated, non-RT plug-in discovery pass using saved app preferences.
#[tauri::command]
pub async fn start_plugin_scan(
    app: tauri::AppHandle,
    state: State<'_, crate::plugin_catalog::PluginCatalogManager>,
) -> Result<crate::plugin_catalog::PluginScanStatus, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    let catalog = state.inner().clone();
    run_service_call("start_plugin_scan", move || {
        let settings = crate::settings::load_settings(&config_dir.join("settings.json"))?;
        catalog.restore_cache(&config_dir, &settings.plugins.disabled)?;
        catalog.start_scan(&settings.plugins)?;
        Ok(catalog.snapshot().status)
    })
    .await
}

/// Returns only the current plug-in scan status.
#[tauri::command]
pub async fn get_plugin_scan_status(
    state: State<'_, crate::plugin_catalog::PluginCatalogManager>,
) -> Result<crate::plugin_catalog::PluginScanStatus, String> {
    Ok(state.snapshot().status)
}

/// Persists projectless plug-in paths and disabled identifiers in app settings.
#[tauri::command]
pub async fn set_plugin_preferences(
    app: tauri::AppHandle,
    state: State<'_, crate::plugin_catalog::PluginCatalogManager>,
    preferences: crate::settings::PluginSettings,
) -> Result<(), String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    let catalog = state.inner().clone();
    run_service_call("set_plugin_preferences", move || {
        let settings_path = config_dir.join("settings.json");
        crate::settings::update_settings(&settings_path, |settings| {
            settings.plugins = preferences;
            Ok(())
        })?;
        let settings = crate::settings::load_settings(&settings_path)?;
        catalog.apply_disabled(&settings.plugins.disabled)
    })
    .await
}

#[tauri::command]
pub async fn list_loop_library(
    app: tauri::AppHandle,
) -> Result<Vec<crate::settings::LoopEntry>, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    run_service_call("list_loop_library", move || {
        let settings = crate::settings::load_settings(&config_dir.join("settings.json"))?;
        Ok(crate::loop_search::list_approved_library(&settings))
    })
    .await
}

const PREVIEW_AUDIO_EXTENSIONS: &[&str] = &[
    "wav", "wave", "aif", "aiff", "aifc", "flac", "mp3", "m4a", "mp4", "aac", "alac", "caf",
];
const MAX_PREVIEW_AUDIO_BYTES: u64 = 256 * 1024 * 1024;

/// Reads a local audio file for browser-side preview playback.
///
/// The webview has no asset-protocol scope, so previews receive the encoded
/// file bytes over IPC instead. Only audio extensions are readable and the
/// size is bounded so this cannot become a general file-read channel.
#[tauri::command]
pub async fn read_audio_preview(path: String) -> Result<tauri::ipc::Response, String> {
    let bytes = run_service_call("read_audio_preview", move || {
        read_audio_preview_bytes(std::path::Path::new(&path))
    })
    .await?;
    Ok(tauri::ipc::Response::new(bytes))
}

pub(crate) fn read_audio_preview_bytes(path: &std::path::Path) -> Result<Vec<u8>, String> {
    if !path.is_absolute() {
        return Err("Preview path must be absolute".to_owned());
    }
    let canonical = path
        .canonicalize()
        .map_err(|_| "Preview file does not exist".to_owned())?;
    let extension = canonical
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !PREVIEW_AUDIO_EXTENSIONS.contains(&extension.as_str()) {
        return Err("Preview file is not a supported audio format".to_owned());
    }
    let metadata = std::fs::metadata(&canonical).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("Preview path is not a file".to_owned());
    }
    if metadata.len() > MAX_PREVIEW_AUDIO_BYTES {
        return Err("Preview file is too large".to_owned());
    }
    std::fs::read(&canonical).map_err(|error| error.to_string())
}

/// Performs offline semantic and filename search over the configured loop folders.
#[tauri::command]
pub async fn search_loop_library(
    app: tauri::AppHandle,
    query: String,
    limit: Option<usize>,
    filters: Option<crate::sample_musical::SampleFilters>,
) -> Result<serde_json::Value, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    run_service_call("search_loop_library", move || {
        crate::loop_search::search_filtered(
            &config_dir,
            &query,
            limit.unwrap_or(20),
            &filters.unwrap_or_default(),
        )
    })
    .await
}

/// Reads loop-index progress without queuing indexing or running inference.
#[tauri::command]
pub async fn get_loop_library_index_status(
    app: tauri::AppHandle,
) -> Result<serde_json::Value, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    run_service_call("get_loop_library_index_status", move || {
        Ok(crate::loop_search::get_loop_library_index_status(
            &config_dir,
        ))
    })
    .await
}

/// Returns analyzed metadata for a loop selected from the configured library.
#[tauri::command]
pub async fn inspect_loop_library_item(
    app: tauri::AppHandle,
    id: String,
) -> Result<serde_json::Value, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    run_service_call("inspect_loop_library_item", move || {
        crate::loop_search::inspect(&config_dir, &id)
    })
    .await
}

/// Queues full musical and acoustic re-analysis without replacing valid vectors.
#[tauri::command]
pub async fn reanalyze_loop_library(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    run_service_call("reanalyze_loop_library", move || {
        Ok(crate::loop_search::request_reanalysis(&config_dir))
    })
    .await
}

/// Reads bounded waveform peaks from an approved loop folder.
#[tauri::command]
pub async fn get_loop_waveform(
    app: tauri::AppHandle,
    path: String,
    bins: Option<u32>,
) -> Result<serde_json::Value, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    run_service_call("get_loop_waveform", move || {
        let settings = crate::settings::load_settings(&config_dir.join("settings.json"))?;
        crate::loop_waveform::waveform(&settings, std::path::Path::new(&path), bins)
    })
    .await
}

/// Whether the sound-search model is installed, and how far its download has got.
#[tauri::command]
pub async fn get_embedding_model_status(
    app: tauri::AppHandle,
) -> Result<serde_json::Value, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    run_service_call("get_embedding_model_status", move || {
        Ok(crate::model_download::status(&config_dir))
    })
    .await
}

/// Starts downloading the sound-search model into the local Hugging Face cache.
#[tauri::command]
pub async fn download_embedding_model(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    run_service_call("download_embedding_model", move || {
        crate::model_download::start(&config_dir)
    })
    .await
}

/// Refreshes changed loop files in the persistent local search index.
#[tauri::command]
pub async fn refresh_loop_library_index(
    app: tauri::AppHandle,
) -> Result<serde_json::Value, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    Ok(crate::loop_search::request_refresh(&config_dir, true))
}

#[tauri::command]
pub async fn add_loop_folder(
    app: tauri::AppHandle,
) -> Result<Vec<crate::settings::LoopEntry>, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    run_service_call("add_loop_folder", move || {
        let selected = app.dialog().file().blocking_pick_folder();
        let path = config_dir.join("settings.json");
        let mut changed = false;
        if let Some(selected) = selected {
            let selected = selected.into_path().map_err(error_string)?;
            changed = crate::settings::add_loop_folder(&path, selected)?;
        }
        let settings = crate::settings::load_settings(&path)?;
        crate::loop_search::refresh_after_folder_change(&config_dir, changed);
        Ok(crate::loop_search::list_approved_library(&settings))
    })
    .await
}

#[tauri::command]
pub async fn remove_loop_folder(
    app: tauri::AppHandle,
    folder: String,
) -> Result<Vec<crate::settings::LoopEntry>, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    run_service_call("remove_loop_folder", move || {
        let path = config_dir.join("settings.json");
        crate::settings::update_settings(&path, |settings| {
            settings
                .library
                .loop_folders
                .retain(|candidate| candidate.to_string_lossy() != folder);
            Ok(())
        })?;
        let settings = crate::settings::load_settings(&path)?;
        let _ = crate::loop_search::request_refresh(&config_dir, true);
        Ok(crate::loop_search::list_approved_library(&settings))
    })
    .await
}

/// Serializable view of an audio output device.
#[derive(serde::Serialize)]
pub struct OutputDeviceView {
    /// Backend-stable device identifier.
    pub id: String,
    /// User-visible device name.
    pub name: String,
    /// Whether this was the default output when enumerated.
    pub is_default_output: bool,
    /// Maximum reported output channels, if known.
    pub max_output_channels: Option<u16>,
}

#[cfg(test)]
#[test]
fn output_device_view_serializes_channel_count() {
    let view = OutputDeviceView {
        id: "device".into(),
        name: "Interface".into(),
        is_default_output: true,
        max_output_channels: Some(8),
    };
    let json = serde_json::to_value(view).unwrap();
    assert_eq!(json["max_output_channels"], 8);
}

#[tauri::command]
pub async fn output_devices() -> Result<Vec<OutputDeviceView>, String> {
    use float_engine::AudioBackendAdapter;
    run_service_call("output_devices", || {
        let mut backend = float_engine::CpalBackend::new();
        let devices = backend.enumerate_devices().map_err(|e| e.to_string())?;
        Ok(devices
            .into_iter()
            .map(|d| OutputDeviceView {
                id: d.id,
                name: d.name,
                is_default_output: d.is_default_output,
                max_output_channels: d.max_output_channels,
            })
            .collect())
    })
    .await
}

/// Whether frontend diagnostics (console/error/revision log forwarding) are enabled.
///
/// Compiled ONLY under the `e2e` feature; production/release builds do not
/// register this command at all (see `lib.rs` invoke handler), so the surface
/// is absent, not merely inert.
#[cfg(feature = "e2e")]
#[tauri::command]
pub async fn ui_health_enabled() -> bool {
    true
}

/// Appends frontend diagnostic lines to `<project>/.floatdaw/frontend.log`.
///
/// Compiled ONLY under the `e2e` feature.
#[cfg(feature = "e2e")]
#[tauri::command]
pub async fn frontend_log(
    state: State<'_, Arc<DesktopRuntime>>,
    lines: Vec<String>,
) -> Result<(), String> {
    use std::io::Write;
    let dir = state.facade.project_dir().join(".floatdaw");
    std::fs::create_dir_all(&dir).map_err(error_string)?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("frontend.log"))
        .map_err(error_string)?;
    for line in lines {
        writeln!(file, "{line}").map_err(error_string)?;
    }
    Ok(())
}

/// Persists the frontend's last-known UI-health + projection-sync snapshot to
/// `<project>/.floatdaw/ui-health.json`, so it is retrievable from the backend
/// side (bridge/tests/tools) even when WebDriver/WebContent is unresponsive —
/// the file then holds the last value the frontend reported, with its own
/// timestamp so callers can tell current-vs-last-known.
///
/// Compiled ONLY under the `e2e` feature.
#[cfg(feature = "e2e")]
#[tauri::command]
pub async fn report_ui_health(
    state: State<'_, Arc<DesktopRuntime>>,
    health: String,
) -> Result<(), String> {
    let dir = state.facade.project_dir().join(".floatdaw");
    std::fs::create_dir_all(&dir).map_err(error_string)?;
    let tmp = dir.join("ui-health.json.tmp");
    std::fs::write(&tmp, health.as_bytes()).map_err(error_string)?;
    // Atomic replace so a reader never sees a half-written file.
    std::fs::rename(&tmp, dir.join("ui-health.json")).map_err(error_string)?;
    Ok(())
}

/// Opens the fixed ChatGPT usage page in the system browser.
#[tauri::command]
pub async fn open_chatgpt_usage() -> Result<(), String> {
    const URL: &str = "https://chatgpt.com/settings/usage";
    #[cfg(target_os = "macos")]
    let mut command = tokio::process::Command::new("/usr/bin/open");
    #[cfg(target_os = "windows")]
    let mut command = tokio::process::Command::new("explorer.exe");
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut command = tokio::process::Command::new("xdg-open");

    let status = command
        .arg(URL)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .map_err(|_| "Could not open ChatGPT usage settings".to_owned())?;
    if cfg!(target_os = "windows") || status.success() {
        Ok(())
    } else {
        Err("Could not open ChatGPT usage settings".into())
    }
}

/// Sign in with ChatGPT using the system browser.
#[tauri::command]
pub async fn chatgpt_plan_sign_in(
    reconsent: bool,
) -> Result<crate::chatgpt_auth::ChatgptPlanStatus, String> {
    crate::chatgpt_auth::sign_in(reconsent).await
}

/// Cancel a pending ChatGPT authorization.
#[tauri::command]
pub async fn chatgpt_plan_cancel_sign_in() -> Result<(), String> {
    {
        crate::chatgpt_auth::cancel_sign_in();
        Ok(())
    }
}

/// Read ChatGPT sign-in and plan permission status.
#[tauri::command]
pub async fn chatgpt_plan_status() -> Result<crate::chatgpt_auth::ChatgptPlanStatus, String> {
    crate::chatgpt_auth::status().await
}

/// Sign out of ChatGPT plan usage.
#[tauri::command]
pub async fn chatgpt_plan_sign_out() -> Result<crate::chatgpt_auth::SignOutResult, String> {
    crate::chatgpt_auth::sign_out().await
}

/// Acknowledge the first-use ChatGPT plan notice.
#[tauri::command]
pub async fn chatgpt_plan_acknowledge_welcome() -> Result<(), String> {
    crate::chatgpt_auth::acknowledge_welcome().await
}

#[tauri::command]
pub async fn save_ai_secret(
    secrets: State<'_, crate::secrets::AiSecretManager>,
    provider: crate::ai_provider::AiProviderKind,
    secret: String,
    session_only: bool,
) -> Result<(), String> {
    if secret.trim().is_empty() {
        return Err("Secret key cannot be empty".to_string());
    }
    secrets.save_secret(&provider, &secret, session_only)
}

#[tauri::command]
pub async fn delete_ai_secret(
    secrets: State<'_, crate::secrets::AiSecretManager>,
    provider: crate::ai_provider::AiProviderKind,
) -> Result<(), String> {
    secrets.delete_secret(&provider)
}

#[tauri::command]
pub async fn has_ai_secret(
    secrets: State<'_, crate::secrets::AiSecretManager>,
    provider: crate::ai_provider::AiProviderKind,
) -> Result<bool, String> {
    Ok(secrets.has_secret(&provider))
}

#[tauri::command]
pub async fn ai_secret_source(
    secrets: State<'_, crate::secrets::AiSecretManager>,
    provider: crate::ai_provider::AiProviderKind,
) -> Result<crate::secrets::CredentialSource, String> {
    Ok(secrets.secret_source(&provider))
}

#[tauri::command]
pub async fn list_ai_models(
    provider_boundary: State<'_, std::sync::Arc<dyn crate::ai_provider::AiProvider>>,
    secrets: State<'_, crate::secrets::AiSecretManager>,
    provider: crate::ai_provider::AiProviderKind,
    endpoint: Option<String>,
    timeout_seconds: Option<u32>,
    test_secret: Option<String>,
    retry_credential: Option<bool>,
) -> Result<Vec<crate::ai_provider::AiModelInfo>, String> {
    let raw_secret = match test_secret {
        Some(secret)
            if matches!(
                provider,
                crate::ai_provider::AiProviderKind::OpenAiCompatible(_)
                    | crate::ai_provider::AiProviderKind::AnthropicCompatible(_)
            ) =>
        {
            Some(secret)
        }
        Some(_) => {
            return Err("Temporary credentials are only allowed for compatible connections".into());
        }
        None if retry_credential.unwrap_or(false) => secrets.retry_provider_secret(&provider)?,
        None => secrets.read_secret(&provider)?,
    };
    let redacted = raw_secret.map(crate::secrets::RedactedSecret);
    let ep = endpoint.unwrap_or_default();
    // Listing models is a connectivity probe, not AI work, so it stays bounded.
    let to = Duration::from_secs(u64::from(timeout_seconds.unwrap_or(30)));

    provider_boundary
        .list_models(&provider, &ep, redacted.as_ref(), to, false)
        .await
}

#[derive(Clone, Debug, serde::Serialize)]
pub(crate) struct AiProgressPlanStep {
    pub text: String,
    pub status: String,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub(crate) struct AiProgressUpdate {
    pub stage: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<Vec<AiProgressPlanStep>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    /// Stage-specific fields (turn, delta, step_id, tool, ok, keep_text),
    /// flattened into the event payload.
    #[serde(flatten)]
    pub detail: Option<serde_json::Map<String, serde_json::Value>>,
}

pub(crate) type AiProgressCallback = Arc<dyn Fn(AiProgressUpdate) + Send + Sync>;

#[derive(Clone, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct AiRefineStrengthPlan {
    /// Relative intensity for the parent commands, from no change to full strength.
    strength: f32,
}

#[derive(serde::Serialize)]
pub struct RefineAiResult {
    pub draft_id: Uuid,
    pub base_revision: u64,
    pub diff: float_core::StructuredDiff,
    /// Provider explanation retained in the conversation lineage.
    pub text: String,
    /// Whether the optional local ONNX path was eligible for this adjustment.
    pub model_route: &'static str,
}

fn notify_ai_progress(callback: &Option<AiProgressCallback>, stage: &str) {
    if let Some(callback) = callback {
        callback(AiProgressUpdate {
            stage: stage.to_owned(),
            plan: None,
            summary: None,
            detail: None,
        });
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn chat_ai_core(
    facade: &crate::DesktopFacade,
    provider_boundary: &dyn crate::ai_provider::AiProvider,
    raw_secret: Option<String>,
    cancellation_token: tokio_util::sync::CancellationToken,
    provider: crate::ai_provider::AiProviderKind,
    endpoint: Option<String>,
    model: String,
    messages: Vec<crate::ai_provider::AiChatRole>,
    scope_track_id: Option<String>,
    scope_clip_id: Option<String>,
    on_progress: Option<AiProgressCallback>,
    partner_environment: crate::partner::PartnerEnvironment,
) -> Result<ChatAiResult, String> {
    let redacted = raw_secret.map(crate::secrets::RedactedSecret);
    let ep = endpoint.unwrap_or_default();
    notify_ai_progress(&on_progress, "context_preparation");
    crate::partner::run(
        facade,
        provider_boundary,
        provider,
        ep,
        model,
        redacted,
        messages,
        crate::ai_provider::NO_AI_TIME_LIMIT,
        cancellation_token,
        on_progress,
        scope_track_id,
        scope_clip_id,
        partner_environment,
    )
    .await
}

#[tauri::command]
pub async fn cancel_ai_request(
    registry: State<'_, crate::ai_provider::AiRequestRegistry>,
    request_id: String,
) -> Result<(), String> {
    registry.cancel(&request_id);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn chat_ai(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
    provider_boundary: State<'_, std::sync::Arc<dyn crate::ai_provider::AiProvider>>,
    secrets: State<'_, crate::secrets::AiSecretManager>,
    registry: State<'_, crate::ai_provider::AiRequestRegistry>,
    request_id: String,
    provider: crate::ai_provider::AiProviderKind,
    endpoint: Option<String>,
    model: String,
    messages: Vec<crate::ai_provider::AiChatRole>,
    system_instruction: Option<String>,
    allow_proposal: Option<bool>,
    timeout_seconds: Option<u32>,
    scope_track_id: Option<String>,
    scope_clip_id: Option<String>,
) -> Result<ChatAiResult, String> {
    let _ = (system_instruction, allow_proposal);
    let config_dir = crate::config_dir_for_app(&app)?;
    let log = crate::conversation_log::ConversationLog::chat(
        &config_dir,
        crate::conversation_log::Origin::App,
        &request_id,
        &provider,
        endpoint.as_deref(),
        &model,
        &messages,
        scope_track_id.as_deref(),
        scope_clip_id.as_deref(),
    );
    let result = chat_ai_request(
        app,
        state,
        provider_boundary,
        secrets,
        registry,
        config_dir,
        request_id,
        provider,
        endpoint,
        model,
        messages,
        timeout_seconds,
        scope_track_id,
        scope_clip_id,
    )
    .await;
    log.finish(&result);
    result
}

#[allow(clippy::too_many_arguments)]
async fn chat_ai_request(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
    provider_boundary: State<'_, std::sync::Arc<dyn crate::ai_provider::AiProvider>>,
    secrets: State<'_, crate::secrets::AiSecretManager>,
    registry: State<'_, crate::ai_provider::AiRequestRegistry>,
    config_dir: std::path::PathBuf,
    request_id: String,
    provider: crate::ai_provider::AiProviderKind,
    endpoint: Option<String>,
    model: String,
    messages: Vec<crate::ai_provider::AiChatRole>,
    timeout_seconds: Option<u32>,
    scope_track_id: Option<String>,
    scope_clip_id: Option<String>,
) -> Result<ChatAiResult, String> {
    let settings_path = config_dir.join("settings.json");
    let settings = crate::settings::load_settings(&settings_path)?;

    if model.trim().is_empty() {
        return Err("Model ID must be provided".to_string());
    }

    let raw_secret = secrets.read_secret(&provider)?;
    // AI requests have no time limit; `timeout_seconds` from older clients is ignored.
    let _ = timeout_seconds;
    let (generation, cancellation_token) = registry.register(request_id.clone());
    let _guard = UnregisterGuard {
        registry: &registry,
        request_id: &request_id,
        generation,
    };
    let progress_app = app.clone();
    let progress_request_id = request_id.clone();
    let progress_cancellation_token = cancellation_token.clone();
    let progress_registry = (*registry).clone();
    let on_progress: AiProgressCallback = Arc::new(move |update| {
        if progress_cancellation_token.is_cancelled() {
            return;
        }
        let mut payload = serde_json::to_value(update).unwrap_or_default();
        if let Some(object) = payload.as_object_mut() {
            object.insert("request_id".into(), serde_json::json!(progress_request_id));
        }
        progress_registry.with_current_request(&progress_request_id, generation, || {
            let _ = progress_app.emit("float://ai-progress", payload);
        });
    });
    chat_ai_core(
        &state.facade,
        &**provider_boundary,
        raw_secret,
        cancellation_token,
        provider,
        endpoint,
        model,
        messages,
        scope_track_id,
        scope_clip_id,
        Some(on_progress),
        crate::partner::PartnerEnvironment {
            config_dir: Some(config_dir),
            reasoning: settings.ai.partner_reasoning,
            effort: settings.ai.partner_effort,
        },
    )
    .await
}

#[tauri::command]
pub async fn test_ai_provider(
    provider_boundary: State<'_, std::sync::Arc<dyn crate::ai_provider::AiProvider>>,
    secrets: State<'_, crate::secrets::AiSecretManager>,
    provider: crate::ai_provider::AiProviderKind,
    endpoint: Option<String>,
    model: Option<String>,
    timeout_seconds: Option<u32>,
) -> Result<String, String> {
    let raw_secret = secrets.retry_provider_secret(&provider)?;
    let redacted = raw_secret.map(crate::secrets::RedactedSecret);
    let ep = endpoint.unwrap_or_default();
    let to = Duration::from_secs(timeout_seconds.unwrap_or(10) as u64);

    if let Some(m) = model {
        let models = provider_boundary
            .list_models(&provider, &ep, redacted.as_ref(), to, false)
            .await?;
        if models.iter().any(|x| x.id == m) {
            Ok(format!(
                "Successfully connected to provider. Model '{}' is available.",
                m
            ))
        } else {
            Ok(format!(
                "Successfully connected, but model '{}' was not found in the available list.",
                m
            ))
        }
    } else {
        let _ = provider_boundary
            .list_models(&provider, &ep, redacted.as_ref(), to, false)
            .await?;
        Ok("Successfully connected to provider and retrieved model list.".to_string())
    }
}

/// Information about the bound MCP loopback HTTP endpoint.
#[derive(serde::Serialize)]
pub struct McpEndpointInfo {
    /// Bound URL of the local HTTP server.
    pub url: Option<String>,
    /// Absolute path to the current running DAW executable.
    pub executable_path: Option<String>,
    /// Absolute path to the current project directory.
    pub project_path: Option<String>,
}

/// Tauri command to retrieve the bound loopback HTTP endpoint for external MCP.
#[tauri::command]
pub async fn mcp_endpoint_info(app: tauri::AppHandle) -> Result<McpEndpointInfo, String> {
    let executable_path = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().to_string());
    // Before a project opens there is no MCP server yet: report no URL.
    let Some(state) = app.try_state::<Arc<DesktopRuntime>>() else {
        return Ok(McpEndpointInfo {
            url: None,
            executable_path,
            project_path: None,
        });
    };
    let http = state.http.lock().map_err(|e| e.to_string())?;
    let address = http.as_ref().and_then(|h| h.address());
    let url = address.map(|addr| format!("http://{}/mcp", addr));

    let project_path = Some(state.facade.project_dir().to_string_lossy().to_string());

    Ok(McpEndpointInfo {
        url,
        executable_path,
        project_path,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use float_core::TrackKind;
    use uuid::Uuid;

    #[test]
    fn audio_preview_reads_only_absolute_audio_files() {
        let directory = tempfile::tempdir().unwrap();
        let loop_path = directory.path().join("Loop.WAV");
        std::fs::write(&loop_path, b"RIFF").unwrap();
        assert_eq!(read_audio_preview_bytes(&loop_path).unwrap(), b"RIFF");

        let secret = directory.path().join("settings.json");
        std::fs::write(&secret, b"{}").unwrap();
        assert!(read_audio_preview_bytes(&secret).is_err());
        assert!(read_audio_preview_bytes(std::path::Path::new("Loop.WAV")).is_err());
        assert!(read_audio_preview_bytes(&directory.path().join("missing.wav")).is_err());
        let folder = directory.path().join("folder.wav");
        std::fs::create_dir(&folder).unwrap();
        assert!(read_audio_preview_bytes(&folder).is_err());
    }

    #[test]
    fn undo_redo_confirmation_retry_matches_structured_command_error() {
        let confirmation = crate::facade::DesktopError::Service(
            float_engine::EngineServiceError::Command(
                float_core::CommandError::ConfirmationRequired {
                    kind: None,
                    unavailable_plugins: Vec::new(),
                },
            )
            .into(),
        );
        assert!(requires_confirmation(&confirmation));
        assert!(!requires_confirmation(
            &crate::facade::DesktopError::PluginStateIncomplete
        ));
    }

    #[test]
    fn native_history_confirmation_uses_localized_copy_and_bound_revision() {
        let copy = serde_json::from_value(serde_json::json!({
            "title": "元に戻しますか？",
            "unavailable": "{plugins}の状態を取得できませんでした。",
            "generic": "この操作は完全には取り消せません。",
            "revision": "対象リビジョン: {revision}",
        }))
        .unwrap();
        let rejected = |unavailable_plugins| {
            crate::facade::DesktopError::Service(
                float_engine::EngineServiceError::Command(
                    float_core::CommandError::ConfirmationRequired {
                        kind: None,
                        unavailable_plugins,
                    },
                )
                .into(),
            )
        };
        assert_eq!(
            history_confirmation_message(&rejected(vec!["Lowpass".into()]), 42, Some(&copy)),
            "Lowpassの状態を取得できませんでした。\n対象リビジョン: 42"
        );
        assert_eq!(
            history_confirmation_message(&rejected(Vec::new()), 42, Some(&copy)),
            "この操作は完全には取り消せません。\n対象リビジョン: 42"
        );
    }

    #[test]
    fn template_save_rejects_incomplete_vendor_state_and_keeps_current_project() {
        let directory = tempfile::tempdir().unwrap();
        let booted = crate::boot::boot_legacy_fixture(
            &crate::boot::BootOptions {
                project_dir: directory.path().join("template-source.floatproj"),
                force_new: true,
                app_version: "template-test".into(),
                config_dir: directory.path().to_path_buf(),
                work_root: directory.path().join("work"),
                audio: crate::AudioMode::Null,
                plugin_catalog: None,
            },
            &crate::boot::NonInteractivePrompter {
                on_unclean: crate::boot::UncleanShutdownPolicy::Discard,
                on_backup: crate::boot::BackupPolicy::Abort,
            },
        )
        .unwrap();
        let track = TrackId::from_uuid(Uuid::new_v4());
        booted
            .facade
            .apply_batch(float_core::Batch::new(
                "Missing vendor",
                vec![
                    float_core::Command::AddTrack(float_core::AddTrack {
                        id: track,
                        kind: TrackKind::Audio,
                        name: "Source".into(),
                    }),
                    float_core::Command::InsertEffect(float_core::InsertEffect {
                        track,
                        instance: float_core::InstanceId::from_uuid(Uuid::new_v4()),
                        plugin_id: "vst3:dev.floatdaw.missing-gui-audit-plugin".into(),
                        at: 0,
                    }),
                ],
            ))
            .unwrap();
        let before = booted.facade.query_state().unwrap();
        let templates = float_tools::list_project_templates(directory.path()).unwrap();
        assert!(
            save_template_snapshot(&booted.runtime, directory.path(), "Incomplete", "").is_err()
        );
        assert_eq!(
            float_tools::list_project_templates(directory.path())
                .unwrap()
                .len(),
            templates.len()
        );
        let after = booted.facade.query_state().unwrap();
        assert_eq!(after.project_path, before.project_path);
        assert_eq!(after.tracks[0].track_id, track);
        assert!(after.has_unsaved_changes);
        booted.runtime.close_session().unwrap();
    }

    #[test]
    fn slow_service_call_yields_the_async_executor_and_preserves_errors() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (release, wait) = std::sync::mpsc::channel();
            let pending = run_service_call("slow save", move || {
                wait.recv_timeout(Duration::from_secs(2)).unwrap();
                Err::<(), _>("capture failed".to_owned())
            });
            tokio::pin!(pending);
            // If the call runs inline, this executor cannot poll its timer and
            // cannot release the synchronous Service wait.
            tokio::select! {
                result = &mut pending => panic!("wait unexpectedly finished: {result:?}"),
                () = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
            release.send(()).unwrap();
            assert_eq!(pending.await, Err("capture failed".to_owned()));
        });
    }
}

/// Opens or focuses a detached editor for the existing processor instance.
#[tauri::command]
pub async fn open_plugin_editor(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    state: State<'_, Arc<DesktopRuntime>>,
    instance_id: float_core::InstanceId,
) -> Result<crate::plugin_editors::EditorOpened, String> {
    crate::plugin_editors::authorize(window.label(), instance_id)?;
    let prefer_native = window.label() != "main";
    let facade = state.facade.clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::plugin_editors::open_for_ui(&app, &facade, instance_id, prefer_native)
    })
    .await
    .map_err(|_| "plugin editor task failed".to_owned())?
}

/// Shows the Musical Typing window above the DAW window.
#[tauri::command]
pub async fn open_musical_typing(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    title: String,
) -> Result<(), String> {
    crate::musical_typing::authorize(window.label())?;
    tauri::async_runtime::spawn_blocking(move || crate::musical_typing::open(&app, &title))
        .await
        .map_err(|_| "Musical Typing task failed".to_owned())?
}

/// Hides the Musical Typing window.
#[tauri::command]
pub async fn close_musical_typing(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
) -> Result<(), String> {
    crate::musical_typing::authorize(window.label())?;
    tauri::async_runtime::spawn_blocking(move || crate::musical_typing::close(&app))
        .await
        .map_err(|_| "Musical Typing task failed".to_owned())?
}

/// Relays one input from the Musical Typing window to the main window.
#[tauri::command]
pub async fn musical_typing_input(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    input: crate::musical_typing::TypingInput,
) -> Result<(), String> {
    crate::musical_typing::authorize_input(window.label())?;
    crate::musical_typing::relay_input(&app, &input)
}

/// Sends what the Musical Typing window should draw.
#[tauri::command]
pub async fn musical_typing_state(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    state: serde_json::Value,
) -> Result<(), String> {
    crate::musical_typing::authorize(window.label())?;
    crate::musical_typing::publish_state(&app, &state)
}

/// Closes the editor without removing or bypassing the processor.
#[tauri::command]
pub async fn close_plugin_editor(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    instance_id: float_core::InstanceId,
) -> Result<(), String> {
    crate::plugin_editors::authorize(window.label(), instance_id)?;
    tauri::async_runtime::spawn_blocking(move || crate::plugin_editors::close(&app, instance_id))
        .await
        .map_err(|_| "plugin editor task failed".to_owned())?
}

// The three bodies below run on the blocking pool, possibly after the window was destroyed. Each
// re-validates the generation captured at command time under the window registry guard.
pub(crate) fn transport_register_blocking(
    facade: &crate::DesktopFacade,
    source: &str,
    generation: u64,
) -> Result<String, String> {
    crate::plugin_editors::with_live_window(source, generation, || {
        facade
            .transport_register_in_window(source, generation)
            .map_err(error_string)
    })?
}

pub(crate) fn transport_release_blocking(
    facade: &crate::DesktopFacade,
    source: &str,
    generation: u64,
    ticket: &str,
) -> Result<(), String> {
    crate::plugin_editors::with_live_window(source, generation, || {
        facade
            .transport_release_in_window(source, generation, ticket)
            .map_err(error_string)
    })?
}

pub(crate) fn transport_toggle_blocking(
    facade: &crate::DesktopFacade,
    source: &str,
    generation: u64,
    request_id: &str,
) -> Result<TransportStateView, String> {
    crate::plugin_editors::with_live_window(source, generation, || {
        facade
            .transport_toggle_in_window(source, generation, request_id)
            .map_err(error_string)
    })?
}

/// Issues a transport registration ticket bound to the calling window. A detached editor registers when it
/// opens and releases when it closes, so closed editors never consume a slot.
#[tauri::command]
pub async fn transport_register(
    state: State<'_, Arc<DesktopRuntime>>,
    window: tauri::WebviewWindow,
) -> Result<String, String> {
    let generation = crate::plugin_editors::transport_window_generation(window.label())?;
    let facade = state.facade.clone();
    let source = window.label().to_owned();
    run_service_call("transport_register", move || {
        transport_register_blocking(&facade, &source, generation)
    })
    .await
}

/// Retires a ticket of the calling window.
#[tauri::command]
pub async fn transport_release(
    state: State<'_, Arc<DesktopRuntime>>,
    window: tauri::WebviewWindow,
    ticket: String,
) -> Result<(), String> {
    let generation = crate::plugin_editors::transport_window_generation(window.label())?;
    let facade = state.facade.clone();
    let source = window.label().to_owned();
    run_service_call("transport_release", move || {
        transport_release_blocking(&facade, &source, generation, &ticket)
    })
    .await
}

/// Toggles play/stop for one physical key press.
///
/// The backend owns the decision (one compare-exchange in the engine transport). `request_id` is
/// `<ticket>:<sequence>`; the ticket must have been issued to THIS window by `transport_register`, so a
/// request id alone never admits a client, and a retry after a lost acknowledgement replays the first
/// result. Only the main window and detached plug-in editor windows may call it.
#[tauri::command]
pub async fn transport_toggle(
    state: State<'_, Arc<DesktopRuntime>>,
    window: tauri::WebviewWindow,
    request_id: String,
) -> Result<TransportStateView, String> {
    let generation = crate::plugin_editors::transport_window_generation(window.label())?;
    let facade = state.facade.clone();
    let source = window.label().to_owned();
    run_service_call("transport_toggle", move || {
        transport_toggle_blocking(&facade, &source, generation, &request_id)
    })
    .await
}

/// Reads callback timing and underrun counters without changing the project.
#[tauri::command]
pub async fn get_audio_runtime_metrics(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<float_engine::RuntimeMetrics, String> {
    let service = Arc::clone(state.service());
    run_service_call("get_audio_runtime_metrics", move || {
        service.runtime_metrics().map_err(|error| error.to_string())
    })
    .await
}

/// Reads one coherent instance-scoped editor snapshot.
#[tauri::command]
pub async fn get_plugin_editor_state(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<DesktopRuntime>>,
    instance_id: float_core::InstanceId,
    known_revision: Option<u64>,
    known_generation: Option<u64>,
) -> Result<Option<crate::facade::PluginEditorState>, String> {
    crate::plugin_editors::authorize(window.label(), instance_id)?;
    let facade = state.facade.clone();
    run_service_call("get_plugin_editor_state", move || {
        facade.plugin_editor_state_if_changed(instance_id, known_revision, known_generation)
    })
    .await
}

/// Reads live levels, gain reduction and analyzer data for the editor's own instance.
#[tauri::command]
pub async fn get_plugin_editor_meters(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<DesktopRuntime>>,
    instance_id: float_core::InstanceId,
) -> Result<crate::facade::PluginEditorMeters, String> {
    crate::plugin_editors::authorize(window.label(), instance_id)?;
    let facade = state.facade.clone();
    run_service_call("get_plugin_editor_meters", move || {
        facade.plugin_editor_meters(instance_id)
    })
    .await
}

/// Focuses a MIDI clip owned by this particular drum editor, without editing the project.
#[tauri::command]
pub async fn focus_drum_midi_clip(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<DesktopRuntime>>,
    instance_id: float_core::InstanceId,
    clip_id: float_core::ClipId,
) -> Result<(), String> {
    crate::plugin_editors::authorize(window.label(), instance_id)?;
    let facade = state.facade.clone();
    let app = window.app_handle().clone();
    run_service_call("focus_drum_midi_clip", move || {
        crate::plugin_editors::focus_drum_midi_clip(&app, &facade, instance_id, clip_id)
    })
    .await
}

/// Auditions a built-in parameter mid-gesture; project state changes only on commit.
#[tauri::command]
pub async fn preview_plugin_editor_parameter(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<DesktopRuntime>>,
    instance_id: float_core::InstanceId,
    param_id: String,
    value: f64,
) -> Result<bool, String> {
    crate::plugin_editors::authorize(window.label(), instance_id)?;
    let facade = state.facade.clone();
    run_service_call("preview_plugin_editor_parameter", move || {
        facade.preview_plugin_editor_parameter(instance_id, param_id, value)
    })
    .await
}

/// Plays one note on a built-in instrument so the user can hear a pad or key.
///
/// A velocity of zero releases the note. This writes nothing to the project.
#[tauri::command]
pub async fn trigger_instrument_note(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<DesktopRuntime>>,
    instance_id: float_core::InstanceId,
    note: u8,
    velocity: u8,
) -> Result<bool, String> {
    crate::plugin_editors::authorize(window.label(), instance_id)?;
    let facade = state.facade.clone();
    run_service_call("trigger_instrument_note", move || {
        facade.trigger_instrument_note(instance_id, note, velocity)
    })
    .await
}

/// Loads one audio file into a media slot of a built-in instrument.
///
/// The import and the assignment commit together, so an interrupted load never
/// leaves an asset in the pool that no pad plays.
#[tauri::command]
pub async fn load_instrument_sample(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<DesktopRuntime>>,
    instance_id: float_core::InstanceId,
    slot: u32,
    path: String,
) -> Result<CommitView, String> {
    crate::plugin_editors::authorize(window.label(), instance_id)?;
    let facade = state.facade.clone();
    run_service_call("load_instrument_sample", move || {
        let assignments = [(slot, std::path::PathBuf::from(path))];
        facade
            .load_instrument_media(instance_id, &assignments, "Load sample")
            .map_err(error_string)
    })
    .await
}

/// Empties one media slot of a built-in instrument and restores its pad defaults.
#[tauri::command]
pub async fn clear_instrument_sample(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<DesktopRuntime>>,
    instance_id: float_core::InstanceId,
    slot: u32,
) -> Result<CommitView, String> {
    crate::plugin_editors::authorize(window.label(), instance_id)?;
    let facade = state.facade.clone();
    run_service_call("clear_instrument_sample", move || {
        facade
            .clear_instrument_media(instance_id, slot, "Clear sample")
            .map_err(error_string)
    })
    .await
}

/// Loads the bundled CC0 drum kit into a built-in drum instrument.
#[tauri::command]
pub async fn load_factory_drum_kit(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<DesktopRuntime>>,
    instance_id: float_core::InstanceId,
) -> Result<CommitView, String> {
    crate::plugin_editors::authorize(window.label(), instance_id)?;
    let facade = state.facade.clone();
    run_service_call("load_factory_drum_kit", move || {
        let staged = crate::factory_kit::stage_drum_kit().map_err(error_string)?;
        let result =
            facade.load_instrument_media(instance_id, staged.assignments(), "Load factory kit");
        // The importer has copied every file by now; dropping the staging directory
        // after the call keeps the sources alive for exactly as long as it needs them.
        drop(staged);
        result.map_err(error_string)
    })
    .await
}

/// Loads one bundled CC0 starter instrument into a built-in sampler.
///
/// The whole instrument arrives in one batch: the sample, the zone it plays in,
/// the zones it empties and the controls it sets. One undo puts back whatever
/// the sampler held before.
#[tauri::command]
pub async fn load_factory_instrument(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<DesktopRuntime>>,
    instance_id: float_core::InstanceId,
    instrument_id: String,
) -> Result<CommitView, String> {
    crate::plugin_editors::authorize(window.label(), instance_id)?;
    let facade = state.facade.clone();
    run_service_call("load_factory_instrument", move || {
        let staged = crate::factory_instruments::stage_factory_instrument(&instrument_id)
            .map_err(error_string)?;
        let result = facade.load_instrument_zones(
            instance_id,
            staged.assignments(),
            staged.parameters(),
            staged.clear_slots(),
            staged.label(),
        );
        // The importer has copied the file by now; dropping the staging directory
        // after the call keeps the source alive for exactly as long as it needs it.
        drop(staged);
        result.map_err(error_string)
    })
    .await
}

/// Writes one parameter gesture through CommandBus and a revision fence.
#[tauri::command]
pub async fn set_plugin_editor_parameter(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<DesktopRuntime>>,
    instance_id: float_core::InstanceId,
    param_id: String,
    value: f64,
    base_revision: u64,
) -> Result<crate::facade::PluginEditorState, String> {
    crate::plugin_editors::authorize(window.label(), instance_id)?;
    let facade = state.facade.clone();
    run_service_call("set_plugin_editor_parameter", move || {
        facade.set_plugin_editor_parameter(instance_id, param_id, value, base_revision)
    })
    .await
}

/// List, save or recall a setting for this editor only, without accepting paths.
#[tauri::command]
pub async fn plugin_editor_setting(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    state: State<'_, Arc<DesktopRuntime>>,
    instance_id: float_core::InstanceId,
    base_revision: u64,
    request: serde_json::Value,
) -> Result<serde_json::Value, String> {
    crate::plugin_editors::authorize(window.label(), instance_id)?;
    let facade = state.facade.clone();
    let dir = crate::config_dir_for_app(&app)?;
    run_service_call("plugin_editor_setting", move || {
        let catalog = app
            .state::<crate::plugin_catalog::PluginCatalogManager>()
            .snapshot();
        crate::agent_plugin_presets::editor::execute(
            &facade,
            &catalog.plugins,
            &dir,
            instance_id,
            base_revision,
            request,
        )
    })
    .await
}

/// Toggles the processor owned by this editor using the normal edit history.
#[tauri::command]
pub async fn set_plugin_editor_enabled(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<DesktopRuntime>>,
    instance_id: float_core::InstanceId,
    enabled: bool,
    base_revision: u64,
) -> Result<crate::facade::PluginEditorState, String> {
    crate::plugin_editors::authorize(window.label(), instance_id)?;
    let facade = state.facade.clone();
    run_service_call("set_plugin_editor_enabled", move || {
        facade.set_plugin_editor_enabled(instance_id, enabled, base_revision)
    })
    .await
}

/// Applies an instance-scoped preset atomically with a revision fence.
#[tauri::command]
pub async fn set_plugin_editor_parameters(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<DesktopRuntime>>,
    instance_id: float_core::InstanceId,
    parameters: std::collections::BTreeMap<String, f64>,
    base_revision: u64,
) -> Result<crate::facade::PluginEditorState, String> {
    crate::plugin_editors::authorize(window.label(), instance_id)?;
    let facade = state.facade.clone();
    run_service_call("set_plugin_editor_parameters", move || {
        facade.set_plugin_editor_parameters(instance_id, parameters, base_revision)
    })
    .await
}

/// Connects and controls an external ACP agent from the trusted Partner screen.
#[tauri::command]
pub async fn acp_request(
    state: State<'_, Arc<DesktopRuntime>>,
    request: crate::acp::Request,
) -> Result<serde_json::Value, String> {
    state.acp.request(request, state.facade.clone()).await
}
