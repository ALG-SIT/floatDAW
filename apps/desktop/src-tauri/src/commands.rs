use float_core::{ActionId, ActionSource, Batch, ClipId, MediaId, TrackId, TrackParam};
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
use crate::facade::{
    DesktopSemanticSummary, DesktopStateView, HistoryMoveView, MediaResolutionAction,
    TransportAction,
};

const EVENT_NAME: &str = "float://event";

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
    Ok(state.state())
}

/// Selects a project for the startup worker. The native picker is used only when no path is supplied.
#[tauri::command]
pub async fn choose_startup_project(
    app: tauri::AppHandle,
    state: State<'_, std::sync::Arc<crate::LaunchDocument>>,
    kind: String,
    path: Option<String>,
) -> Result<(), String> {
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
            crate::StartupProjectKind::Open => app
                .dialog()
                .file()
                .set_title("Open Float DAW Project")
                .add_filter("Float DAW Project", &["floatproj"])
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
    let mut settings = crate::settings::load_settings(&settings_path)?;
    settings
        .recent_projects
        .retain(|entry| entry.path.to_string_lossy() != path);
    crate::settings::save_settings(&settings_path, &settings)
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
            float_tools::create_project_from_template(&config, &template_id, &destination, &version)
                .map(|_| ())
                .map_err(error_string)
        })
    })
    .await
    .map_err(|_| "template creation could not finish".to_owned())?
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
    name: String,
    description: String,
) -> Result<float_tools::ProjectTemplateEntry, String> {
    save_template_snapshot(
        &state,
        &crate::config_dir_for_app(&app)?,
        &name,
        &description,
    )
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
    runtime.facade.save_project().map_err(error_string)?;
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

#[tauri::command]
pub async fn approve_http_grant(
    state: State<'_, Arc<DesktopRuntime>>,
    label: String,
) -> Result<ApprovedHttpGrant, String> {
    let (grant, token) = state.http_auth.issue_named_connection_token(label);
    Ok(ApprovedHttpGrant { grant, token })
}

#[tauri::command]
pub async fn list_http_grants(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<Vec<HttpGrant>, String> {
    Ok(state.http_auth.grants())
}

#[tauri::command]
pub async fn revoke_http_grant(
    state: State<'_, Arc<DesktopRuntime>>,
    grant_id: String,
) -> Result<bool, String> {
    Ok(state.http_auth.revoke_grant(&grant_id))
}

#[tauri::command]
pub async fn apply_batch(
    state: State<'_, Arc<DesktopRuntime>>,
    batch: Batch,
    source: Option<ActionSource>,
    action_id: Option<String>,
    base_revision: Option<u64>,
) -> Result<CommitView, String> {
    state
        .facade
        .apply_batch_with_metadata(
            batch,
            source.unwrap_or(ActionSource::Ui),
            action_id.map(ActionId::new),
            base_revision,
        )
        .map_err(error_string)
}

#[tauri::command]
pub async fn apply_internal_arrangement_batch(
    state: State<'_, Arc<DesktopRuntime>>,
    batch: Batch,
) -> Result<CommitView, String> {
    state
        .facade
        .apply_internal_arrangement_batch(batch)
        .map_err(error_string)
}

/// Updates only the active graph's track target atomics.
#[tauri::command]
pub async fn preview_track_param(
    state: State<'_, Arc<DesktopRuntime>>,
    track: TrackId,
    value: TrackParam,
) -> Result<(), String> {
    match state
        .facade
        .preview_track_param(track, value)
        .map_err(error_string)?
    {
        true => Ok(()),
        false => Err("track parameter is not previewable in the active graph".to_owned()),
    }
}

#[tauri::command]
pub async fn query_state(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<DesktopStateView, String> {
    state.facade.query_state().map_err(error_string)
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
pub async fn reinstantiate_plugins(state: State<'_, Arc<DesktopRuntime>>) -> Result<u64, String> {
    state.facade.reinstantiate_plugins().map_err(error_string)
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
    state
        .facade
        .import_media_path(&path)
        .map(Some)
        .map_err(error_string)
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
pub async fn import_media_to_track(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
    path: String,
    track_id: TrackId,
    start_sample: i64,
    job_id: String,
) -> Result<String, String> {
    let path = std::path::PathBuf::from(path);
    state
        .facade
        .import_media_to_track(state.sink_with(app), &path, track_id, start_sample, job_id)
        .map_err(error_string)
}

#[tauri::command]
pub async fn import_media_new_track(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
    path: String,
    start_sample: i64,
    job_id: String,
) -> Result<String, String> {
    let path = std::path::PathBuf::from(path);
    state
        .facade
        .import_media_new_track(state.sink_with(app), &path, start_sample, job_id)
        .map_err(error_string)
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
    state
        .facade
        .create_midi_clip(track_id, clip_id, start_sample, bars)
        .map_err(error_string)
}

#[tauri::command]
pub async fn save_project(state: State<'_, Arc<DesktopRuntime>>) -> Result<u64, String> {
    state.facade.save_project().map_err(error_string)
}

/// v3 §10.2 Phase 1: applies one non-relink missing-file resolver decision.
#[tauri::command]
pub async fn resolve_missing_media(
    state: State<'_, Arc<DesktopRuntime>>,
    media_id: MediaId,
    action: MediaResolutionAction,
) -> Result<CommitView, String> {
    state
        .facade
        .resolve_missing_media(media_id, action)
        .map_err(error_string)
}

/// v3 §10.2 Phase 1: native file dialog → hash-verified relink of one original.
#[tauri::command]
pub async fn relink_missing_media(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
    media_id: MediaId,
) -> Result<Option<CommitView>, String> {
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
    state
        .facade
        .resolve_missing_media(media_id, MediaResolutionAction::Relink { path })
        .map(Some)
        .map_err(error_string)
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
    let bytes = state
        .facade
        .query_peaks(media_id, channel, start_frame, end_frame, bins)
        .map_err(error_string)?;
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
    state
        .facade
        .query_peaks_with_coverage(media_id, channel, start_frame, end_frame, bins)
        .map_err(error_string)
}

#[tauri::command]
pub async fn query_track_meters(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<Vec<crate::facade::TrackMeterView>, String> {
    state.facade.query_track_meters().map_err(error_string)
}

#[tauri::command]
pub async fn query_master_meter(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<crate::facade::MasterMeterView, String> {
    state.facade.query_master_meter().map_err(error_string)
}

#[tauri::command]
pub async fn query_gain_reduction_meters(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<Vec<crate::facade::GainReductionView>, String> {
    state
        .facade
        .query_gain_reduction_meters()
        .map_err(error_string)
}

#[tauri::command]
pub async fn query_master_spectrum(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<crate::facade::MasterSpectrumView, String> {
    state.facade.query_master_spectrum().map_err(error_string)
}

#[tauri::command]
pub async fn transport_control(
    state: State<'_, Arc<DesktopRuntime>>,
    action: TransportAction,
) -> Result<TransportStateView, String> {
    let started = std::time::Instant::now();
    let result = state.facade.transport_control(action).map_err(error_string);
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
    state.facade.list_drafts().map_err(error_string)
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
    state
        .facade
        .edit_draft_plan(draft_id, enabled_command_indices, strength)
        .map_err(error_string)
}

#[tauri::command]
pub async fn propose_ai_batch(
    state: State<'_, Arc<DesktopRuntime>>,
    batch: Batch,
) -> Result<ProposalResult, String> {
    state
        .facade
        .propose_ai_batch(batch)
        .map_err(|error| proposal_error_string(&error))
}

#[tauri::command]
pub async fn retry_draft(
    state: State<'_, Arc<DesktopRuntime>>,
    draft_id: Uuid,
) -> Result<ProposalResult, String> {
    state.facade.retry_draft(draft_id).map_err(error_string)
}

#[tauri::command]
pub async fn cancel_draft(
    state: State<'_, Arc<DesktopRuntime>>,
    draft_id: Uuid,
) -> Result<RejectDraftResult, String> {
    state.facade.cancel_draft(draft_id).map_err(error_string)
}

#[tauri::command]
pub async fn semantic_summary(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<DesktopSemanticSummary, String> {
    state.facade.semantic_summary().map_err(error_string)
}

#[tauri::command]
pub async fn render_preview(
    state: State<'_, Arc<DesktopRuntime>>,
    range: SampleRange,
) -> Result<PreviewResult, String> {
    state.facade.render_preview(range).map_err(error_string)
}

#[tauri::command]
pub async fn compare_preview(
    state: State<'_, Arc<DesktopRuntime>>,
    draft_id: Uuid,
    range: Option<SampleRange>,
) -> Result<ComparePreviewResult, String> {
    state
        .facade
        .compare_preview(draft_id, range)
        .map_err(error_string)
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
    let bytes = state
        .facade
        .get_preview_audio(draft_id, target, range)
        .map_err(error_string)?;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
pub async fn clean_drafts(state: State<'_, Arc<DesktopRuntime>>) -> Result<usize, String> {
    state.facade.clean_drafts().map_err(error_string)
}

#[tauri::command]
pub async fn refine_draft(
    state: State<'_, Arc<DesktopRuntime>>,
    parent_draft_id: Uuid,
    routing: float_core::RefineRouting,
    batch_delta: Batch,
    rationale_ref: Option<String>,
) -> Result<ProposalResult, String> {
    state
        .facade
        .refine_draft(parent_draft_id, routing, batch_delta, rationale_ref)
        .map_err(error_string)
}

#[tauri::command]
pub async fn get_parameter_metadata(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<Vec<ParameterMetadata>, String> {
    state.facade.parameter_metadata().map_err(error_string)
}

#[tauri::command]
pub async fn adopt_draft(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
    draft_id: Uuid,
) -> Result<Option<CommitView>, String> {
    let destructive = state
        .facade
        .draft_requires_confirmation(draft_id)
        .map_err(error_string)?;
    let confirmed = !destructive
        || native_confirmation(
            &app,
            "Adopt destructive AI proposal?",
            "This proposal deletes tracks or clips. Review the proposal card before continuing.",
        );
    if !confirmed {
        return Ok(None);
    }
    state
        .facade
        .adopt_draft(draft_id, destructive)
        .map(Some)
        .map_err(error_string)
}

#[tauri::command]
pub async fn reject_draft(
    state: State<'_, Arc<DesktopRuntime>>,
    draft_id: Uuid,
) -> Result<RejectDraftResult, String> {
    state.facade.reject_draft(draft_id).map_err(error_string)
}

#[tauri::command]
pub async fn undo(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<Option<HistoryMoveView>, String> {
    match state.facade.undo(false) {
        Ok(result) => Ok(Some(result)),
        Err(error) if requires_confirmation(&error) => {
            if !native_confirmation(
                &app,
                "Undo destructive history entry?",
                "This undo affects a destructive edit.",
            ) {
                return Ok(None);
            }
            state.facade.undo(true).map(Some).map_err(error_string)
        }
        Err(error) => Err(error_string(error)),
    }
}

#[tauri::command]
pub async fn redo(
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<Option<HistoryMoveView>, String> {
    match state.facade.redo(false) {
        Ok(result) => Ok(Some(result)),
        Err(error) if requires_confirmation(&error) => {
            if !native_confirmation(
                &app,
                "Redo destructive history entry?",
                "This redo affects a destructive edit.",
            ) {
                return Ok(None);
            }
            state.facade.redo(true).map(Some).map_err(error_string)
        }
        Err(error) => Err(error_string(error)),
    }
}

#[tauri::command]
pub async fn confirm_destructive(
    state: State<'_, Arc<DesktopRuntime>>,
    batch: Batch,
    source: Option<ActionSource>,
    action_id: Option<String>,
    base_revision: Option<u64>,
) -> Result<Option<CommitView>, String> {
    state
        .facade
        .apply_confirmed_destructive_with_metadata(
            batch,
            true,
            source.unwrap_or(ActionSource::Ui),
            action_id.map(ActionId::new),
            base_revision,
        )
        .map(Some)
        .map_err(error_string)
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
    error.to_string().contains("requires explicit confirmation")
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
fn proposal_error_string(error: &crate::facade::DesktopError) -> String {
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
    state
        .facade
        .export_audio(state.sink_with(app), config)
        .map_err(error_string)
}

#[tauri::command]
pub async fn cancel_export(state: State<'_, Arc<DesktopRuntime>>) -> Result<bool, String> {
    state.facade.cancel_export().map_err(error_string)
}

#[tauri::command]
pub async fn consolidate_clips(
    state: State<'_, Arc<DesktopRuntime>>,
    clip_ids: Vec<ClipId>,
) -> Result<CommitView, String> {
    state
        .facade
        .consolidate_clips(clip_ids)
        .map_err(error_string)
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
) -> Result<float_engine::RecordingStatus, String> {
    state
        .facade
        .arm_recording(track, input_source, count_in_bars)
        .map_err(error_string)
}

#[tauri::command]
pub async fn start_recording(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<float_engine::RecordingStatus, String> {
    state.facade.start_recording().map_err(error_string)
}

#[tauri::command]
pub async fn stop_recording(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<float_engine::RecordingStatus, String> {
    state.facade.stop_recording().map_err(error_string)
}

/// Injects MIDI messages into an active automation recording.
#[tauri::command]
pub async fn inject_midi(
    state: State<'_, Arc<DesktopRuntime>>,
    events: Vec<float_engine::InjectedMidiEvent>,
) -> Result<usize, String> {
    state.facade.inject_midi(events).map_err(error_string)
}

pub const fn event_name() -> &'static str {
    EVENT_NAME
}

#[tauri::command]
pub async fn get_app_settings(
    app: tauri::AppHandle,
) -> Result<crate::settings::AppSettings, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    let path = config_dir.join("settings.json");
    crate::settings::load_settings(&path)
}

#[tauri::command]
pub async fn set_app_settings(
    app: tauri::AppHandle,
    mut settings: crate::settings::AppSettings,
    apply_audio: bool,
) -> Result<(), String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    let path = config_dir.join("settings.json");

    // Recent projects are owned by the startup lifecycle. Preserve them when an older UI
    // settings snapshot is saved so opening a project cannot be lost by a stale write.
    if let Ok(current) = crate::settings::load_settings(&path) {
        settings.recent_projects = current.recent_projects;
        settings.plugins = current.plugins;
    }

    if !apply_audio {
        return crate::settings::save_settings(&path, &settings);
    }

    if let Some(runtime) = app.try_state::<Arc<DesktopRuntime>>()
        && let Some(audio_host) = runtime.audio.lock().map_err(|e| e.to_string())?.as_ref()
    {
        let sample_rate = settings.audio.sample_rate.unwrap_or(44100);
        let buffer_size = settings.audio.buffer_size.unwrap_or(256);
        let device_id = settings.audio.output_device.clone();

        audio_host.reconfigure(device_id, sample_rate, buffer_size)?;
    }

    if let Some(runtime) = app.try_state::<Arc<DesktopRuntime>>() {
        let metronome_enabled = runtime
            .facade
            .query_state()
            .map(|s| s.transport.metronome_enabled)
            .unwrap_or(false);
        runtime
            .facade
            .set_metronome(metronome_enabled, settings.audio.metronome_volume)
            .map_err(|e| e.to_string())?;
    }

    crate::settings::save_settings(&path, &settings)
}

/// Returns the app-level plug-in catalog and scan status without a project runtime.
#[tauri::command]
pub async fn get_plugin_catalog(
    app: tauri::AppHandle,
    state: State<'_, crate::plugin_catalog::PluginCatalogManager>,
) -> Result<crate::plugin_catalog::PluginCatalogSnapshot, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    let settings = crate::settings::load_settings(&config_dir.join("settings.json"))?;
    state.restore_cache(&config_dir, &settings.plugins.disabled)?;
    Ok(state.snapshot())
}

/// Starts an isolated, non-RT plug-in discovery pass using saved app preferences.
#[tauri::command]
pub async fn start_plugin_scan(
    app: tauri::AppHandle,
    state: State<'_, crate::plugin_catalog::PluginCatalogManager>,
) -> Result<crate::plugin_catalog::PluginScanStatus, String> {
    let settings =
        crate::settings::load_settings(&crate::config_dir_for_app(&app)?.join("settings.json"))?;
    state.restore_cache(
        &crate::config_dir_for_app(&app)?,
        &settings.plugins.disabled,
    )?;
    state.start_scan(&settings.plugins)?;
    Ok(state.snapshot().status)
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
    let settings_path = config_dir.join("settings.json");
    let mut settings = crate::settings::load_settings(&settings_path)?;
    settings.plugins = preferences;
    state.apply_disabled(&settings.plugins.disabled)?;
    crate::settings::save_settings(&settings_path, &settings)
}

#[tauri::command]
pub async fn list_loop_library(
    app: tauri::AppHandle,
) -> Result<Vec<crate::settings::LoopEntry>, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    let settings = crate::settings::load_settings(&config_dir.join("settings.json"))?;
    Ok(crate::settings::index_loop_library(&settings))
}

#[tauri::command]
pub async fn add_loop_folder(
    app: tauri::AppHandle,
) -> Result<Vec<crate::settings::LoopEntry>, String> {
    let selected = app.dialog().file().blocking_pick_folder();
    let config_dir = crate::config_dir_for_app(&app)?;
    let path = config_dir.join("settings.json");
    let mut settings = crate::settings::load_settings(&path)?;
    if let Some(selected) = selected {
        let selected = selected.into_path().map_err(error_string)?;
        if !settings.library.loop_folders.contains(&selected) {
            settings.library.loop_folders.push(selected);
            crate::settings::save_settings(&path, &settings)?;
        }
    }
    Ok(crate::settings::index_loop_library(&settings))
}

#[tauri::command]
pub async fn remove_loop_folder(
    app: tauri::AppHandle,
    folder: String,
) -> Result<Vec<crate::settings::LoopEntry>, String> {
    let config_dir = crate::config_dir_for_app(&app)?;
    let path = config_dir.join("settings.json");
    let mut settings = crate::settings::load_settings(&path)?;
    settings
        .library
        .loop_folders
        .retain(|candidate| candidate.to_string_lossy() != folder);
    crate::settings::save_settings(&path, &settings)?;
    Ok(crate::settings::index_loop_library(&settings))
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
}

#[tauri::command]
pub async fn output_devices() -> Result<Vec<OutputDeviceView>, String> {
    use float_engine::AudioBackendAdapter;
    let mut backend = float_engine::CpalBackend::new();
    let devices = backend.enumerate_devices().map_err(|e| e.to_string())?;
    Ok(devices
        .into_iter()
        .map(|d| OutputDeviceView {
            id: d.id,
            name: d.name,
            is_default_output: d.is_default_output,
        })
        .collect())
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
pub async fn save_jev_secret(
    secrets: State<'_, crate::secrets::AiSecretManager>,
    secret: String,
    session_only: bool,
) -> Result<(), String> {
    if secret.trim().is_empty() {
        return Err("Secret key cannot be empty".to_owned());
    }
    secrets.save_jev_secret(&secret, session_only)
}

#[tauri::command]
pub async fn delete_jev_secret(
    secrets: State<'_, crate::secrets::AiSecretManager>,
) -> Result<(), String> {
    secrets.delete_jev_secret()
}

#[tauri::command]
pub async fn jev_secret_source(
    secrets: State<'_, crate::secrets::AiSecretManager>,
) -> Result<crate::secrets::CredentialSource, String> {
    Ok(secrets.jev_secret_source())
}

#[tauri::command]
pub async fn list_ai_models(
    provider_boundary: State<'_, std::sync::Arc<dyn crate::ai_provider::AiProvider>>,
    secrets: State<'_, crate::secrets::AiSecretManager>,
    provider: crate::ai_provider::AiProviderKind,
    endpoint: Option<String>,
    timeout_seconds: Option<u32>,
) -> Result<Vec<crate::ai_provider::AiModelInfo>, String> {
    let raw_secret = secrets.read_secret(&provider)?;
    let redacted = raw_secret.map(crate::secrets::RedactedSecret);
    let ep = endpoint.unwrap_or_default();
    let to = Duration::from_secs(
        timeout_seconds.unwrap_or(crate::ai_provider::DEFAULT_AI_TIMEOUT_SECONDS) as u64,
    );

    provider_boundary
        .list_models(&provider, &ep, redacted.as_ref(), to, false)
        .await
}

#[derive(serde::Serialize)]
pub struct ChatAiResult {
    /// Provider response.
    pub response: crate::ai_provider::AiResponse,
    pub draft_id: Option<uuid::Uuid>,
    pub base_revision: Option<u64>,
    /// Secret-free route provenance and context flags for diagnostics.
    pub route: crate::jev_router::RoutePlan,
}

pub(crate) struct UnregisterGuard<'a> {
    pub(crate) registry: &'a crate::ai_provider::AiRequestRegistry,
    pub(crate) request_id: &'a str,
    pub(crate) generation: u64,
}

impl Drop for UnregisterGuard<'_> {
    fn drop(&mut self) {
        self.registry.unregister(self.request_id, self.generation);
    }
}

fn finalize_ai_response<F>(
    mut response: crate::ai_provider::AiResponse,
    cancellation_token: &tokio_util::sync::CancellationToken,
    allow_proposal: bool,
    propose: F,
) -> Result<ChatAiResult, String>
where
    F: FnOnce(float_core::Batch) -> Result<ProposalResult, String>,
{
    let mut draft_id = None;
    let mut base_revision = None;

    if !allow_proposal {
        response.proposed_batch = None;
    }

    if let Some(ref batch_value) = response.proposed_batch {
        let mut batch = serde_json::from_value::<float_core::Batch>(batch_value.to_owned())
            .map_err(|error| format!("AI response contained an invalid batch schema: {error}"))?;
        if batch.label.is_empty() {
            batch.label = "AI Proposal".to_string();
        }
        // This is the proposal commit boundary: once this check passes, the
        // synchronous Tool API call either stores the draft or returns an error.
        if cancellation_token.is_cancelled() {
            return Err("AI request was cancelled by user".to_string());
        }
        let proposal = propose(batch)
            .map_err(|error| format!("Failed to propose batch generated by AI: {error}"))?;
        draft_id = Some(proposal.draft_id);
        base_revision = Some(proposal.base_revision);
    }

    Ok(ChatAiResult {
        response,
        draft_id,
        base_revision,
        route: crate::jev_router::RoutePlan::conservative(),
    })
}

fn build_ai_context(
    proj_state: &crate::facade::DesktopStateView,
    scope_track_id: Option<&str>,
    scope_clip_id: Option<&str>,
    route: &crate::jev_router::RoutePlan,
) -> String {
    let mut context_str = String::new();
    context_str.push_str("=== DAW Project Snapshot ===\n");
    if route.project_summary {
        context_str.push_str(&format!("Sample Rate: {} Hz\n", proj_state.sample_rate));
        context_str.push_str(&format!("Tempo: {} BPM\n", proj_state.tempo_bpm));
        context_str.push_str(&format!("Total Tracks: {}\n", proj_state.tracks.len()));
        context_str.push_str(&format!(
            "Selected track: {}\n",
            scope_track_id.unwrap_or("none")
        ));
        context_str.push_str(&format!(
            "Selected clip: {}\n\n",
            scope_clip_id.unwrap_or("none")
        ));
    }

    if route.selection_detail || route.timeline_structure {
        for track in &proj_state.tracks {
            let is_target = scope_track_id
                .is_some_and(|id| id == track.track_id.as_uuid().to_string().as_str());
            let has_target_clip = track.clips.iter().any(|clip| {
                scope_clip_id.is_some_and(|id| id == clip.clip_id.as_uuid().to_string().as_str())
            });
            if !route.timeline_structure && !is_target && !has_target_clip {
                continue;
            }
            let target_indicator = if is_target { " [TARGET SCOPE]" } else { "" };
            context_str.push_str(&format!(
            "- Track: \"{}\" (Id: {}, Kind: {:?}){} (Gain: {:.1} dB, Pan: {:.2}, Mute: {}, Solo: {})\n",
            track.name,
            track.track_id.as_uuid(),
            track.kind,
            target_indicator,
            track.gain_db.get(),
            track.pan,
            track.mute,
            track.solo
        ));

            for (idx, fx) in track.effects.iter().enumerate() {
                context_str.push_str(&format!(
                    "  * FX slot {}: \"{}\" (Active: {})\n",
                    idx,
                    fx.plugin_id().id,
                    fx.enabled()
                ));
            }

            for clip in &track.clips {
                let is_clip_target = scope_clip_id
                    .is_some_and(|id| id == clip.clip_id.as_uuid().to_string().as_str());
                let clip_target_indicator = if is_clip_target {
                    " [TARGET CLIP SCOPE]"
                } else {
                    ""
                };
                let (clip_type, detail_str) = match &clip.content {
                    float_core::ClipContent::Audio(_) => ("Audio", "".to_string()),
                    float_core::ClipContent::Midi(midi) => {
                        ("MIDI", format!("Notes: {}", midi.notes.len()))
                    }
                };
                let placement_str = match &clip.placement {
                    float_core::ClipPlacement::Musical { start } => {
                        format!("Start: {} ticks", start.get())
                    }
                    float_core::ClipPlacement::Absolute { start } => {
                        format!("Start: {} samples", start.get())
                    }
                };
                let extent_str = match &clip.extent {
                    float_core::ClipExtent::Musical { len } => {
                        format!("Length: {} ticks", len.get())
                    }
                    float_core::ClipExtent::Samples { len } => format!("Length: {} samples", len),
                };
                let detail_part = if detail_str.is_empty() {
                    "".to_string()
                } else {
                    format!(", {}", detail_str)
                };
                context_str.push_str(&format!(
                    "  * Clip [{}] (Id: {}, {} / {}{}){}\n",
                    clip_type,
                    clip.clip_id.as_uuid(),
                    placement_str,
                    extent_str,
                    detail_part,
                    clip_target_indicator
                ));
            }
        }
    }

    // Without this section the model has to invent `plugin_id` values, and every
    // effect request fails validation with "plug-in id must use builtin:, clap:,
    // vst3:, or au: prefix".
    if route.plugin_catalog {
        context_str.push_str("\n=== Available Plug-ins ===\n");
        context_str.push_str(
            "Use these exact plugin_id values. A plugin_id is always backend-qualified \
         with a builtin:, clap:, vst3:, or au: prefix; never invent one.\n",
        );
        for descriptor in float_plugin::PluginBackend::scan(&float_plugin::BuiltInBackend, &[]) {
            context_str.push_str(&format!(
                "- plugin_id=\"{}\", name=\"{}\", role={:?}\n",
                descriptor.plugin_id.qualified(),
                descriptor.name,
                descriptor.capability
            ));
        }
    }

    if route.action_catalog {
        context_str.push_str("\n=== Action Registry ===\n");
        context_str.push_str(
            "For each proposed command, copy `command_kind` exactly into its `kind` field.\n",
        );
        let registry = float_core::action_registry();
        for action in registry {
            let command_kind = serde_json::to_value(action.command_kind)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_else(|| "unsupported".to_owned());
            context_str.push_str(&format!(
                "- Action: id={}, command_kind={}, label=\"{}\", scope={:?}, risk={:?}\n",
                action.id.as_str(),
                command_kind,
                action.label,
                action.scope,
                action.risk
            ));
        }
    }
    context_str.push_str("============================\n");
    context_str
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
    route: crate::jev_router::RoutePlan,
    on_text_delta: Option<crate::ai_provider::TextDeltaCallback>,
    timeout_seconds: Option<u32>,
    scope_track_id: Option<String>,
    scope_clip_id: Option<String>,
) -> Result<ChatAiResult, String> {
    let redacted = raw_secret.map(crate::secrets::RedactedSecret);
    let ep = endpoint.unwrap_or_default();
    let to = Duration::from_secs(
        timeout_seconds.unwrap_or(crate::ai_provider::DEFAULT_AI_TIMEOUT_SECONDS) as u64,
    );

    let project_opt = facade.query_state();
    let context_str = match project_opt {
        Ok(proj_state) => build_ai_context(
            &proj_state,
            scope_track_id.as_deref(),
            scope_clip_id.as_deref(),
            &route,
        ),
        Err(_) => {
            let mut s = String::new();
            s.push_str("=== DAW Project Snapshot ===\n");
            s.push_str("No active project loaded.\n");
            s.push_str("============================\n");
            s
        }
    };

    let mut full_instruction = match route.mode {
        crate::jev_router::ResponseMode::ProposeProjectEdit => "Explain the intended edit briefly, then use propose_commands to return a valid editable command proposal. Populate every required schema field. For each newly created track, clip, note, marker, or other object, generate and include a valid UUID string in its required id field.".to_owned(),
        crate::jev_router::ResponseMode::AskClarifyingQuestion => "Ask one concise clarifying question. Do not propose or apply a project edit.".to_owned(),
        crate::jev_router::ResponseMode::AnswerOnly => "Answer conversationally using your general knowledge. Project context is intentionally not supplied. Do not propose or apply a project edit.".to_owned(),
        crate::jev_router::ResponseMode::AnswerWithProjectContext => "Answer conversationally using the supplied project context and your general knowledge. Do not propose or apply a project edit.".to_owned(),
    };
    full_instruction.push_str("\n\n");
    full_instruction.push_str(&context_str);

    let schema = route
        .allows_proposal()
        .then(|| serde_json::to_value(schemars::schema_for!(float_core::Batch)).unwrap());

    let provider_fut = provider_boundary.chat(
        &provider,
        &ep,
        &model,
        redacted.as_ref(),
        &messages,
        Some(&full_instruction),
        schema,
        on_text_delta,
        to,
        false,
    );

    let chat_res = tokio::select! {
        res = provider_fut => res,
        _ = cancellation_token.cancelled() => {
            return Err("AI request was cancelled by user".to_string());
        }
    };

    let mut result = finalize_ai_response(
        chat_res?,
        &cancellation_token,
        route.allows_proposal(),
        |batch| {
            facade
                .propose_ai_batch(batch)
                .map_err(|error| proposal_error_string(&error))
        },
    )?;
    result.route = route;
    Ok(result)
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
    let settings_path = config_dir.join("settings.json");
    let settings = crate::settings::load_settings(&settings_path)?;
    if provider == crate::ai_provider::AiProviderKind::Gemini {
        crate::settings::verify_cloud_consent_from_path(&settings_path)?;
    }

    if model.trim().is_empty() {
        return Err("Model ID must be provided".to_string());
    }

    let raw_secret = secrets.read_secret(&provider)?;
    let provider_secret = raw_secret.clone().map(crate::secrets::RedactedSecret);
    let jev_secret = if settings.ai.jev_enabled && settings.ai.jev_cloud_consent {
        secrets
            .read_jev_secret()?
            .map(crate::secrets::RedactedSecret)
    } else {
        None
    };
    let project = state.facade.query_state().ok();
    let prompt = messages
        .iter()
        .rev()
        .find(|message| message.role == "user")
        .map(|message| message.content.as_str())
        .unwrap_or_default();
    let ep = endpoint.clone().unwrap_or_default();
    let timeout = Duration::from_secs(
        timeout_seconds.unwrap_or(crate::ai_provider::DEFAULT_AI_TIMEOUT_SECONDS) as u64,
    );
    let (generation, cancellation_token) = registry.register(request_id.clone());
    let _guard = UnregisterGuard {
        registry: &registry,
        request_id: &request_id,
        generation,
    };
    let _ = app.emit(
        "float://ai-progress",
        serde_json::json!({ "request_id": request_id, "stage": "routing" }),
    );
    let route = tokio::select! {
        route = crate::jev_router::route_prompt(
            prompt,
            project.is_some(),
            scope_track_id.is_some(),
            scope_clip_id.is_some(),
            jev_secret
                .as_ref()
                .map(|secret| crate::jev_router::JevConfig {
                    endpoint: &settings.ai.jev_endpoint,
                    model: &settings.ai.jev_model,
                    secret,
                }),
            &**provider_boundary,
            &provider,
            &ep,
            &model,
            provider_secret.as_ref(),
            timeout,
        ) => route,
        _ = cancellation_token.cancelled() => {
            return Err("AI request was cancelled by user".to_owned());
        }
    };
    let stream_request_id = request_id.clone();
    let stream_app = app.clone();
    let on_text_delta: crate::ai_provider::TextDeltaCallback = Arc::new(move |delta| {
        let _ = stream_app.emit(
            "float://ai-text-delta",
            serde_json::json!({ "request_id": stream_request_id, "delta": delta }),
        );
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
        route,
        Some(on_text_delta),
        timeout_seconds,
        scope_track_id,
        scope_clip_id,
    )
    .await
}

#[tauri::command]
pub async fn test_ai_provider(
    app: tauri::AppHandle,
    provider_boundary: State<'_, std::sync::Arc<dyn crate::ai_provider::AiProvider>>,
    secrets: State<'_, crate::secrets::AiSecretManager>,
    provider: crate::ai_provider::AiProviderKind,
    endpoint: Option<String>,
    model: Option<String>,
    timeout_seconds: Option<u32>,
) -> Result<String, String> {
    if provider == crate::ai_provider::AiProviderKind::Gemini {
        let config_dir = crate::config_dir_for_app(&app)?;
        let settings_path = config_dir.join("settings.json");
        crate::settings::verify_cloud_consent_from_path(&settings_path)?;
    }

    let raw_secret = secrets.read_secret(&provider)?;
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
pub async fn mcp_endpoint_info(
    state: State<'_, Arc<DesktopRuntime>>,
) -> Result<McpEndpointInfo, String> {
    let http = state.http.lock().map_err(|e| e.to_string())?;
    let address = http.as_ref().and_then(|h| h.address());
    let url = address.map(|addr| format!("http://{}/mcp", addr));

    let executable_path = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().to_string());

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
    use crate::facade::{BackendStatusView, DesktopStateView, MusicalPositionView, TransportView};
    use float_core::{
        BeatTick, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Db, SampleTime,
        StretchMode, TrackId, TrackKind,
    };
    use float_engine::RecordingStatus;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use uuid::Uuid;

    #[test]
    fn cancelled_response_never_reaches_the_proposal_sink() {
        let token = tokio_util::sync::CancellationToken::new();
        token.cancel();
        let sink_called = Arc::new(AtomicBool::new(false));
        let sink_called_in_closure = Arc::clone(&sink_called);
        let response = crate::ai_provider::AiResponse {
            text: "late response".to_string(),
            proposed_batch: Some(serde_json::json!({
                "label": "Late AI proposal",
                "commands": [{
                    "kind": "add_track",
                    "payload": {
                        "id": Uuid::new_v4(),
                        "kind": "audio",
                        "name": "Must not be proposed"
                    }
                }]
            })),
        };

        let result = finalize_ai_response(response, &token, true, move |_| {
            sink_called_in_closure.store(true, Ordering::SeqCst);
            panic!("a cancelled response reached the proposal sink")
        });

        match result {
            Err(error) => assert!(error.contains("cancelled")),
            Ok(_) => panic!("a cancelled response unexpectedly produced a proposal result"),
        }
        assert!(!sink_called.load(Ordering::SeqCst));
    }

    #[test]
    fn non_proposal_route_discards_unexpected_provider_batch() {
        let token = tokio_util::sync::CancellationToken::new();
        let sink_called = Arc::new(AtomicBool::new(false));
        let sink_called_in_closure = Arc::clone(&sink_called);
        let response = crate::ai_provider::AiResponse {
            text: "ordinary answer".to_owned(),
            proposed_batch: Some(serde_json::json!({ "label": "unexpected", "commands": [] })),
        };

        let result = finalize_ai_response(response, &token, false, move |_| {
            sink_called_in_closure.store(true, Ordering::SeqCst);
            panic!("an answer-only route reached the proposal sink")
        })
        .unwrap();

        assert!(!sink_called.load(Ordering::SeqCst));
        assert!(result.response.proposed_batch.is_none());
        assert!(result.draft_id.is_none());
    }

    #[test]
    fn test_build_ai_context_integrity() {
        let track_uuid = Uuid::new_v4();
        let clip_uuid = Uuid::new_v4();
        let media_uuid = Uuid::new_v4();

        let proj_state = DesktopStateView {
            project_path: std::path::PathBuf::from("/test/project"),
            load_notice: None,
            revision: 0,
            has_unsaved_changes: false,
            sample_rate: 44100,
            tempo_bpm: 120.0,
            tempo_changes: vec![],
            meter_segments: vec![],
            tracks: vec![float_tools::TrackDetail {
                track_id: TrackId::from_uuid(track_uuid),
                name: "Test Track".to_string(),
                kind: TrackKind::Audio,
                gain_db: Db::new(0.0).unwrap(),
                pan: 0.0,
                mute: false,
                solo: false,
                effects: vec![],
                plugin_health: vec![],
                automation: vec![],
                clips: vec![float_tools::ClipDetail {
                    clip_id: ClipId::from_uuid(clip_uuid),
                    placement: ClipPlacement::Musical {
                        start: BeatTick::ZERO,
                    },
                    extent: ClipExtent::Musical {
                        len: BeatTick::new(960).unwrap(),
                    },
                    content: ClipContent::Audio(float_core::AudioClipContent {
                        media_id: float_core::MediaId::from_uuid(media_uuid),
                        source_start: SampleTime::ZERO,
                        source_len: 48000,
                        stretch: StretchMode::None,
                        pitch_semitones: 0.0,
                        looped: false,
                    }),
                    fades: ClipFades::default(),
                    gain_db: Db::new(0.0).unwrap(),
                }],
            }],
            sends: vec![],
            markers: vec![],
            history: vec![],
            prior_history: vec![],
            prior_history_truncated: false,
            can_undo: false,
            can_redo: false,
            transport: TransportView {
                playing: false,
                position_sample: 0,
                musical: MusicalPositionView {
                    bar: 1,
                    beat: 1,
                    tick: 0,
                },
                loop_enabled: false,
                loop_start: 0,
                loop_end: 0,
                note_chase_enabled: false,
                metronome_enabled: false,
                metronome_volume: 0.0,
            },
            backend: BackendStatusView::default(),
            media_issues: vec![],
            recording: RecordingStatus::default(),
        };

        let context = build_ai_context(
            &proj_state,
            Some(&track_uuid.to_string()),
            Some(&clip_uuid.to_string()),
            &crate::jev_router::RoutePlan {
                mode: crate::jev_router::ResponseMode::ProposeProjectEdit,
                project_summary: true,
                selection_detail: true,
                timeline_structure: true,
                plugin_catalog: true,
                action_catalog: true,
                command_schema: true,
                source: crate::jev_router::RouteSource::Deterministic,
                reason: "test".to_owned(),
                confidence: None,
            },
        );

        // Verify IDs and registries are present
        assert!(context.contains("Test Track"));
        assert!(context.contains(&track_uuid.to_string()));
        assert!(context.contains(&clip_uuid.to_string()));
        assert!(context.contains("Action Registry"));
        assert!(!context.contains("/test/project"));
        assert!(!context.contains(&media_uuid.to_string()));

        // Verify action fields
        assert!(context.contains("add_track"));
        assert!(context.contains("risk="));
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
    let facade = state.facade.clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::plugin_editors::open(&app, &facade, instance_id)
    })
    .await
    .map_err(|_| "plugin editor task failed".to_owned())?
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

/// Reads one coherent instance-scoped editor snapshot.
#[tauri::command]
pub async fn get_plugin_editor_state(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<DesktopRuntime>>,
    instance_id: float_core::InstanceId,
) -> Result<crate::facade::PluginEditorState, String> {
    crate::plugin_editors::authorize(window.label(), instance_id)?;
    state.facade.plugin_editor_state(instance_id)
}

/// Reads live levels, gain reduction and analyzer data for the editor's own instance.
#[tauri::command]
pub async fn get_plugin_editor_meters(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<DesktopRuntime>>,
    instance_id: float_core::InstanceId,
) -> Result<crate::facade::PluginEditorMeters, String> {
    crate::plugin_editors::authorize(window.label(), instance_id)?;
    state.facade.plugin_editor_meters(instance_id)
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
    state
        .facade
        .preview_plugin_editor_parameter(instance_id, param_id, value)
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
    state
        .facade
        .trigger_instrument_note(instance_id, note, velocity)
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
    let assignments = [(slot, std::path::PathBuf::from(path))];
    state
        .facade
        .load_instrument_media(instance_id, &assignments, "Load sample")
        .map_err(error_string)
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
    state
        .facade
        .clear_instrument_media(instance_id, slot, "Clear sample")
        .map_err(error_string)
}

/// Loads the bundled CC0 drum kit into a built-in drum instrument.
#[tauri::command]
pub async fn load_factory_drum_kit(
    window: tauri::WebviewWindow,
    state: State<'_, Arc<DesktopRuntime>>,
    instance_id: float_core::InstanceId,
) -> Result<CommitView, String> {
    crate::plugin_editors::authorize(window.label(), instance_id)?;
    let staged = crate::factory_kit::stage_drum_kit().map_err(error_string)?;
    let result =
        state
            .facade
            .load_instrument_media(instance_id, staged.assignments(), "Load factory kit");
    // The importer has copied every file by now; dropping the staging directory
    // after the call keeps the sources alive for exactly as long as it needs them.
    drop(staged);
    result.map_err(error_string)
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
    let staged = crate::factory_instruments::stage_factory_instrument(&instrument_id)
        .map_err(error_string)?;
    let result = state.facade.load_instrument_zones(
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
    state
        .facade
        .set_plugin_editor_parameter(instance_id, param_id, value, base_revision)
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
    state
        .facade
        .set_plugin_editor_parameters(instance_id, parameters, base_revision)
}
