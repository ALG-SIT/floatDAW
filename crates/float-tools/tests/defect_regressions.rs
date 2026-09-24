//! Regression tests for Tool API defects found in the repo-wide issue sweep.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use float_core::{
    Actor, AddTrack, ApplyContext, Batch, Command, CommandPolicy, CreativeIntentId, IntentScope,
    IntentStatement, MixerState, PermissionLevel, PreferenceAction, PreferenceEvent, Project,
    ProjectId, ProjectMeta, SetCreativeIntent, Timestamp, TrackId, TrackKind,
};
use float_engine::{EngineService, EngineServiceThread};
use float_persist::read_journal_log;
use float_tools::{DraftStore, ProjectPersistence, ToolApi, ToolErrorCode};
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

fn service() -> Arc<EngineServiceThread> {
    let service = EngineService::new(
        float_core::CommandBus::new(empty_project()),
        HashMap::new(),
        32,
    )
    .unwrap();
    let (service, rt) = EngineServiceThread::spawn(service).unwrap();
    drop(rt);
    Arc::new(service)
}

fn add_track_batch(track: u128, label: &str) -> Batch {
    Batch::new(
        label,
        vec![Command::AddTrack(AddTrack {
            id: TrackId::from_uuid(id(track)),
            kind: TrackKind::Audio,
            name: "Track".to_owned(),
        })],
    )
}

fn user_context() -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(1),
        CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64),
    )
}

/// A failed (stale) adoption must not be journaled as an adoption.
#[test]
fn failed_adoption_is_not_journaled_as_adopted() {
    let dir = tempfile::tempdir().unwrap();
    let service = service();
    let api = ToolApi::new(
        Arc::clone(&service),
        "session-adopt",
        PermissionLevel::ExecuteSafe,
        Some(ProjectPersistence::new(dir.path(), "test")),
    );
    let proposal = api
        .propose_commands(add_track_batch(10, "candidate"), None)
        .unwrap();
    service
        .apply_batch(add_track_batch(11, "user edit"), user_context())
        .unwrap();

    let error = api.adopt_draft(proposal.draft_id).unwrap_err();
    assert_eq!(error.code(), ToolErrorCode::StaleDraft);
    let journal = read_journal_log(dir.path());
    assert!(
        journal
            .records
            .iter()
            .all(|record| record.preference != PreferenceAction::Adopted),
        "a stale adoption was journaled as Adopted"
    );
}

/// The trusted UI path has the same ordering requirement.
#[test]
fn failed_trusted_ui_adoption_is_not_journaled_as_adopted() {
    let dir = tempfile::tempdir().unwrap();
    let service = service();
    let api = ToolApi::new(
        Arc::clone(&service),
        "desktop-ui",
        PermissionLevel::ExecuteSafe,
        Some(ProjectPersistence::new(dir.path(), "test")),
    );
    let proposal = api
        .propose_commands(add_track_batch(20, "candidate"), None)
        .unwrap();
    service
        .apply_batch(add_track_batch(21, "user edit"), user_context())
        .unwrap();

    assert!(
        api.adopt_draft_from_trusted_ui(proposal.draft_id, false)
            .is_err()
    );
    let journal = read_journal_log(dir.path());
    assert!(
        journal
            .records
            .iter()
            .all(|record| record.preference != PreferenceAction::Adopted)
    );
}

/// Rejecting the same draft twice records exactly one Rejected preference.
#[test]
fn repeated_reject_records_one_preference() {
    let dir = tempfile::tempdir().unwrap();
    let service = service();
    let api = ToolApi::new(
        Arc::clone(&service),
        "session-reject",
        PermissionLevel::ProposeOnly,
        Some(ProjectPersistence::new(dir.path(), "test")),
    );
    let proposal = api
        .propose_commands(add_track_batch(30, "candidate"), None)
        .unwrap();
    assert!(api.reject_draft(proposal.draft_id).unwrap().rejected);
    assert!(api.reject_draft(proposal.draft_id).unwrap().rejected);
    assert_eq!(read_journal_log(dir.path()).records.len(), 1);

    let trusted = ToolApi::new_with_draft_store(
        Arc::clone(&service),
        "desktop-ui",
        PermissionLevel::ExecuteSafe,
        Some(ProjectPersistence::new(dir.path(), "test")),
        api.draft_store(),
    );
    assert!(
        trusted
            .reject_draft_from_trusted_ui(proposal.draft_id)
            .unwrap()
            .rejected
    );
    assert_eq!(read_journal_log(dir.path()).records.len(), 1);
}

/// Embeddings with a different dimension (model change, malformed worker output)
/// must not panic the Tool API.
#[test]
fn intent_vector_estimation_ignores_mismatched_embedding_dimensions() {
    let api = ToolApi::new(
        service(),
        "session-dimensions",
        PermissionLevel::ExecuteSafe,
        None,
    )
    .with_embedding_worker(
        float_ml::MlWorkerSupervisor::new(float_ml::SupervisorConfig::new(PathBuf::from("dummy"))),
        float_ml::EmbeddingModelSpec {
            model_id: "dummy-model".to_owned(),
            model_version: "test".to_owned(),
            model_path: PathBuf::from("dummy.onnx"),
        },
    );
    let intent = CreativeIntentId::from_uuid(id(900));
    api.execute_commands(Batch::new(
        "Set intent",
        vec![Command::SetCreativeIntent(SetCreativeIntent {
            intent,
            scope: IntentScope::Project,
            statement: IntentStatement {
                text: "keep it warm".to_owned(),
                timestamp_ms: 10,
            },
            preference_log: vec![
                PreferenceEvent {
                    action: PreferenceAction::Adopted,
                    timestamp_ms: 100,
                    note: None,
                },
                PreferenceEvent {
                    action: PreferenceAction::Adopted,
                    timestamp_ms: 200,
                    note: None,
                },
                PreferenceEvent {
                    action: PreferenceAction::Adopted,
                    timestamp_ms: 300,
                    note: None,
                },
            ],
        })],
    ))
    .unwrap();
    api.cache_custom_embedding(intent, 100, vec![1.0, 0.0]);
    api.cache_custom_embedding(intent, 200, vec![0.0, 1.0, 0.0, 0.0]);
    api.cache_custom_embedding(intent, 300, vec![f32::NAN, 1.0]);

    let estimate = api.estimate_intent_vector(intent).unwrap();
    let vector = api
        .get_estimated_vector(&estimate.vector_ref.expect("one usable vector").hash)
        .unwrap();
    assert_eq!(vector, vec![1.0, 0.0]);
}

/// A post-commit save failure must not echo the absolute project path to MCP.
#[test]
fn persistence_failure_detail_does_not_leak_project_path() {
    let dir = tempfile::tempdir().unwrap();
    // A regular file where the project directory should be makes every save fail.
    let blocked = dir.path().join("private-user-folder");
    std::fs::write(&blocked, b"not a directory").unwrap();
    let api = ToolApi::new(
        service(),
        "session-save",
        PermissionLevel::ExecuteSafe,
        Some(ProjectPersistence::new(&blocked, "test")),
    );
    let error = api
        .execute_commands(add_track_batch(40, "commit"))
        .unwrap_err();
    assert_eq!(error.code(), ToolErrorCode::PersistenceFailed);
    let rendered = serde_json::to_string(&error).unwrap();
    assert!(
        !rendered.contains("private-user-folder"),
        "error leaked an internal path: {rendered}"
    );
}

/// A bridge client cannot claim the trusted desktop session identity and act on
/// the desktop UI's drafts.
#[cfg(unix)]
#[test]
fn bridge_rejects_non_uuid_session_identifiers() {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;

    let dir = tempfile::tempdir().unwrap();
    let service = service();
    let drafts = DraftStore::default();
    let desktop = ToolApi::new_with_draft_store(
        Arc::clone(&service),
        "desktop-ui",
        PermissionLevel::ExecuteSafe,
        None,
        drafts.clone(),
    );
    let proposal = desktop
        .propose_commands(add_track_batch(50, "desktop plan"), None)
        .unwrap();
    let _bridge =
        float_tools::BridgeServer::start(dir.path(), Arc::clone(&service), drafts.clone(), None)
            .unwrap();
    let discovery: float_tools::BridgeDiscovery =
        serde_json::from_slice(&std::fs::read(dir.path().join(".floatdaw/bridge.json")).unwrap())
            .unwrap();

    let envelope = serde_json::json!({
        "token": discovery.token,
        "session_id": "desktop-ui",
        "request": {"op": "reject_draft", "input": {"draft_id": proposal.draft_id}},
    });
    let mut stream = UnixStream::connect(&discovery.socket_path).unwrap();
    serde_json::to_writer(&mut stream, &envelope).unwrap();
    stream.write_all(b"\n").unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    let reply: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert!(
        reply["result"].is_null(),
        "spoofed session succeeded: {reply}"
    );
    assert_eq!(reply["error"]["code"], "permission_denied");

    let pending = drafts.list().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].status, float_tools::DraftStatus::Pending);
}
