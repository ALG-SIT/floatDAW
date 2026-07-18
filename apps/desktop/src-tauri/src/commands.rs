use float_core::{ActionId, ActionSource, Batch, ClipId, MediaId, TrackId, TrackParam};
use float_tools::{
    CommitView, ComparePreviewResult, DraftView, HttpGrant, ParameterMetadata, PreviewResult,
    ProposalResult, RejectDraftResult, SampleRange, TransportStateView,
};
use serde::Serialize;
use tauri::{Manager, State};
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
        if app.try_state::<DesktopRuntime>().is_some() {
            return Ok(());
        }
        // A synchronous command runs on Tauri's main thread. Yielding here is
        // essential: the native folder picker also needs that thread to deliver
        // its completion callback during startup.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Err("desktop runtime did not become ready before timeout".to_owned())
}

#[tauri::command]
pub async fn approve_http_grant(
    state: State<'_, DesktopRuntime>,
    label: String,
) -> Result<ApprovedHttpGrant, String> {
    let (grant, token) = state.http_auth.issue_named_connection_token(label);
    Ok(ApprovedHttpGrant { grant, token })
}

#[tauri::command]
pub async fn list_http_grants(state: State<'_, DesktopRuntime>) -> Result<Vec<HttpGrant>, String> {
    Ok(state.http_auth.grants())
}

#[tauri::command]
pub async fn revoke_http_grant(
    state: State<'_, DesktopRuntime>,
    grant_id: String,
) -> Result<bool, String> {
    Ok(state.http_auth.revoke_grant(&grant_id))
}

#[tauri::command]
pub async fn apply_batch(
    state: State<'_, DesktopRuntime>,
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
    state: State<'_, DesktopRuntime>,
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
    state: State<'_, DesktopRuntime>,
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
pub async fn query_state(state: State<'_, DesktopRuntime>) -> Result<DesktopStateView, String> {
    state.facade.query_state().map_err(error_string)
}

#[tauri::command]
pub async fn reinstantiate_plugins(state: State<'_, DesktopRuntime>) -> Result<u64, String> {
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
    state: State<'_, DesktopRuntime>,
) -> Result<Option<CommitView>, String> {
    let selected = app
        .dialog()
        .file()
        .add_filter("WAV audio", &["wav", "wave"])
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
        .add_filter("WAV audio", &["wav", "wave"])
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
    state: State<'_, DesktopRuntime>,
    path: String,
    track_id: TrackId,
    start_sample: i64,
    job_id: String,
) -> Result<String, String> {
    let path = std::path::PathBuf::from(path);
    state
        .facade
        .import_media_to_track(app, &path, track_id, start_sample, job_id)
        .map_err(error_string)
}

#[tauri::command]
pub async fn import_media_new_track(
    app: tauri::AppHandle,
    state: State<'_, DesktopRuntime>,
    path: String,
    start_sample: i64,
    job_id: String,
) -> Result<String, String> {
    let path = std::path::PathBuf::from(path);
    state
        .facade
        .import_media_new_track(app, &path, start_sample, job_id)
        .map_err(error_string)
}

#[tauri::command]
pub async fn cancel_import(state: State<'_, DesktopRuntime>, job_id: String) -> Result<(), String> {
    state.facade.cancel_import(&job_id);
    Ok(())
}

#[tauri::command]
pub async fn create_midi_clip(
    state: State<'_, DesktopRuntime>,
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
pub async fn save_project(state: State<'_, DesktopRuntime>) -> Result<u64, String> {
    state.facade.save_project().map_err(error_string)
}

/// v3 §10.2 Phase 1: applies one non-relink missing-file resolver decision.
#[tauri::command]
pub async fn resolve_missing_media(
    state: State<'_, DesktopRuntime>,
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
    state: State<'_, DesktopRuntime>,
    media_id: MediaId,
) -> Result<Option<CommitView>, String> {
    let selected = app
        .dialog()
        .file()
        .add_filter("WAV audio", &["wav", "wave"])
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
    state: State<'_, DesktopRuntime>,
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
    state: State<'_, DesktopRuntime>,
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
    state: State<'_, DesktopRuntime>,
) -> Result<Vec<crate::facade::TrackMeterView>, String> {
    state.facade.query_track_meters().map_err(error_string)
}

#[tauri::command]
pub async fn query_master_meter(
    state: State<'_, DesktopRuntime>,
) -> Result<crate::facade::MasterMeterView, String> {
    state.facade.query_master_meter().map_err(error_string)
}

#[tauri::command]
pub async fn query_gain_reduction_meters(
    state: State<'_, DesktopRuntime>,
) -> Result<Vec<crate::facade::GainReductionView>, String> {
    state
        .facade
        .query_gain_reduction_meters()
        .map_err(error_string)
}

#[tauri::command]
pub async fn query_master_spectrum(
    state: State<'_, DesktopRuntime>,
) -> Result<crate::facade::MasterSpectrumView, String> {
    state.facade.query_master_spectrum().map_err(error_string)
}

#[tauri::command]
pub async fn transport_control(
    state: State<'_, DesktopRuntime>,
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
pub async fn list_drafts(state: State<'_, DesktopRuntime>) -> Result<Vec<DraftView>, String> {
    state.facade.list_drafts().map_err(error_string)
}

#[tauri::command]
pub async fn list_action_registry(
    state: State<'_, DesktopRuntime>,
) -> Result<Vec<float_core::ActionDefinition>, String> {
    Ok(state.facade.action_registry())
}

#[tauri::command]
pub async fn edit_draft_plan(
    state: State<'_, DesktopRuntime>,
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
    state: State<'_, DesktopRuntime>,
    batch: Batch,
) -> Result<ProposalResult, String> {
    state.facade.propose_ai_batch(batch).map_err(error_string)
}

#[tauri::command]
pub async fn retry_draft(
    state: State<'_, DesktopRuntime>,
    draft_id: Uuid,
) -> Result<ProposalResult, String> {
    state.facade.retry_draft(draft_id).map_err(error_string)
}

#[tauri::command]
pub async fn cancel_draft(
    state: State<'_, DesktopRuntime>,
    draft_id: Uuid,
) -> Result<RejectDraftResult, String> {
    state.facade.cancel_draft(draft_id).map_err(error_string)
}

#[tauri::command]
pub async fn semantic_summary(
    state: State<'_, DesktopRuntime>,
) -> Result<DesktopSemanticSummary, String> {
    state.facade.semantic_summary().map_err(error_string)
}

#[tauri::command]
pub async fn render_preview(
    state: State<'_, DesktopRuntime>,
    range: SampleRange,
) -> Result<PreviewResult, String> {
    state.facade.render_preview(range).map_err(error_string)
}

#[tauri::command]
pub async fn compare_preview(
    state: State<'_, DesktopRuntime>,
    draft_id: Uuid,
    range: SampleRange,
) -> Result<ComparePreviewResult, String> {
    state
        .facade
        .compare_preview(draft_id, range)
        .map_err(error_string)
}

#[tauri::command]
pub async fn clean_drafts(state: State<'_, DesktopRuntime>) -> Result<usize, String> {
    state.facade.clean_drafts().map_err(error_string)
}

#[tauri::command]
pub async fn refine_draft(
    state: State<'_, DesktopRuntime>,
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
    state: State<'_, DesktopRuntime>,
) -> Result<Vec<ParameterMetadata>, String> {
    state.facade.parameter_metadata().map_err(error_string)
}

#[tauri::command]
pub async fn adopt_draft(
    app: tauri::AppHandle,
    state: State<'_, DesktopRuntime>,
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
    state: State<'_, DesktopRuntime>,
    draft_id: Uuid,
) -> Result<RejectDraftResult, String> {
    state.facade.reject_draft(draft_id).map_err(error_string)
}

#[tauri::command]
pub async fn undo(
    app: tauri::AppHandle,
    state: State<'_, DesktopRuntime>,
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
    state: State<'_, DesktopRuntime>,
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
    state: State<'_, DesktopRuntime>,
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

#[tauri::command]
pub async fn set_metronome(
    state: State<'_, DesktopRuntime>,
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
    state: State<'_, DesktopRuntime>,
    config: float_engine::ExportConfig,
) -> Result<(), String> {
    state.facade.export_audio(app, config).map_err(error_string)
}

#[tauri::command]
pub async fn consolidate_clips(
    state: State<'_, DesktopRuntime>,
    clip_ids: Vec<ClipId>,
) -> Result<CommitView, String> {
    state
        .facade
        .consolidate_clips(clip_ids)
        .map_err(error_string)
}

#[tauri::command]
pub async fn recording_inputs(
    state: State<'_, DesktopRuntime>,
) -> Result<Vec<float_engine::InputDeviceInfo>, String> {
    state.facade.recording_inputs().map_err(error_string)
}

#[tauri::command]
pub async fn arm_recording(
    state: State<'_, DesktopRuntime>,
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
    state: State<'_, DesktopRuntime>,
) -> Result<float_engine::RecordingStatus, String> {
    state.facade.start_recording().map_err(error_string)
}

#[tauri::command]
pub async fn stop_recording(
    state: State<'_, DesktopRuntime>,
) -> Result<float_engine::RecordingStatus, String> {
    state.facade.stop_recording().map_err(error_string)
}

pub const fn event_name() -> &'static str {
    EVENT_NAME
}

#[tauri::command]
pub async fn get_app_settings(
    app: tauri::AppHandle,
) -> Result<crate::settings::AppSettings, String> {
    let config_dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    let path = config_dir.join("settings.json");
    crate::settings::load_settings(&path)
}

#[tauri::command]
pub async fn set_app_settings(
    app: tauri::AppHandle,
    state: State<'_, DesktopRuntime>,
    settings: crate::settings::AppSettings,
    apply_audio: bool,
) -> Result<(), String> {
    let config_dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    let path = config_dir.join("settings.json");
    crate::settings::save_settings(&path, &settings)?;

    if !apply_audio {
        return Ok(());
    }

    if let Some(audio_host) = state.audio.lock().map_err(|e| e.to_string())?.as_ref() {
        let sample_rate = settings.audio.sample_rate.unwrap_or(44100);
        let buffer_size = settings.audio.buffer_size.unwrap_or(256);
        let device_id = settings.audio.output_device.clone();

        audio_host.reconfigure(device_id, sample_rate, buffer_size)?;
    }

    let metronome_enabled = state
        .facade
        .query_state()
        .map(|s| s.transport.metronome_enabled)
        .unwrap_or(false);
    state
        .facade
        .set_metronome(metronome_enabled, settings.audio.metronome_volume)
        .map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
pub async fn list_loop_library(
    app: tauri::AppHandle,
) -> Result<Vec<crate::settings::LoopEntry>, String> {
    let config_dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
    let settings = crate::settings::load_settings(&config_dir.join("settings.json"))?;
    Ok(crate::settings::index_loop_library(&settings))
}

#[tauri::command]
pub async fn add_loop_folder(
    app: tauri::AppHandle,
) -> Result<Vec<crate::settings::LoopEntry>, String> {
    let selected = app.dialog().file().blocking_pick_folder();
    let config_dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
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
    let config_dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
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
    state: State<'_, DesktopRuntime>,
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
    state: State<'_, DesktopRuntime>,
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
