//! Windows persistence must work without an application longPathAware manifest.
#![cfg(windows)]

use std::{
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use float_core::{
    MixerState, Project, ProjectId, ProjectMeta, ProjectRevision, TempoMap, TimeSignature,
};
use float_persist::{
    container, latest_valid_autosave, load_plugin_state, save_project, store_plugin_state,
    write_autosave,
};

fn project() -> Project {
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
        vec![],
    )
    .unwrap()
}

fn path_with_units(parent: &Path, units: usize) -> PathBuf {
    let prefix_units = parent.as_os_str().encode_wide().count() + 1;
    let path = parent.join("曲".repeat(units.checked_sub(prefix_units).unwrap()));
    assert_eq!(
        std::path::absolute(&path)
            .unwrap()
            .as_os_str()
            .encode_wide()
            .count(),
        units
    );
    path
}

fn blob_at_path_length(units: usize) {
    let temporary = tempfile::tempdir().unwrap();
    let path = path_with_units(temporary.path(), units);
    let state = store_plugin_state(&path, b"native state").unwrap();
    assert_eq!(load_plugin_state(&path, &state).unwrap(), b"native state");
}

#[test]
fn blob_project_path_133_units() {
    blob_at_path_length(133);
}

#[test]
fn blob_project_path_134_units() {
    blob_at_path_length(134);
}

#[test]
fn autosave_long_path() {
    let temporary = tempfile::tempdir().unwrap();
    let path = path_with_units(temporary.path(), 238);
    let revision = ProjectRevision::new(3);
    let written = write_autosave(&path, &project(), revision, "test", 1, 2).unwrap();
    let recovered = latest_valid_autosave(&path).unwrap();
    assert_eq!(recovered.path, written);
    assert_eq!(recovered.revision, revision);
}

#[test]
fn long_single_file_container_publication_and_reopen() {
    let temporary = tempfile::tempdir().unwrap();
    let work = temporary.path().join("source");
    let parent = path_with_units(temporary.path(), 238);
    std::fs::create_dir(&parent).unwrap();
    let document = parent.join("長い名前の曲.floatproj");
    let reopened_root = parent.join("reopened");
    let project = project();
    save_project(&work, &project, ProjectRevision::new(1), "test").unwrap();
    container::pack_new_container(&work, &document).unwrap();
    save_project(&work, &project, ProjectRevision::new(2), "test").unwrap();
    container::pack_container(&work, &document).unwrap();
    let reopened = container::open_container(&document, &reopened_root).unwrap();
    let loaded = float_persist::load_project(reopened.work_dir);
    assert_eq!(loaded.loaded().unwrap().revision(), ProjectRevision::new(2));
}
