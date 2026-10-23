//! Public ToolApi contract for durable asynchronous project analysis.

use float_core::{
    MixerState, PermissionLevel, Project, ProjectId, ProjectMeta, ProjectRevision, TempoMap,
    TimeSignature,
};
use float_engine::{EngineService, EngineServiceThread};
use float_tools::{ProjectPersistence, ToolApi};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

fn api(project_dir: &std::path::Path, session: &str) -> ToolApi {
    api_with_options(Some(project_dir), session, PermissionLevel::ProposeOnly)
}

fn api_with_persistence(project_dir: Option<&std::path::Path>, session: &str) -> ToolApi {
    api_with_options(project_dir, session, PermissionLevel::ProposeOnly)
}

fn api_with_options(
    project_dir: Option<&std::path::Path>,
    session: &str,
    permission: PermissionLevel,
) -> ToolApi {
    api_with_project_id(
        project_dir,
        session,
        permission,
        ProjectId::from_uuid(Uuid::new_v4()),
    )
}

fn api_with_project_id(
    project_dir: Option<&std::path::Path>,
    session: &str,
    permission: PermissionLevel,
    project_id: ProjectId,
) -> ToolApi {
    let service = engine_service(project_id);
    ToolApi::new(
        service,
        session,
        permission,
        project_dir.map(|dir| ProjectPersistence::new(dir, "test")),
    )
}

fn engine_service(project_id: ProjectId) -> Arc<EngineServiceThread> {
    let sample_rate = 48_000;
    let project = Project::new(
        ProjectMeta::new(
            1,
            project_id,
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![],
        MixerState::default(),
        vec![],
    )
    .unwrap();
    let engine =
        EngineService::new(float_core::CommandBus::new(project), HashMap::new(), 32).unwrap();
    let (service, runtime) = EngineServiceThread::spawn(engine).unwrap();
    drop(runtime);
    Arc::new(service)
}

#[test]
fn persisted_job_is_scoped_to_live_project_id_when_directory_is_reused() {
    let project_dir = tempfile::tempdir().unwrap();
    let project_id = ProjectId::from_uuid(Uuid::new_v4());
    let original = api_with_project_id(
        Some(project_dir.path()),
        "original",
        PermissionLevel::ProposeOnly,
        project_id,
    );
    let started = original
        .agent_call(
            "start_analysis_job",
            json!({"range":{"start_sample":0,"end_sample":512}}),
        )
        .unwrap();
    let completed = poll_terminal(&original, &started["job_id"]);
    assert_eq!(completed["status"], "completed");
    assert_eq!(completed["result_source"], "worker_output");
    drop(original);

    std::fs::create_dir(project_dir.path().join("child")).unwrap();
    let alias = project_dir.path().join("child").join("..");
    let reopened = api_with_project_id(
        Some(&alias),
        "reused-directory",
        PermissionLevel::ProposeOnly,
        ProjectId::from_uuid(Uuid::new_v4()),
    );
    assert_eq!(
        reopened
            .agent_call(
                "get_analysis_job_status",
                json!({"job_id":started["job_id"]})
            )
            .unwrap_err()
            .code(),
        float_tools::ToolErrorCode::NotFound
    );
}

#[test]
fn completed_job_survives_public_api_restart_with_same_project_id() {
    let parent = tempfile::tempdir().unwrap();
    let project_dir = parent.path().join("project");
    std::fs::create_dir(&project_dir).unwrap();
    let project_id = ProjectId::from_uuid(Uuid::new_v4());
    let sample_rate = 48_000;
    let project = Project::new(
        ProjectMeta::new(
            1,
            project_id,
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![],
        MixerState::default(),
        vec![],
    )
    .unwrap();
    float_persist::save_project(&project_dir, &project, ProjectRevision::ZERO, "test").unwrap();
    let original = api_with_project_id(
        Some(&project_dir),
        "original",
        PermissionLevel::ProposeOnly,
        project_id,
    );
    let started = original
        .agent_call(
            "start_analysis_job",
            json!({"range":{"start_sample":0,"end_sample":512}}),
        )
        .unwrap();
    let completed = poll_terminal(&original, &started["job_id"]);
    assert_eq!(completed["status"], "completed");
    drop(original);

    let archive = parent.path().join("project.floatproj");
    float_persist::container::pack_container(&project_dir, &archive).unwrap();
    let extracted =
        float_persist::container::open_container(&archive, &parent.path().join("opened"))
            .unwrap()
            .work_dir;
    let restored_project_id = float_persist::load_project(&extracted)
        .into_loaded()
        .unwrap()
        .project()
        .meta()
        .project_id();
    assert_eq!(restored_project_id, project_id);
    let reopened = api_with_project_id(
        Some(&extracted),
        "reopened",
        PermissionLevel::ProposeOnly,
        restored_project_id,
    );
    let recovered = reopened
        .agent_call(
            "get_analysis_job_status",
            json!({"job_id":started["job_id"]}),
        )
        .unwrap();
    assert_eq!(recovered["status"], "completed");
    assert_eq!(recovered["recovered"], true);
    assert_eq!(recovered["result_source"], "persisted_record");
    assert_eq!(recovered["result_verification"], "not_reverified");
}

#[test]
fn unavailable_project_snapshot_rejects_jobs_without_creating_a_journal() {
    let project_dir = tempfile::tempdir().unwrap();
    let service = engine_service(ProjectId::from_uuid(Uuid::new_v4()));
    service.shutdown_shared().unwrap();
    let api = ToolApi::new(
        service,
        "unavailable-project",
        PermissionLevel::ProposeOnly,
        Some(ProjectPersistence::new(project_dir.path(), "test")),
    );

    let start_error = api
        .agent_call(
            "start_analysis_job",
            json!({"range":{"start_sample":0,"end_sample":512}}),
        )
        .unwrap_err();
    assert_eq!(start_error.code(), float_tools::ToolErrorCode::NotAvailable);
    let poll_error = api
        .agent_call(
            "get_analysis_job_status",
            json!({"job_id":Uuid::new_v4().to_string()}),
        )
        .unwrap_err();
    assert_eq!(poll_error.code(), float_tools::ToolErrorCode::NotAvailable);
    assert!(!project_dir.path().join(".floatdaw-analysis-jobs").exists());
}

#[test]
fn service_disconnection_after_binding_rejects_start_before_journaling() {
    let project_dir = tempfile::tempdir().unwrap();
    let service = engine_service(ProjectId::from_uuid(Uuid::new_v4()));
    let api = ToolApi::new(
        Arc::clone(&service),
        "disconnected-project",
        PermissionLevel::ProposeOnly,
        Some(ProjectPersistence::new(project_dir.path(), "test")),
    );
    service.shutdown_shared().unwrap();

    let error = api
        .agent_call(
            "start_analysis_job",
            json!({"range":{"start_sample":0,"end_sample":512}}),
        )
        .unwrap_err();
    assert_eq!(error.code(), float_tools::ToolErrorCode::Internal);
    assert!(!project_dir.path().join(".floatdaw-analysis-jobs").exists());
}

fn poll_terminal(api: &ToolApi, job_id: &Value) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let status = api
            .agent_call("get_analysis_job_status", json!({"job_id": job_id}))
            .unwrap();
        if matches!(
            status["status"].as_str(),
            Some("completed" | "failed" | "interrupted")
        ) {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "analysis job did not settle: {status}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn shared_tool_api_job_survives_new_session_and_service() {
    let project_dir = tempfile::tempdir().unwrap();
    let project_id = ProjectId::from_uuid(Uuid::new_v4());
    let first = api_with_project_id(
        Some(project_dir.path()),
        "first-session",
        PermissionLevel::ProposeOnly,
        project_id,
    );
    let started_at = Instant::now();
    let started = first
        .agent_call(
            "start_analysis_job",
            json!({"range":{"start_sample":0,"end_sample":512}}),
        )
        .unwrap();
    assert!(started_at.elapsed() < Duration::from_secs(2));
    assert_eq!(started["durable"], true);
    assert!(started["job_id"].as_str().is_some());

    std::fs::create_dir(project_dir.path().join("child")).unwrap();
    let alias = project_dir.path().join("child").join("..");
    let reopened = api_with_project_id(
        Some(&alias),
        "reconnected-session",
        PermissionLevel::ProposeOnly,
        project_id,
    );
    let result = poll_terminal(&reopened, &started["job_id"]);
    assert_eq!(result["status"], "completed");
    assert_eq!(result["scope"], "project_mix");
    assert_eq!(result["result"]["range"]["start_sample"], 0);
    assert_eq!(result["result"]["range"]["end_sample"], 512);
    assert_eq!(result["result"]["project_end_sample"], 0);
    assert_eq!(result["result"]["revision"], 0);
    assert!(result["current_revision"].is_null());
    assert_eq!(result["result"]["fidelity"]["status"], "full");
    assert_eq!(result["result"]["truncated"], false);
    assert_eq!(result["recovered"], false);
    assert_eq!(result["result_source"], "worker_output");
}

#[test]
fn analysis_job_catalog_is_closed_and_job_ids_are_project_scoped() {
    let first_dir = tempfile::tempdir().unwrap();
    let other_dir = tempfile::tempdir().unwrap();
    let first = api(first_dir.path(), "first");
    let other = api(other_dir.path(), "other");
    let catalog = first.agent_call("get_agent_tools", json!({})).unwrap();
    assert!(
        catalog
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["method"] == "start_analysis_job")
    );
    assert!(
        catalog
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["method"] == "get_analysis_job_status")
    );
    let first_job = first
        .agent_call(
            "start_analysis_job",
            json!({"range":{"start_sample":0,"end_sample":512}}),
        )
        .unwrap();
    assert_eq!(
        other
            .agent_call(
                "get_analysis_job_status",
                json!({"job_id":first_job["job_id"]}),
            )
            .unwrap_err()
            .code(),
        float_tools::ToolErrorCode::NotFound
    );
    assert_eq!(
        other
            .agent_call("get_analysis_job_status", json!({"job_id":"not-a-uuid"}))
            .unwrap_err()
            .code(),
        float_tools::ToolErrorCode::Validation
    );
    assert_eq!(
        other
            .agent_call("get_analysis_job_status", json!({"job_id":Uuid::new_v4()}))
            .unwrap_err()
            .code(),
        float_tools::ToolErrorCode::NotFound
    );
}

#[test]
fn analysis_job_reports_ephemeral_storage_when_project_persistence_is_absent() {
    let api = api_with_persistence(None, "ephemeral");
    let started = api
        .agent_call("start_analysis_job", json!({"range":null}))
        .unwrap();
    assert_eq!(started["durable"], false);
    assert_eq!(started["durability"], "process_only");
}

#[test]
fn process_only_job_is_visible_to_a_fresh_api_on_the_same_service() {
    let project_id = ProjectId::from_uuid(Uuid::new_v4());
    let service = engine_service(project_id);
    let first = ToolApi::new(
        Arc::clone(&service),
        "first",
        PermissionLevel::ProposeOnly,
        None,
    );
    let observer = ToolApi::new(service, "observer", PermissionLevel::ProposeOnly, None);
    let started = first
        .agent_call(
            "start_analysis_job",
            json!({"range":{"start_sample":0,"end_sample":512}}),
        )
        .unwrap();
    assert_eq!(
        poll_terminal(&observer, &started["job_id"])["status"],
        "completed"
    );
}

#[test]
fn asynchronous_validation_failure_is_terminal_and_has_no_result() {
    let project_dir = tempfile::tempdir().unwrap();
    let api = api(project_dir.path(), "failed-analysis");
    assert_eq!(
        api.agent_call(
            "start_analysis_job",
            json!({"range":{"start_sample":512,"end_sample":512}}),
        )
        .unwrap_err()
        .code(),
        float_tools::ToolErrorCode::Validation
    );
    let started = api
        .agent_call(
            "start_analysis_job",
            json!({"range":{"start_sample":0,"end_sample":512}}),
        )
        .unwrap();
    assert_eq!(
        poll_terminal(&api, &started["job_id"])["status"],
        "completed"
    );
}

#[test]
fn analysis_job_arguments_reject_extra_fields() {
    let project_dir = tempfile::tempdir().unwrap();
    let api = api(project_dir.path(), "closed-schema");
    assert_eq!(
        api.agent_call(
            "start_analysis_job",
            json!({"range":null,"project_dir":"/tmp/elsewhere"}),
        )
        .unwrap_err()
        .code(),
        float_tools::ToolErrorCode::Validation
    );
    assert_eq!(
        api.agent_call(
            "get_analysis_job_status",
            json!({"job_id":Uuid::new_v4(),"range":null}),
        )
        .unwrap_err()
        .code(),
        float_tools::ToolErrorCode::Validation
    );
}

#[test]
fn persistence_failure_does_not_claim_durability_or_start_analysis() {
    let parent = tempfile::tempdir().unwrap();
    let project_path = parent.path().join("not-a-directory");
    std::fs::write(&project_path, b"blocked").unwrap();
    let api = api(&project_path, "persistence-failure");
    let error = api
        .agent_call("start_analysis_job", json!({"range":null}))
        .unwrap_err();
    assert_eq!(error.code(), float_tools::ToolErrorCode::NotAvailable);
    assert_eq!(error.details()["durability"], "unavailable");
}

#[test]
fn read_only_analysis_job_uses_the_existing_analysis_permission_path() {
    let project_dir = tempfile::tempdir().unwrap();
    let api = api_with_options(
        Some(project_dir.path()),
        "read-only-analysis",
        PermissionLevel::ReadOnly,
    );
    let range = float_tools::SampleRange {
        start_sample: 0,
        end_sample: 512,
    };
    let synchronous = api.analyze_project(Some(range)).unwrap();
    let started = api
        .agent_call(
            "start_analysis_job",
            json!({"range":{"start_sample":0,"end_sample":512}}),
        )
        .unwrap();
    let status = poll_terminal(&api, &started["job_id"]);
    assert_eq!(status["status"], "completed");
    assert_eq!(status["result"], serde_json::to_value(synchronous).unwrap());
}

#[test]
fn same_container_pack_reuses_a_completed_job_without_an_extra_save() {
    let parent = tempfile::tempdir().unwrap();
    let source = parent.path().join("source");
    std::fs::create_dir(&source).unwrap();
    let project_id = ProjectId::from_uuid(Uuid::new_v4());
    let service = engine_service(project_id);
    let snapshot = service.snapshot().unwrap();
    float_persist::save_project(&source, snapshot.project(), ProjectRevision::ZERO, "test")
        .unwrap();
    drop(snapshot);
    drop(service);
    let archive = parent.path().join("Song.floatproj");
    float_persist::container::pack_container(&source, &archive).unwrap();
    let archive_before = std::fs::read(&archive).unwrap();
    let work_root = parent.path().join("work");
    let first = float_persist::container::open_container(&archive, &work_root).unwrap();
    let original = api_with_project_id(
        Some(&first.work_dir),
        "original-container-session",
        PermissionLevel::ReadOnly,
        project_id,
    );
    let started = original
        .agent_call(
            "start_analysis_job",
            json!({"range":{"start_sample":0,"end_sample":512}}),
        )
        .unwrap();
    let completed = poll_terminal(&original, &started["job_id"]);
    assert_eq!(completed["status"], "completed");
    drop(original);
    assert_eq!(
        std::fs::read(&archive).unwrap(),
        archive_before,
        "analysis does not implicitly repack the user's project"
    );
    let second = float_persist::container::open_container(&archive, &work_root).unwrap();
    assert!(second.reused);
    assert_eq!(second.work_dir, first.work_dir);
    let reopened = api_with_project_id(
        Some(&second.work_dir),
        "new-container-session",
        PermissionLevel::ReadOnly,
        project_id,
    );
    let recovered = reopened
        .agent_call(
            "get_analysis_job_status",
            json!({"job_id":started["job_id"]}),
        )
        .unwrap();
    assert_eq!(recovered["status"], "completed");
    assert_eq!(recovered["result"], completed["result"]);
    assert_eq!(recovered["result_source"], "persisted_record");
    assert_eq!(recovered["result_verification"], "not_reverified");
}
