//! Template snapshots preserve payloads without inheriting source session state.

use float_core::{
    MediaAsset, MediaId, MediaStorageMode, MixerState, Project, ProjectId, ProjectMeta, TempoMap,
    TimeSignature,
};
use float_persist::{TemplateCopyError, copy_project_snapshot};

fn project(pool: Vec<MediaAsset>) -> Project {
    Project::new(
        ProjectMeta::new(
            float_persist::SCHEMA_VERSION,
            ProjectId::from_uuid(uuid::Uuid::new_v4()),
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![],
        MixerState::default(),
        pool,
    )
    .unwrap()
}

#[test]
fn copy_has_fresh_identity_and_no_source_session_or_history() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    std::fs::create_dir(&source).unwrap();
    std::fs::create_dir(source.join(".floatdaw")).unwrap();
    std::fs::write(source.join(".floatdaw/automation.json"), "secret").unwrap();
    std::fs::write(source.join("history.jsonl"), "source history").unwrap();
    let original = project(vec![]);
    let destination = root.path().join("copy");
    let copied = copy_project_snapshot(&source, &original, &destination, "test").unwrap();
    assert_ne!(copied.meta().project_id(), original.meta().project_id());
    assert!(!destination.join(".floatdaw").exists());
    assert!(!destination.join("history.jsonl").exists());
    assert!(
        float_persist::load_project(&destination)
            .into_loaded()
            .is_some()
    );
    assert_eq!(
        std::fs::read_to_string(source.join(".floatdaw/automation.json")).unwrap(),
        "secret"
    );
}

#[test]
fn copies_external_original_and_proxy_into_self_contained_project() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    std::fs::create_dir(&source).unwrap();
    let original = root.path().join("external.wav");
    std::fs::write(&original, b"original").unwrap();
    std::fs::write(source.join("proxy.wav"), b"proxy").unwrap();
    let asset = MediaAsset::new(
        MediaId::from_uuid(uuid::Uuid::new_v4()),
        Some(original.to_string_lossy().into_owned()),
        "proxy.wav",
        "fixture",
        MediaStorageMode::ExternalOriginalWithProxy,
    );
    let copied = copy_project_snapshot(
        &source,
        &project(vec![asset]),
        &root.path().join("copy"),
        "test",
    )
    .unwrap();
    let asset = &copied.pool()[0];
    assert!(!std::path::Path::new(asset.original_ref().unwrap()).is_absolute());
    assert_eq!(
        std::fs::read(root.path().join("copy").join(asset.original_ref().unwrap())).unwrap(),
        b"original"
    );
    assert_eq!(asset.storage_mode(), MediaStorageMode::CopiedOriginal);
}

#[test]
fn existing_destination_is_never_replaced_and_failed_copy_is_removed() {
    let root = tempfile::tempdir().unwrap();
    let existing = root.path().join("existing");
    std::fs::create_dir(&existing).unwrap();
    std::fs::write(existing.join("keep"), "keep").unwrap();
    assert!(matches!(
        copy_project_snapshot(root.path(), &project(vec![]), &existing, "test"),
        Err(TemplateCopyError::DestinationExists)
    ));
    assert_eq!(
        std::fs::read_to_string(existing.join("keep")).unwrap(),
        "keep"
    );
    let asset = MediaAsset::new(
        MediaId::from_uuid(uuid::Uuid::new_v4()),
        None,
        "missing.wav",
        "fixture",
        MediaStorageMode::ProxyOnlyRecovered,
    );
    let failed = root.path().join("failed");
    assert!(copy_project_snapshot(root.path(), &project(vec![asset]), &failed, "test").is_err());
    assert!(!failed.exists());
}

#[test]
fn missing_original_uses_proxy_but_escaping_proxy_is_rejected() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("proxy.wav"), b"proxy").unwrap();
    let asset = MediaAsset::new(
        MediaId::from_uuid(uuid::Uuid::new_v4()),
        Some("gone.wav".into()),
        "proxy.wav",
        "fixture",
        MediaStorageMode::ExternalOriginalWithProxy,
    );
    let copied = copy_project_snapshot(
        &source,
        &project(vec![asset]),
        &root.path().join("copy"),
        "test",
    )
    .unwrap();
    assert_eq!(
        copied.pool()[0].storage_mode(),
        MediaStorageMode::ProxyOnlyRecovered
    );
    assert!(copied.pool()[0].original_ref().is_none());
    std::fs::write(root.path().join("outside.wav"), b"outside").unwrap();
    let escaping = MediaAsset::new(
        MediaId::from_uuid(uuid::Uuid::new_v4()),
        None,
        "../outside.wav",
        "fixture",
        MediaStorageMode::ProxyOnlyRecovered,
    );
    assert!(
        copy_project_snapshot(
            &source,
            &project(vec![escaping]),
            &root.path().join("escape"),
            "test"
        )
        .is_err()
    );
    assert!(!root.path().join("escape").exists());
}
