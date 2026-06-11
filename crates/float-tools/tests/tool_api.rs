//! In-process Tool API acceptance tests.

use std::collections::HashMap;
use std::sync::Arc;

use float_core::{
    Actor, AddTrack, ApplyContext, Batch, COMMAND_KINDS, Command, CommandAvailability, CommandKind,
    CommandPolicy, DeleteTrack, MixerState, PermissionLevel, Project, ProjectId, ProjectMeta,
    SetTempo, Timestamp, TrackId, TrackKind, command_capability,
};
use float_engine::{EngineService, EngineServiceThread};
use float_tools::{ToolApi, ToolErrorCode, command_schema, published_command_schema};
use uuid::Uuid;

fn id(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn empty_project() -> Project {
    let sample_rate = 48_000;
    Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(id(1)),
            sample_rate,
            float_core::TempoMap::constant(sample_rate, 120.0).unwrap(),
            float_core::TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        Vec::new(),
        MixerState::default(),
        Vec::new(),
    )
    .unwrap()
}

fn service_and_api(
    permission: PermissionLevel,
    session_id: &str,
) -> (Arc<EngineServiceThread>, ToolApi) {
    let service = EngineService::new(
        float_core::CommandBus::new(empty_project()),
        HashMap::new(),
        32,
    )
    .unwrap();
    let (service, rt) = EngineServiceThread::spawn(service).unwrap();
    drop(rt);
    let service = Arc::new(service);
    let api = ToolApi::new(Arc::clone(&service), session_id, permission, None);
    (service, api)
}

fn add_track_batch(track: TrackId, label: &str) -> Batch {
    Batch::new(
        label,
        vec![Command::AddTrack(AddTrack {
            id: track,
            kind: TrackKind::Audio,
            name: "Untrusted track name".to_owned(),
        })],
    )
}

fn user_context(timestamp: i64) -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(timestamp),
        CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64),
    )
}

#[test]
fn all_tool_api_operations_have_normal_paths() {
    let (_service, api) = service_and_api(PermissionLevel::ExecuteSafe, "session-normal");
    let track = TrackId::from_uuid(id(10));

    let capabilities = api.get_capabilities().unwrap();
    assert_eq!(capabilities.permission_level, PermissionLevel::ExecuteSafe);
    assert!(
        capabilities
            .allowed_command_kinds
            .contains(&CommandKind::AddTrack)
    );
    assert_eq!(
        api.get_command_schema(CommandKind::AddTrack).unwrap().kind,
        CommandKind::AddTrack
    );
    assert_eq!(api.get_project_overview().unwrap().tracks.len(), 0);
    assert!(api.get_history(10).unwrap().entries.is_empty());

    let proposal = api
        .propose_commands(add_track_batch(track, "AI proposed track"))
        .unwrap();
    let commit = api.adopt_draft(proposal.draft_id).unwrap();
    assert_eq!(commit.revision, 1);
    assert_eq!(api.get_track_detail(track).unwrap().track_id, track);

    let rejected = api
        .propose_commands(add_track_batch(
            TrackId::from_uuid(id(11)),
            "Rejected track",
        ))
        .and_then(|proposal| api.reject_draft(proposal.draft_id))
        .unwrap();
    assert!(rejected.rejected);

    assert!(api.transport_play().unwrap().playing);
    let seek = api.transport_seek(12_345).unwrap();
    assert_eq!(seek.position_sample, 12_345);
    assert!(!api.transport_stop().unwrap().playing);
    assert_eq!(api.get_history(10).unwrap().entries.len(), 1);
}

#[test]
fn execute_safe_commits_but_propose_only_rejects_direct_execution() {
    let (_service, propose_only) =
        service_and_api(PermissionLevel::ProposeOnly, "session-propose-only");
    let error = propose_only
        .execute_commands(add_track_batch(
            TrackId::from_uuid(id(20)),
            "Denied direct execution",
        ))
        .unwrap_err();
    assert_eq!(error.code(), ToolErrorCode::PermissionDenied);

    let (_service, execute_safe) =
        service_and_api(PermissionLevel::ExecuteSafe, "session-execute-safe");
    let result = execute_safe
        .execute_commands(add_track_batch(
            TrackId::from_uuid(id(21)),
            "Allowed direct execution",
        ))
        .unwrap();
    assert_eq!(result.revision, 1);
}

#[test]
fn planned_commands_return_structured_not_available_errors() {
    let (_service, api) = service_and_api(PermissionLevel::ProposeOnly, "session-planned");
    let error = api
        .propose_commands(Batch::new(
            "Planned tempo",
            vec![Command::SetTempo(SetTempo {
                bpm: 100.0,
                at: None,
            })],
        ))
        .unwrap_err();
    assert_eq!(error.code(), ToolErrorCode::NotAvailable);
    assert_eq!(error.details()["planned_phase"], 1);

    let schema_error = api.get_command_schema(CommandKind::SetTempo).unwrap_err();
    assert_eq!(schema_error.code(), ToolErrorCode::NotAvailable);
}

#[test]
fn invalid_batches_and_unknown_drafts_return_distinct_errors() {
    let (_service, api) = service_and_api(PermissionLevel::ExecuteSafe, "session-invalid");
    let validation = api
        .propose_commands(Batch::new("Empty", Vec::new()))
        .unwrap_err();
    assert_eq!(validation.code(), ToolErrorCode::Validation);

    let missing_draft = api.adopt_draft(id(999)).unwrap_err();
    assert_eq!(missing_draft.code(), ToolErrorCode::NotFound);
    assert_eq!(missing_draft.details()["target_type"], "draft");
}

#[test]
fn stale_draft_is_detected_after_an_intervening_commit() {
    let (service, api) = service_and_api(PermissionLevel::ExecuteSafe, "session-stale");
    let proposal = api
        .propose_commands(add_track_batch(
            TrackId::from_uuid(id(30)),
            "Stale candidate",
        ))
        .unwrap();
    service
        .apply_batch(
            add_track_batch(TrackId::from_uuid(id(31)), "User commit"),
            user_context(1),
        )
        .unwrap();

    let error = api.adopt_draft(proposal.draft_id).unwrap_err();
    assert_eq!(error.code(), ToolErrorCode::StaleDraft);
    assert_eq!(error.details()["base_revision"], 0);
    assert_eq!(error.details()["current_revision"], 1);
}

#[test]
fn propose_only_connections_must_wait_for_trusted_ui_adoption() {
    let (_service, api) = service_and_api(PermissionLevel::ProposeOnly, "session-propose");
    let proposal = api
        .propose_commands(add_track_batch(
            TrackId::from_uuid(id(32)),
            "Await UI adoption",
        ))
        .unwrap();

    let error = api.adopt_draft(proposal.draft_id).unwrap_err();
    assert_eq!(error.code(), ToolErrorCode::PermissionDenied);
    assert_eq!(
        error.hint(),
        Some("Wait for a user to adopt the proposal in the Float DAW UI.")
    );
    assert_eq!(api.list_drafts().unwrap().len(), 1);
}

#[test]
fn nonexistent_ids_return_structured_not_found_errors() {
    let (_service, api) = service_and_api(PermissionLevel::ProposeOnly, "session-not-found");
    let missing = TrackId::from_uuid(id(40));
    let error = api.get_track_detail(missing).unwrap_err();
    assert_eq!(error.code(), ToolErrorCode::NotFound);
    assert_eq!(error.details()["target_type"], "track");
    assert_eq!(error.details()["target_id"], serde_json::json!(missing));
}

#[test]
fn destructive_execution_and_adoption_are_rejected_in_phase_zero() {
    let (_service, api) = service_and_api(PermissionLevel::ExecuteSafe, "session-destructive");
    let track = TrackId::from_uuid(id(50));
    api.execute_commands(add_track_batch(track, "Create before delete"))
        .unwrap();
    let delete = Batch::new(
        "Delete track",
        vec![Command::DeleteTrack(DeleteTrack { track })],
    );

    let execute_error = api.execute_commands(delete.clone()).unwrap_err();
    assert_eq!(execute_error.code(), ToolErrorCode::PermissionDenied);

    let proposal = api.propose_commands(delete).unwrap();
    let adopt_error = api.adopt_draft(proposal.draft_id).unwrap_err();
    assert_eq!(adopt_error.code(), ToolErrorCode::ConfirmationRequired);
}

#[test]
fn history_contains_user_and_connection_scoped_ai_actors() {
    let (service, api) = service_and_api(PermissionLevel::ExecuteSafe, "session-history");
    service
        .apply_batch(
            add_track_batch(TrackId::from_uuid(id(60)), "User track"),
            user_context(10),
        )
        .unwrap();
    api.execute_commands(add_track_batch(TrackId::from_uuid(id(61)), "AI track"))
        .unwrap();

    let history = api.get_history(10).unwrap();
    assert_eq!(history.entries.len(), 2);
    assert!(matches!(
        &history.entries[0].actor,
        Actor::AI { session_id } if session_id == "session-history"
    ));
    assert_eq!(
        serde_json::to_value(&history.entries[0].actor).unwrap()["type"],
        "ai"
    );
    assert_eq!(history.entries[1].actor, Actor::User);
}

#[test]
fn command_json_envelope_and_structured_diff_round_trip() {
    let track = TrackId::from_uuid(id(70));
    let batch = add_track_batch(track, "Stable envelope");
    let value = serde_json::to_value(&batch).unwrap();
    assert_eq!(value["commands"][0]["kind"], "add_track");
    assert_eq!(
        value["commands"][0]["payload"]["id"],
        track.as_uuid().to_string()
    );
    assert_eq!(value["commands"][0]["payload"]["kind"], "audio");
    assert_eq!(serde_json::from_value::<Batch>(value).unwrap(), batch);

    let (_service, api) = service_and_api(PermissionLevel::ProposeOnly, "session-diff-json");
    let proposal = api.propose_commands(batch).unwrap();
    let encoded = serde_json::to_vec(&proposal.diff).unwrap();
    let decoded: float_core::StructuredDiff = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(decoded, proposal.diff);
}

#[test]
fn schemas_cover_every_published_kind_and_hide_all_planned_kinds() {
    let published = published_command_schema();
    let published_text = serde_json::to_string(&published).unwrap();
    for kind in COMMAND_KINDS {
        match command_capability(*kind).availability() {
            CommandAvailability::Available | CommandAvailability::ProposeOnly => {
                let schema = command_schema(*kind).unwrap();
                assert_eq!(schema["oneOf"].as_array().unwrap().len(), 1);
            }
            CommandAvailability::Planned { .. } | CommandAvailability::Disabled { .. } => {
                let serialized_kind = serde_json::to_string(kind).unwrap();
                assert!(!published_text.contains(&serialized_kind));
            }
        }
    }
}
