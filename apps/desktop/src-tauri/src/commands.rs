use float_core::{Batch, MediaId};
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
pub fn wait_until_ready(app: tauri::AppHandle) -> Result<(), String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        if app.try_state::<DesktopRuntime>().is_some() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Err("desktop runtime did not become ready before timeout".to_owned())
}

#[tauri::command]
pub fn approve_http_grant(state: State<'_, DesktopRuntime>, label: String) -> ApprovedHttpGrant {
    let (grant, token) = state.http_auth.issue_named_connection_token(label);
    ApprovedHttpGrant { grant, token }
}

#[tauri::command]
pub fn list_http_grants(state: State<'_, DesktopRuntime>) -> Vec<HttpGrant> {
    state.http_auth.grants()
}

#[tauri::command]
pub fn revoke_http_grant(state: State<'_, DesktopRuntime>, grant_id: String) -> bool {
    state.http_auth.revoke_grant(&grant_id)
}

#[tauri::command]
pub fn apply_batch(state: State<'_, DesktopRuntime>, batch: Batch) -> Result<CommitView, String> {
    state.facade.apply_batch(batch).map_err(error_string)
}

#[tauri::command]
pub fn query_state(state: State<'_, DesktopRuntime>) -> Result<DesktopStateView, String> {
    state.facade.query_state().map_err(error_string)
}

#[tauri::command]
pub fn reinstantiate_plugins(state: State<'_, DesktopRuntime>) -> Result<u64, String> {
    state.facade.reinstantiate_plugins().map_err(error_string)
}

#[tauri::command]
pub fn subscribe_events() -> SubscriptionView {
    SubscriptionView {
        event_name: EVENT_NAME,
        transport_hz: 15,
    }
}

#[tauri::command]
pub fn import_media(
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
pub fn save_project(state: State<'_, DesktopRuntime>) -> Result<u64, String> {
    state.facade.save_project().map_err(error_string)
}

/// v3 §10.2 Phase 1: applies one non-relink missing-file resolver decision.
#[tauri::command]
pub fn resolve_missing_media(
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
pub fn relink_missing_media(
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
pub fn query_peaks(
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
pub fn transport_control(
    state: State<'_, DesktopRuntime>,
    action: TransportAction,
) -> Result<TransportStateView, String> {
    state.facade.transport_control(action).map_err(error_string)
}

#[tauri::command]
pub fn list_drafts(state: State<'_, DesktopRuntime>) -> Result<Vec<DraftView>, String> {
    state.facade.list_drafts().map_err(error_string)
}

#[tauri::command]
pub fn semantic_summary(
    state: State<'_, DesktopRuntime>,
) -> Result<DesktopSemanticSummary, String> {
    state.facade.semantic_summary().map_err(error_string)
}

#[tauri::command]
pub fn render_preview(
    state: State<'_, DesktopRuntime>,
    range: SampleRange,
) -> Result<PreviewResult, String> {
    state.facade.render_preview(range).map_err(error_string)
}

#[tauri::command]
pub fn compare_preview(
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
pub fn clean_drafts(state: State<'_, DesktopRuntime>) -> Result<usize, String> {
    state.facade.clean_drafts().map_err(error_string)
}

#[tauri::command]
pub fn refine_draft(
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
pub fn get_parameter_metadata(
    state: State<'_, DesktopRuntime>,
) -> Result<Vec<ParameterMetadata>, String> {
    state.facade.parameter_metadata().map_err(error_string)
}

#[tauri::command]
pub fn adopt_draft(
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
pub fn reject_draft(
    state: State<'_, DesktopRuntime>,
    draft_id: Uuid,
) -> Result<RejectDraftResult, String> {
    state.facade.reject_draft(draft_id).map_err(error_string)
}

#[tauri::command]
pub fn undo(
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
pub fn redo(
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
pub fn confirm_destructive(
    app: tauri::AppHandle,
    state: State<'_, DesktopRuntime>,
    batch: Batch,
) -> Result<Option<CommitView>, String> {
    if !native_confirmation(
        &app,
        "Apply destructive edit?",
        "This operation deletes tracks or clips and may remove their contents.",
    ) {
        return Ok(None);
    }
    state
        .facade
        .apply_confirmed_destructive(batch, true)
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

pub const fn event_name() -> &'static str {
    EVENT_NAME
}
