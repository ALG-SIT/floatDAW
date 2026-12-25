//! Transport-independent, single-use approval of an exact destructive draft.
//! Approval is an explicit authenticated operation, not a model-supplied boolean.

use crate::{ToolApi, ToolError, ToolErrorCode, ToolResult};
use float_core::PermissionLevel;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

enum ApprovalTarget {
    Draft { draft_id: Uuid, batch_hash: String },
    History { redo: bool },
}
struct PendingApproval {
    target: ApprovalTarget,
    scope_id: Uuid,
    base_revision: u64,
    expires: Instant,
}
fn approvals() -> &'static Mutex<HashMap<Uuid, PendingApproval>> {
    static STORE: OnceLock<Mutex<HashMap<Uuid, PendingApproval>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}
fn check_execution(api: &ToolApi) -> ToolResult<()> {
    if matches!(
        api.get_capabilities()?.permission_level,
        PermissionLevel::ReadOnly | PermissionLevel::ProposeOnly
    ) {
        return Err(ToolError::new(
            ToolErrorCode::PermissionDenied,
            "This principal has not been granted project execution.",
        ));
    }
    Ok(())
}
fn fingerprint(api: &ToolApi, draft_id: Uuid) -> ToolResult<String> {
    let bytes = serde_json::to_vec(&api.confirmation_batch(draft_id)?)
        .map_err(|_| ToolError::new(ToolErrorCode::Internal, "Cannot identify draft."))?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

/// Returns the exact draft, diff and expiring receipt to be explicitly approved.
pub fn request_draft_confirmation(api: &ToolApi, draft_id: Uuid) -> ToolResult<Value> {
    check_execution(api)?;
    let hash = fingerprint(api, draft_id)?;
    let draft = api
        .list_drafts()?
        .into_iter()
        .find(|draft| draft.draft_id == draft_id)
        .ok_or_else(|| ToolError::new(ToolErrorCode::NotFound, "Draft not found."))?;
    if draft.base_revision != api.get_project_overview()?.revision {
        return Err(ToolError::new(
            ToolErrorCode::StaleDraft,
            "Draft must be revalidated before approval.",
        ));
    }
    let mut store = approvals()
        .lock()
        .map_err(|_| ToolError::new(ToolErrorCode::Internal, "Approval store unavailable."))?;
    store.retain(|_, approval| approval.expires > Instant::now());
    if store.len() >= 256 {
        return Err(ToolError::new(
            ToolErrorCode::Validation,
            "Too many pending approvals.",
        ));
    }
    let approval_id = Uuid::new_v4();
    store.insert(
        approval_id,
        PendingApproval {
            target: ApprovalTarget::Draft {
                draft_id,
                batch_hash: hash,
            },
            scope_id: api.approval_scope_id(),
            base_revision: draft.base_revision,
            expires: Instant::now() + Duration::from_secs(300),
        },
    );
    Ok(
        json!({"approval_id":approval_id,"expires_in_seconds":300,"draft":draft,"approval_semantics":"Calling confirm_draft explicitly approves this exact edit using the authenticated principal's delegated authority. It is not proof of a human click."}),
    )
}

/// Consumes an approval receipt and atomically adopts its exact draft.
pub fn confirm_draft(api: &ToolApi, approval_id: Uuid) -> ToolResult<Value> {
    check_execution(api)?;
    let approval = approvals()
        .lock()
        .map_err(|_| ToolError::new(ToolErrorCode::Internal, "Approval store unavailable."))?
        .remove(&approval_id)
        .ok_or_else(|| {
            ToolError::new(
                ToolErrorCode::NotFound,
                "Approval receipt is missing or already used.",
            )
        })?;
    if approval.scope_id != api.approval_scope_id() {
        return Err(ToolError::new(
            ToolErrorCode::PermissionDenied,
            "Approval belongs to another runtime.",
        ));
    }
    if approval.expires <= Instant::now() {
        return Err(ToolError::new(
            ToolErrorCode::ConfirmationRequired,
            "Approval receipt expired.",
        ));
    }
    let ApprovalTarget::Draft {
        draft_id,
        batch_hash,
    } = approval.target
    else {
        return Err(ToolError::new(
            ToolErrorCode::Validation,
            "Use confirm_history for a history receipt.",
        ));
    };
    if approval.base_revision != api.get_project_overview()?.revision
        || batch_hash != fingerprint(api, draft_id)?
    {
        return Err(ToolError::new(
            ToolErrorCode::StaleDraft,
            "Approved draft content or revision changed.",
        ));
    }
    serde_json::to_value(api.adopt_draft_from_trusted_ui(draft_id, true)?)
        .map_err(|_| ToolError::new(ToolErrorCode::Internal, "Cannot encode commit result."))
}

/// Issues an explicit approval receipt for revision-fenced history movement.
pub fn request_history_confirmation(
    api: &ToolApi,
    redo: bool,
    expected_revision: u64,
) -> ToolResult<Value> {
    check_execution(api)?;
    if expected_revision != api.get_project_overview()?.revision {
        return Err(ToolError::new(
            ToolErrorCode::StaleDraft,
            "History revision changed.",
        ));
    }
    let history = api.get_history(10)?;
    let mut store = approvals()
        .lock()
        .map_err(|_| ToolError::new(ToolErrorCode::Internal, "Approval store unavailable."))?;
    store.retain(|_, approval| approval.expires > Instant::now());
    if store.len() >= 256 {
        return Err(ToolError::new(
            ToolErrorCode::Validation,
            "Too many pending approvals.",
        ));
    }
    let approval_id = Uuid::new_v4();
    store.insert(
        approval_id,
        PendingApproval {
            target: ApprovalTarget::History { redo },
            scope_id: api.approval_scope_id(),
            base_revision: expected_revision,
            expires: Instant::now() + Duration::from_secs(300),
        },
    );
    Ok(
        json!({"approval_id":approval_id,"expected_revision":expected_revision,"redo":redo,"recent_history":history,"expires_in_seconds":300}),
    )
}

/// Consumes a history approval receipt using the same policy as draft approval.
pub fn confirm_history(api: &ToolApi, approval_id: Uuid) -> ToolResult<Value> {
    check_execution(api)?;
    let approval = approvals()
        .lock()
        .map_err(|_| ToolError::new(ToolErrorCode::Internal, "Approval store unavailable."))?
        .remove(&approval_id)
        .ok_or_else(|| {
            ToolError::new(
                ToolErrorCode::NotFound,
                "Approval receipt is missing or already used.",
            )
        })?;
    if approval.scope_id != api.approval_scope_id() {
        return Err(ToolError::new(
            ToolErrorCode::PermissionDenied,
            "Approval belongs to another runtime.",
        ));
    }
    if approval.expires <= Instant::now() {
        return Err(ToolError::new(
            ToolErrorCode::ConfirmationRequired,
            "Approval receipt expired.",
        ));
    }
    let ApprovalTarget::History { redo } = approval.target else {
        return Err(ToolError::new(
            ToolErrorCode::Validation,
            "Use confirm_draft for a draft receipt.",
        ));
    };
    if approval.base_revision != api.get_project_overview()?.revision {
        return Err(ToolError::new(
            ToolErrorCode::StaleDraft,
            "History revision changed.",
        ));
    }
    api.history_move_confirmed(redo, approval.base_revision)
}
