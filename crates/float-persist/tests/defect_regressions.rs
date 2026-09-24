//! Regression tests for persistence defects found in the repo-wide issue sweep.

use std::fs;
use std::path::Path;

use float_core::{
    MixerState, Project, ProjectId, ProjectMeta, ProjectRevision, StateBlobRef, TempoMap,
    TimeSignature, Track, TrackId, TrackKind,
};
use float_persist::{
    HistoryActorLog, HistoryLogRecord, HistoryLogWriter, JournalRecord, LoadDecision,
    REFINE_JOURNAL_SCHEMA_VERSION, SaveControl, SaveStep, append_history_record,
    append_journal_record, deserialize_project_json, load_plugin_state, load_project,
    read_gc_ledger, read_history_log, read_journal_log, run_gc, save_project,
    save_project_with_observer, stage_file,
};
use serde_json::Value;
use tempfile::TempDir;
use uuid::Uuid;

fn id(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn project(track_name: &str) -> Project {
    let sample_rate = 48_000;
    let meta = ProjectMeta::new(
        float_persist::SCHEMA_VERSION,
        ProjectId::from_uuid(id(1)),
        sample_rate,
        TempoMap::constant(sample_rate, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    Project::new(
        meta,
        vec![Track::new(
            TrackId::from_uuid(id(2)),
            TrackKind::Audio,
            track_name,
        )],
        MixerState::default(),
        Vec::new(),
    )
    .unwrap()
}

fn project_with_pool(proxy_ref: &str) -> Project {
    let sample_rate = 48_000;
    let meta = ProjectMeta::new(
        float_persist::SCHEMA_VERSION,
        ProjectId::from_uuid(id(1)),
        sample_rate,
        TempoMap::constant(sample_rate, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    Project::new(
        meta,
        Vec::new(),
        MixerState::default(),
        vec![float_core::MediaAsset::new(
            float_core::MediaId::from_uuid(id(10)),
            None,
            proxy_ref,
            "hash",
            float_core::MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap()
}

fn history_record(entry_id: u64) -> HistoryLogRecord {
    HistoryLogRecord {
        entry_id,
        revision: entry_id,
        actor: HistoryActorLog::User,
        label: format!("entry {entry_id}"),
        command_kinds: vec!["add_track".to_owned()],
        timestamp: entry_id as i64,
    }
}

fn journal_record(timestamp_ms: i64) -> JournalRecord {
    JournalRecord {
        schema_version: REFINE_JOURNAL_SCHEMA_VERSION,
        draft_id: Uuid::new_v4(),
        parent_draft_id: None,
        routing: None,
        batch: float_core::Batch::new("draft", Vec::new()),
        analysis_before: None,
        analysis_after: None,
        preference: float_core::PreferenceAction::Adopted,
        intent_ref: None,
        session_id: "session".to_owned(),
        timestamp_ms,
    }
}

fn append_torn_tail(path: &Path) {
    let mut bytes = fs::read(path).unwrap();
    bytes.extend_from_slice(b"deadbeef {\"entry_id\":");
    fs::write(path, bytes).unwrap();
}

/// Projects written while `SCHEMA_VERSION` was 7 (meter map, before plug-in bus
/// ports) must still open; the envelope is structurally a subset of v8/v9.
#[test]
fn schema_seven_project_loads_through_decode_and_manifest_check() {
    let dir = TempDir::new().unwrap();
    save_project(dir.path(), &project("v7"), ProjectRevision::new(4), "test").unwrap();

    let project_path = dir.path().join("project.json");
    let mut document: Value = serde_json::from_slice(&fs::read(&project_path).unwrap()).unwrap();
    document["schema_version"] = Value::from(7_u32);
    let legacy = serde_json::to_vec_pretty(&document).unwrap();
    let loaded = deserialize_project_json(&legacy).expect("a schema 7 project decodes");
    assert_eq!(
        loaded.project().meta().schema_version(),
        float_persist::SCHEMA_VERSION
    );

    // A schema 7 manifest committed exactly these bytes.
    fs::write(&project_path, &legacy).unwrap();
    let manifest_path = dir.path().join("manifests/current.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    manifest["schema_version"] = Value::from(7_u32);
    manifest["project_json_hash"] = Value::from(blake3::hash(&legacy).to_hex().to_string());
    fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let outcome = load_project(dir.path());
    assert_eq!(outcome.decision(), &LoadDecision::UseCurrent);
    assert_eq!(
        outcome.loaded().unwrap().revision(),
        ProjectRevision::new(4)
    );
}

/// A corrupt `project.json` must never replace the only valid backup generation.
/// Before the fix a kill right after `PreserveBackup` left both files corrupt.
#[test]
fn corrupt_current_project_never_overwrites_valid_backup() {
    let dir = TempDir::new().unwrap();
    save_project(dir.path(), &project("r1"), ProjectRevision::new(1), "test").unwrap();
    save_project(dir.path(), &project("r2"), ProjectRevision::new(2), "test").unwrap();
    fs::write(dir.path().join("project.json"), b"{ not json").unwrap();

    let error = save_project_with_observer(
        dir.path(),
        &project("r3"),
        ProjectRevision::new(3),
        "test",
        0,
        &mut |step| {
            if step == SaveStep::PreserveBackup {
                SaveControl::Abort
            } else {
                SaveControl::Continue
            }
        },
    )
    .unwrap_err();
    assert!(matches!(error, float_persist::SaveError::Aborted { .. }));

    let outcome = load_project(dir.path());
    assert!(
        matches!(outcome.decision(), LoadDecision::UseProjectBak { .. }),
        "{:?}",
        outcome.decision()
    );
    assert_eq!(
        outcome.loaded().unwrap().revision(),
        ProjectRevision::new(1)
    );
}

/// Plug-in state references come from `project.json`; they must never name a path.
#[test]
fn plugin_state_reference_cannot_escape_the_blob_directory() {
    let dir = TempDir::new().unwrap();
    let outside = dir.path().join("outside.bin");
    fs::write(&outside, b"secret").unwrap();
    let project_dir = dir.path().join("project");
    fs::create_dir_all(project_dir.join("blobs/plugin_state")).unwrap();

    for hash in [
        "../../../outside.bin".to_owned(),
        outside.to_string_lossy().into_owned(),
        "ABCDEF".to_owned(),
    ] {
        let error = load_plugin_state(&project_dir, &StateBlobRef { hash }).unwrap_err();
        let float_persist::SaveError::Io { source, .. } = error else {
            panic!("expected an I/O validation error");
        };
        assert_eq!(source.kind(), std::io::ErrorKind::InvalidInput);
    }
}

/// Staged payload references are project-relative and may not escape `staging/`.
#[test]
fn staged_reference_cannot_escape_the_staging_directory() {
    let dir = TempDir::new().unwrap();
    let project_dir = dir.path().join("project");
    fs::create_dir_all(&project_dir).unwrap();
    let absolute = dir.path().join("absolute.wav");
    for reference in [
        "../../escaped.wav",
        absolute.to_str().unwrap(),
        "",
        "media/../x.wav",
    ] {
        assert!(stage_file(&project_dir, reference, b"payload").is_err());
    }
    assert!(!dir.path().join("escaped.wav").exists());
    assert!(!absolute.exists());
    assert!(stage_file(&project_dir, "media/proxy/ok.wav", b"payload").is_ok());
}

/// A torn final history line (crash mid-append) must not swallow later records.
#[test]
fn history_append_after_torn_tail_keeps_new_records_readable() {
    let dir = TempDir::new().unwrap();
    append_history_record(dir.path(), &history_record(1)).unwrap();
    append_torn_tail(&dir.path().join("history.jsonl"));

    append_history_record(dir.path(), &history_record(2)).unwrap();
    let read = read_history_log(dir.path());
    assert_eq!(
        read.records.iter().map(|r| r.entry_id).collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert!(!read.truncated);
}

/// The background writer used by the engine must also cut a torn tail first.
#[test]
fn history_writer_after_torn_tail_keeps_new_records_readable() {
    let dir = TempDir::new().unwrap();
    append_history_record(dir.path(), &history_record(1)).unwrap();
    append_torn_tail(&dir.path().join("history.jsonl"));
    {
        let writer = HistoryLogWriter::open(dir.path()).unwrap();
        assert!(writer.append(&history_record(2)));
        assert!(writer.flush());
    }
    let read = read_history_log(dir.path());
    assert_eq!(
        read.records.iter().map(|r| r.entry_id).collect::<Vec<_>>(),
        vec![1, 2]
    );
}

/// Same torn-tail rule for the refinement journal.
#[test]
fn journal_append_after_torn_tail_keeps_new_records_readable() {
    let dir = TempDir::new().unwrap();
    append_journal_record(dir.path(), &journal_record(1)).unwrap();
    append_torn_tail(&dir.path().join("refine_journal.jsonl"));
    append_journal_record(dir.path(), &journal_record(2)).unwrap();
    let read = read_journal_log(dir.path());
    assert_eq!(
        read.records
            .iter()
            .map(|r| r.timestamp_ms)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
}

/// A torn GC ledger append must not block every later sweep (fail closed forever).
#[test]
fn gc_ledger_append_after_torn_tail_keeps_gc_usable() {
    let dir = TempDir::new().unwrap();
    for reference in ["media/proxy/a.wav", "media/proxy/b.wav"] {
        let path = dir.path().join(reference);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"data").unwrap();
    }
    save_project(
        dir.path(),
        &project_with_pool("media/proxy/a.wav"),
        ProjectRevision::new(1),
        "test",
    )
    .unwrap();
    save_project(
        dir.path(),
        &project_with_pool("media/proxy/b.wav"),
        ProjectRevision::new(2),
        "test",
    )
    .unwrap();
    let ledger = dir.path().join("gc/ledger.jsonl");
    let mut bytes = fs::read(&ledger).unwrap();
    bytes.extend_from_slice(b"{\"reference\":\"media/pro");
    fs::write(&ledger, bytes).unwrap();

    save_project(
        dir.path(),
        &project_with_pool("media/proxy/a.wav"),
        ProjectRevision::new(3),
        "test",
    )
    .unwrap();
    assert_eq!(read_gc_ledger(dir.path()).len(), 2);
    run_gc(dir.path(), 1_000_000, 0).expect("a torn ledger tail must not block GC");
}

/// Rewriting the GC ledger must be an atomic replace, never an in-place truncate.
#[cfg(unix)]
#[test]
fn gc_ledger_rewrite_replaces_the_file_atomically() {
    use std::os::unix::fs::MetadataExt;

    let dir = TempDir::new().unwrap();
    for reference in ["media/proxy/a.wav", "media/proxy/b.wav"] {
        let path = dir.path().join(reference);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"data").unwrap();
    }
    save_project(
        dir.path(),
        &project_with_pool("media/proxy/a.wav"),
        ProjectRevision::new(1),
        "test",
    )
    .unwrap();
    save_project(
        dir.path(),
        &project_with_pool("media/proxy/b.wav"),
        ProjectRevision::new(2),
        "test",
    )
    .unwrap();
    let ledger = dir.path().join("gc/ledger.jsonl");
    let before = fs::metadata(&ledger).unwrap().ino();
    let report = run_gc(dir.path(), 1_000_000, 0).unwrap();
    assert_eq!(report.kept_in_grace.len() + report.kept_live.len(), 1);
    let after = fs::metadata(&ledger).unwrap().ino();
    assert_ne!(before, after, "ledger was rewritten in place");
    assert_eq!(read_gc_ledger(dir.path()).len(), 1);
    assert!(!dir.path().join("gc/ledger.jsonl.tmp").exists());
}
