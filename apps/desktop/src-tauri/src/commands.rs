use float_core::{Batch, MediaId};
use float_tools::{CommitView, DraftView, RejectDraftResult, TransportStateView};
use serde::Serialize;
use tauri::State;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use uuid::Uuid;

use crate::DesktopRuntime;
use crate::facade::{DesktopStateView, HistoryMoveView, TransportAction};

const EVENT_NAME: &str = "float://event";

#[derive(Clone, Debug, Serialize)]
pub struct SubscriptionView {
    event_name: &'static str,
    transport_hz: u8,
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
