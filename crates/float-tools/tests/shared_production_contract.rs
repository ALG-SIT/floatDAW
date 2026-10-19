//! Shared execution, approval and schema contracts independent of any shell.
use float_core::{
    Actor, AddTrack, Batch, Command, MixerState, PermissionLevel, Project, ProjectId, ProjectMeta,
    TrackId, TrackKind,
};
use float_engine::{EngineService, EngineServiceThread};
use float_tools::{DraftStore, ToolApi, ToolErrorCode};
use serde_json::json;
use std::{collections::HashMap, sync::Arc};
use uuid::Uuid;

fn api() -> (Arc<EngineServiceThread>, ToolApi, ToolApi) {
    let sr = 48_000;
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(Uuid::new_v4()),
            sr,
            float_core::TempoMap::constant(sr, 120.0).unwrap(),
            float_core::TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![],
        MixerState::default(),
        vec![],
    )
    .unwrap();
    let service =
        EngineService::new(float_core::CommandBus::new(project), HashMap::new(), 32).unwrap();
    let (service, rt) = EngineServiceThread::spawn(service).unwrap();
    drop(rt);
    let service = Arc::new(service);
    let drafts = DraftStore::default();
    (
        service.clone(),
        ToolApi::new_with_draft_store(
            service.clone(),
            "external",
            PermissionLevel::ExecuteSafe,
            None,
            drafts.clone(),
        ),
        ToolApi::new_with_draft_store(
            service,
            "desktop-ui",
            PermissionLevel::ExecuteSafe,
            None,
            drafts,
        ),
    )
}
fn track(id: TrackId) -> Batch {
    Batch::new(
        "Add playable track",
        vec![Command::AddTrack(AddTrack {
            id,
            kind: TrackKind::Midi,
            name: "Lead".into(),
        })],
    )
}

#[test]
fn common_execution_is_revision_fenced_and_retains_undo() {
    let (service, external, internal) = api();
    let id = TrackId::from_uuid(Uuid::new_v4());
    let revision = external.get_project_overview().unwrap().revision;
    let args = json!({"batch":track(id),"expected_revision":revision});
    external
        .agent_call("execute_commands", args.clone())
        .unwrap();
    assert_eq!(internal.get_project_overview().unwrap().tracks.len(), 1);
    assert_eq!(
        external
            .agent_call("execute_commands", args)
            .unwrap_err()
            .code(),
        ToolErrorCode::StaleDraft
    );
    let rev = internal.get_project_overview().unwrap().revision;
    let approval = internal
        .agent_call(
            "request_history_confirmation",
            json!({"expected_revision":rev,"redo":false}),
        )
        .unwrap();
    internal
        .agent_call(
            "confirm_history",
            json!({"approval_id":approval["approval_id"]}),
        )
        .unwrap();
    assert!(external.get_project_overview().unwrap().tracks.is_empty());
    let rev = external.get_project_overview().unwrap().revision;
    external
        .agent_call("redo", json!({"expected_revision":rev}))
        .unwrap();
    assert_eq!(internal.get_project_overview().unwrap().tracks.len(), 1);
    assert!(matches!(
        service
            .snapshot()
            .unwrap()
            .history()
            .last()
            .unwrap()
            .actor(),
        Actor::AI { .. }
    ));
}

#[test]
fn save_project_rejects_read_only_principals_before_touching_persistence() {
    let (service, external, _) = api();
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("project");
    let readonly = ToolApi::new_with_draft_store(
        service.clone(),
        "readonly",
        PermissionLevel::ReadOnly,
        Some(float_tools::ProjectPersistence::new(&target, "test")),
        external.draft_store(),
    );

    let error = readonly.agent_call("save_project", json!({})).unwrap_err();
    assert_eq!(error.code(), ToolErrorCode::PermissionDenied);
    assert!(!target.exists());

    let propose_only = ToolApi::new_with_draft_store(
        service.clone(),
        "propose-only",
        PermissionLevel::ProposeOnly,
        Some(float_tools::ProjectPersistence::new(&target, "test")),
        external.draft_store(),
    );
    let error = propose_only
        .agent_call("save_project", json!({}))
        .unwrap_err();
    assert_eq!(error.code(), ToolErrorCode::PermissionDenied);
    assert!(!target.exists());

    let writable = ToolApi::new_with_draft_store(
        service,
        "writable",
        PermissionLevel::ExecuteSafe,
        Some(float_tools::ProjectPersistence::new(&target, "test")),
        external.draft_store(),
    );
    let saved = writable.agent_call("save_project", json!({})).unwrap();
    assert_eq!(saved["manifest"]["project_revision"], 0);
    assert!(target.join("manifests/current.json").is_file());
}

#[test]
fn destructive_approval_is_exact_single_use_and_not_gui_bound() {
    let (_, external, internal) = api();
    let id = TrackId::from_uuid(Uuid::new_v4());
    external.execute_commands(track(id)).unwrap();
    let batch = Batch::new(
        "Delete lead",
        vec![Command::DeleteTrack(float_core::DeleteTrack { track: id })],
    );
    let proposal = external.propose_commands(batch, None).unwrap();
    assert!(external.adopt_draft(proposal.draft_id).is_err());
    let approval = external
        .agent_call(
            "request_draft_confirmation",
            json!({"draft_id":proposal.draft_id}),
        )
        .unwrap();
    let args = json!({"approval_id":approval["approval_id"]});
    internal.agent_call("confirm_draft", args.clone()).unwrap();
    assert!(external.get_project_overview().unwrap().tracks.is_empty());
    assert_eq!(
        internal
            .agent_call("confirm_draft", args)
            .unwrap_err()
            .code(),
        ToolErrorCode::NotFound
    );
}

#[test]
fn approval_rejects_a_changed_base_and_restricted_principals() {
    let (service, external, internal) = api();
    let id = TrackId::from_uuid(Uuid::new_v4());
    external.execute_commands(track(id)).unwrap();
    let proposal = external
        .propose_commands(
            Batch::new(
                "Delete lead",
                vec![Command::DeleteTrack(float_core::DeleteTrack { track: id })],
            ),
            None,
        )
        .unwrap();
    let approval = external
        .agent_call(
            "request_draft_confirmation",
            json!({"draft_id":proposal.draft_id}),
        )
        .unwrap();
    let restricted = ToolApi::new_with_draft_store(
        service,
        "external",
        PermissionLevel::ProposeOnly,
        None,
        external.draft_store(),
    );
    assert_eq!(
        restricted
            .agent_call(
                "request_draft_confirmation",
                json!({"draft_id":proposal.draft_id})
            )
            .unwrap_err()
            .code(),
        ToolErrorCode::PermissionDenied
    );
    internal
        .execute_commands(track(TrackId::from_uuid(Uuid::new_v4())))
        .unwrap();
    assert_eq!(
        external
            .agent_call(
                "confirm_draft",
                json!({"approval_id":approval["approval_id"]})
            )
            .unwrap_err()
            .code(),
        ToolErrorCode::StaleDraft
    );
    assert_eq!(external.get_project_overview().unwrap().tracks.len(), 2);
}

#[test]
fn catalog_is_bounded_unique_and_preserves_progressive_schema_disclosure() {
    let tools = float_tools::agent_tool_descriptions();
    let names: std::collections::BTreeSet<_> = tools.iter().map(|t| &t.method).collect();
    assert_eq!(names.len(), tools.len());
    assert!(serde_json::to_vec(&tools).unwrap().len() < 50_000);
    assert!(names.contains(&"execute_commands".to_string()));
    assert!(names.contains(&"read_production_skill".to_string()));
    for tool in tools {
        assert_eq!(tool.parameters["type"], "object");
    }
}

#[test]
fn approvals_cannot_cross_project_runtimes_with_equal_revisions() {
    let (_, first, _) = api();
    let (_, second, _) = api();
    first
        .execute_commands(track(TrackId::from_uuid(Uuid::new_v4())))
        .unwrap();
    second
        .execute_commands(track(TrackId::from_uuid(Uuid::new_v4())))
        .unwrap();
    let revision = first.get_project_overview().unwrap().revision;
    assert_eq!(revision, second.get_project_overview().unwrap().revision);
    let receipt = first
        .agent_call(
            "request_history_confirmation",
            json!({"expected_revision":revision,"redo":false}),
        )
        .unwrap();
    assert_eq!(
        second
            .agent_call(
                "confirm_history",
                json!({"approval_id":receipt["approval_id"]})
            )
            .unwrap_err()
            .code(),
        ToolErrorCode::PermissionDenied
    );
    assert_eq!(second.get_project_overview().unwrap().tracks.len(), 1);
}

#[test]
fn work_branch_isolated_partial_merge_preserves_unselected_project_state() {
    let (_, external, internal) = api();
    let base = external.get_project_overview().unwrap().revision;
    let session = external
        .agent_call(
            "create_production_session",
            json!({"goal":"Compare lead and bass"}),
        )
        .unwrap();
    let branch = external
        .agent_call(
            "create_work_branch",
            json!({"session_id":session["session_id"],"base_revision":base}),
        )
        .unwrap();
    let lead = TrackId::from_uuid(Uuid::new_v4());
    let bass = TrackId::from_uuid(Uuid::new_v4());
    let mut current = branch.clone();
    for (name, id) in [("Lead", lead), ("Bass", bass)] {
        current=external.agent_call("apply_branch_commands",json!({"branch_id":branch["branch_id"],"expected_revision":base,"expected_branch_revision":current["revision"],"label":name,"commands":track(id).commands})).unwrap();
    }
    assert!(internal.get_project_overview().unwrap().tracks.is_empty());
    let selected = json!([current["changes"][1]["change_id"]]);
    let preview=internal.agent_call("render_work_branch",json!({"branch_id":branch["branch_id"],"expected_revision":base,"expected_branch_revision":current["revision"],"change_ids":selected,"range":{"start_sample":0,"end_sample":4800}})).unwrap();
    assert_eq!(preview["base_revision"], base);
    assert!(internal.get_project_overview().unwrap().tracks.is_empty());
    internal.agent_call("merge_work_branch",json!({"branch_id":branch["branch_id"],"expected_revision":base,"expected_branch_revision":current["revision"],"change_ids":selected})).unwrap();
    let state = external.get_project_overview().unwrap();
    assert_eq!(state.tracks.len(), 1);
    assert_eq!(state.tracks[0].track_id, bass);
    assert_eq!(external.agent_call("merge_work_branch",json!({"branch_id":branch["branch_id"],"expected_revision":base,"expected_branch_revision":current["revision"]})).unwrap_err().code(),ToolErrorCode::StaleDraft);
}

#[test]
fn readonly_principal_cannot_adopt_a_safe_draft() {
    let (service, external, _) = api();
    let proposal = external
        .propose_commands(track(TrackId::from_uuid(Uuid::new_v4())), None)
        .unwrap();
    let readonly = ToolApi::new_with_draft_store(
        service,
        "external",
        PermissionLevel::ReadOnly,
        None,
        external.draft_store(),
    );
    assert_eq!(
        readonly
            .agent_call("adopt_draft", json!({"draft_id":proposal.draft_id}))
            .unwrap_err()
            .code(),
        ToolErrorCode::PermissionDenied
    );
    assert!(external.get_project_overview().unwrap().tracks.is_empty());
}

#[test]
fn save_failure_returns_applied_commit_state_instead_of_retrying_the_edit() {
    let (service, _, _) = api();
    let directory = tempfile::tempdir().unwrap();
    let blocked = directory.path().join("not-a-directory");
    std::fs::write(&blocked, b"blocked save target").unwrap();
    let api = ToolApi::new(
        service,
        "save-failure",
        PermissionLevel::ExecuteSafe,
        Some(float_tools::ProjectPersistence::new(&blocked, "test")),
    );
    let revision = api.get_project_overview().unwrap().revision;
    let result = api
        .agent_call(
            "execute_commands",
            json!({"batch":track(TrackId::from_uuid(Uuid::new_v4())),"expected_revision":revision}),
        )
        .unwrap_err();
    assert_eq!(result.code(), ToolErrorCode::PersistenceFailed);
    assert_eq!(result.details().get("commit_applied"), Some(&json!(true)));
    assert!(result.details()["history_entry_id"].is_u64());
    assert_eq!(
        result.details().get("before_revision"),
        Some(&json!(revision))
    );
    assert_eq!(
        result.details().get("after_revision"),
        Some(&json!(revision + 1))
    );
    let after = api.get_project_overview().unwrap();
    assert!(after.revision > revision);
    assert_eq!(after.tracks.len(), 1);

    std::fs::remove_file(&blocked).unwrap();
    std::fs::create_dir(&blocked).unwrap();
    api.agent_call("save_project", json!({})).unwrap();
    let after_save_retry = api.get_project_overview().unwrap();
    assert_eq!(after_save_retry.revision, after.revision);
    assert_eq!(after_save_retry.tracks.len(), 1);
}

#[test]
fn proposal_and_preview_revision_fences_are_published_and_enforced() {
    let (service, _, _) = api();
    let api = ToolApi::new(
        service,
        "revision-fence",
        PermissionLevel::ExecuteSafe,
        None,
    );
    let revision = api.get_project_overview().unwrap().revision;
    let stale = api
        .agent_call(
            "propose_commands",
            json!({
                "batch": track(TrackId::from_uuid(Uuid::new_v4())),
                "expected_revision": revision + 1
            }),
        )
        .unwrap_err();
    assert_eq!(stale.code(), ToolErrorCode::StaleDraft);

    let preview_track = TrackId::from_uuid(Uuid::new_v4());
    let proposal = api.propose_commands(track(preview_track), None).unwrap();
    let rendered = api
        .agent_call(
            "render_preview",
            json!({
                "draft_id": proposal.draft_id,
                "range": {"start_sample": 0, "end_sample": 480},
                "expected_revision": revision,
                "target": {"type":"track", "track_id": preview_track}
            }),
        )
        .unwrap();
    assert_eq!(rendered["source_revision"], json!(revision));
    assert_eq!(rendered["audio_frames"], json!(480));
    assert!(rendered.get("audio").is_none());
    let rejected_without_draft = api
        .agent_call(
            "render_preview",
            json!({
                "range": {"start_sample": 0, "end_sample": 480},
                "expected_revision": revision
            }),
        )
        .unwrap_err();
    assert_eq!(rejected_without_draft.code(), ToolErrorCode::Validation);
    let rejected_stale = api
        .agent_call(
            "render_preview",
            json!({
                "draft_id": proposal.draft_id,
                "range": {"start_sample": 0, "end_sample": 480},
                "expected_revision": revision + 1
            }),
        )
        .unwrap_err();
    assert_eq!(rejected_stale.code(), ToolErrorCode::StaleDraft);
    let stale = api
        .agent_call(
            "compare_preview",
            json!({
                "draft_id": proposal.draft_id,
                "range": {"start_sample": 0, "end_sample": 480},
                "expected_revision": revision + 1
            }),
        )
        .unwrap_err();
    assert_eq!(stale.code(), ToolErrorCode::StaleDraft);

    let schema = api
        .agent_call(
            "get_agent_tool_schema",
            json!({"method":"propose_commands"}),
        )
        .unwrap();
    assert!(schema.to_string().contains("expected_revision"));
    let schema = api
        .agent_call("get_agent_tool_schema", json!({"method":"compare_preview"}))
        .unwrap();
    assert!(schema.to_string().contains("expected_revision"));
    let preview_schema = api
        .agent_call("get_agent_tool_schema", json!({"method":"render_preview"}))
        .unwrap();
    let properties = preview_schema["parameters"]["properties"]
        .as_object()
        .unwrap();
    for field in ["draft_id", "target", "expected_revision"] {
        assert!(
            properties.contains_key(field),
            "missing schema property {field}"
        );
    }
    assert!(
        properties["target"]["description"]
            .as_str()
            .unwrap()
            .contains("Draft-only")
    );
    assert!(
        preview_schema["description"]
            .as_str()
            .unwrap()
            .contains("range only")
    );
    let required = preview_schema["parameters"]["required"].as_array().unwrap();
    assert_eq!(required, &[json!("range")]);
    let legacy = api
        .agent_call(
            "render_preview",
            json!({"range":{"start_sample":0,"end_sample":480}}),
        )
        .unwrap();
    assert_eq!(legacy["source_revision"], json!(revision));
    let invalid = api
        .agent_call(
            "render_preview",
            json!({"range":{"start_sample":0,"end_sample":480},"target":{"type":"track","track_id":Uuid::new_v4()}}),
        )
        .unwrap_err();
    assert_eq!(invalid.code(), ToolErrorCode::Validation);
}
