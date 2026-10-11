//! Phase 1 acceptance: crash point matrix, autosave→kill→recovery, history.jsonl CRC,
//! staging commit, manifest media references, and delayed GC.

use std::fs;
use std::path::Path;

use float_core::{
    Actor, ApplyContext, Batch, Command, CommandBus, InsertEffect, LoadPluginPreset, MediaAsset,
    MediaId, MediaStorageMode, MixerState, PermissionLevel, Project, ProjectId, ProjectMeta,
    ProjectRevision, TempoMap, TimeSignature, Timestamp, Track, TrackId, TrackKind,
};
use float_persist::{
    HistoryActorLog, HistoryLogRecord, LoadDecision, SAVE_STEPS, SaveControl, SaveStep,
    SessionGuard, SessionState, append_history_record, inspect_session, latest_valid_autosave,
    load_project, read_gc_ledger, read_history_log, record_recovery_plugin_state_candidates,
    repair_history_log, run_gc, save_project, save_project_with_observer, stage_file,
    store_plugin_state, write_autosave,
};
use tempfile::TempDir;
use uuid::Uuid;

fn id(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn project_with_media(track_name: &str, proxy_ref: &str) -> Project {
    let sample_rate = 48_000;
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(id(1)),
        sample_rate,
        TempoMap::constant(sample_rate, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let pool = vec![MediaAsset::new(
        MediaId::from_uuid(id(10)),
        Some("media/original/a.wav".to_owned()),
        proxy_ref,
        "hash-a",
        MediaStorageMode::CopiedOriginal,
    )];
    let tracks = vec![Track::new(
        TrackId::from_uuid(id(2)),
        TrackKind::Audio,
        track_name,
    )];
    Project::new(meta, tracks, MixerState::default(), pool).unwrap()
}

fn write_media_files(dir: &Path, proxy_ref: &str) {
    let proxy = dir.join(proxy_ref);
    fs::create_dir_all(proxy.parent().unwrap()).unwrap();
    fs::write(&proxy, b"proxy-bytes").unwrap();
    let original = dir.join("media/original/a.wav");
    fs::create_dir_all(original.parent().unwrap()).unwrap();
    fs::write(&original, b"original-bytes").unwrap();
}

/// v3.2 §4: kill after every save step; every outcome must match the defined matrix.
#[test]
fn crash_point_matrix_is_fully_defined() {
    for step in SAVE_STEPS {
        let dir = TempDir::new().unwrap();
        let proxy_ref = "media/proxy/a.wav";
        write_media_files(dir.path(), proxy_ref);

        // Generation 1 commits normally.
        let generation_1 = project_with_media("generation 1", proxy_ref);
        save_project(dir.path(), &generation_1, ProjectRevision::new(1), "test").unwrap();

        // Generation 2 is killed immediately after `step`.
        let generation_2 = project_with_media("generation 2", proxy_ref);
        let result = save_project_with_observer(
            dir.path(),
            &generation_2,
            ProjectRevision::new(2),
            "test",
            0,
            &mut |current| {
                if current == *step {
                    SaveControl::Abort
                } else {
                    SaveControl::Continue
                }
            },
        );
        assert!(result.is_err(), "abort after {step:?} must error");

        let outcome = load_project(dir.path());
        match step {
            // Before project.json is replaced the old committed pair must load.
            SaveStep::CommitStaging | SaveStep::WriteProjectTmp | SaveStep::PreserveBackup => {
                assert_eq!(
                    outcome.decision(),
                    &LoadDecision::UseCurrent,
                    "step {step:?}"
                );
                assert_eq!(
                    outcome.loaded().unwrap().project().tracks()[0].name(),
                    "generation 1",
                    "step {step:?}"
                );
            }
            // project.json replaced but manifest not yet: hash mismatch -> explicit .bak.
            SaveStep::ReplaceProject | SaveStep::WriteManifestTmp => {
                assert!(
                    matches!(outcome.decision(), LoadDecision::UseProjectBak { .. }),
                    "step {step:?} got {:?}",
                    outcome.decision()
                );
                assert_eq!(
                    outcome.loaded().unwrap().project().tracks()[0].name(),
                    "generation 1",
                    "step {step:?}"
                );
            }
            // Manifest replaced = commit point reached; the new generation must load.
            SaveStep::ReplaceManifest | SaveStep::RecordGc => {
                assert_eq!(
                    outcome.decision(),
                    &LoadDecision::UseCurrent,
                    "step {step:?}"
                );
                assert_eq!(
                    outcome.loaded().unwrap().project().tracks()[0].name(),
                    "generation 2",
                    "step {step:?}"
                );
            }
        }
        // Never a silent dead end.
        assert!(outcome.loaded().is_some(), "step {step:?}");
    }
}

/// v3 §13 Phase 1: autosave→強制終了→recovery が実テストで成功する。
#[test]
fn autosave_then_kill_then_recovery_succeeds() {
    let dir = TempDir::new().unwrap();
    let proxy_ref = "media/proxy/a.wav";
    write_media_files(dir.path(), proxy_ref);

    // Session opens, saves generation 1, autosaves newer unsaved work.
    let (guard, state) = SessionGuard::acquire(dir.path(), 100).unwrap();
    assert_eq!(state, SessionState::Clean);
    let saved = project_with_media("saved work", proxy_ref);
    save_project(dir.path(), &saved, ProjectRevision::new(1), "test").unwrap();
    let unsaved = project_with_media("unsaved newer work", proxy_ref);
    write_autosave(dir.path(), &unsaved, ProjectRevision::new(5), "test", 1, 10).unwrap();
    append_history_record(
        dir.path(),
        &HistoryLogRecord {
            entry_id: 5,
            revision: 5,
            actor: HistoryActorLog::User,
            label: "unsaved edit".to_owned(),
            command_kinds: vec!["set_track_param".to_owned()],
            timestamp: 200,
            undo_group: None,
        },
    )
    .unwrap();

    // Simulated kill: guard dropped without close().
    drop(guard);

    // Next open detects the unclean shutdown and finds the newer autosave.
    assert_eq!(inspect_session(dir.path()), SessionState::PreviousUnclean);
    let outcome = load_project(dir.path());
    assert_eq!(outcome.decision(), &LoadDecision::UseCurrent);
    let committed_revision = outcome.loaded().unwrap().revision().get();
    assert_eq!(committed_revision, 1);

    let candidate = latest_valid_autosave(dir.path()).unwrap();
    assert_eq!(candidate.revision.get(), 5);
    assert_eq!(
        candidate.loaded.project().tracks()[0].name(),
        "unsaved newer work"
    );

    // The history tail past the committed revision is the audit trail of lost work.
    let history = read_history_log(dir.path());
    let unreflected: Vec<_> = history
        .records
        .iter()
        .filter(|record| record.revision > committed_revision)
        .collect();
    assert_eq!(unreflected.len(), 1);
    assert_eq!(unreflected[0].label, "unsaved edit");

    // Recovery: adopt the autosave as the new current state, then close cleanly.
    let (guard, state) = SessionGuard::acquire(dir.path(), 300).unwrap();
    assert_eq!(state, SessionState::PreviousUnclean);
    save_project(
        dir.path(),
        candidate.loaded.project(),
        candidate.revision,
        "test",
    )
    .unwrap();
    let recovered = load_project(dir.path());
    assert_eq!(recovered.decision(), &LoadDecision::UseCurrent);
    assert_eq!(
        recovered.loaded().unwrap().project().tracks()[0].name(),
        "unsaved newer work"
    );
    guard.close().unwrap();
    assert_eq!(inspect_session(dir.path()), SessionState::Clean);
}

#[test]
fn live_session_owner_cannot_be_replaced_and_only_owner_marks_clean() {
    let dir = TempDir::new().unwrap();
    let (guard, state) = SessionGuard::acquire(dir.path(), 100).unwrap();
    assert_eq!(state, SessionState::Clean);

    let second = SessionGuard::acquire(dir.path(), 200);
    assert!(
        second.is_err(),
        "a live lock owner must reject a second open"
    );
    assert_eq!(inspect_session(dir.path()), SessionState::PreviousUnclean);

    guard.close().unwrap();
    assert_eq!(inspect_session(dir.path()), SessionState::Clean);
    let (next, state) = SessionGuard::acquire(dir.path(), 300).unwrap();
    assert_eq!(state, SessionState::Clean);
    next.close().unwrap();
}

/// v3 §8.1: history.jsonl 行単位CRC、破損行以降切り捨て。
#[test]
fn history_log_crc_detects_corruption_and_truncates_suffix() {
    let dir = TempDir::new().unwrap();
    for index in 0..3u64 {
        append_history_record(
            dir.path(),
            &HistoryLogRecord {
                entry_id: index,
                revision: index,
                actor: HistoryActorLog::Ai {
                    session_id: "session-a".to_owned(),
                },
                label: format!("entry {index}"),
                command_kinds: vec!["add_track".to_owned()],
                timestamp: index as i64,
                undo_group: None,
            },
        )
        .unwrap();
    }

    // Corrupt one byte inside the second record's JSON payload.
    let path = dir.path().join("history.jsonl");
    let mut bytes = fs::read(&path).unwrap();
    let second_line_start = bytes
        .iter()
        .position(|byte| *byte == b'\n')
        .map(|offset| offset + 1)
        .unwrap();
    bytes[second_line_start + 20] ^= 0xFF;
    fs::write(&path, &bytes).unwrap();

    let read = read_history_log(dir.path());
    assert!(read.truncated);
    assert_eq!(read.records.len(), 1);
    assert_eq!(read.records[0].label, "entry 0");

    // Repair truncates the corrupted suffix; appends work again afterwards.
    repair_history_log(dir.path()).unwrap();
    append_history_record(
        dir.path(),
        &HistoryLogRecord {
            entry_id: 9,
            revision: 9,
            actor: HistoryActorLog::User,
            label: "after repair".to_owned(),
            command_kinds: vec![],
            timestamp: 9,
            undo_group: None,
        },
    )
    .unwrap();
    let reread = read_history_log(dir.path());
    assert!(!reread.truncated);
    assert_eq!(reread.records.len(), 2);
    assert_eq!(reread.records[1].label, "after repair");
}

/// v3.1 §F.2: staged payloads are committed by the next save; manifest lists media.
#[test]
fn staging_commits_on_save_and_manifest_lists_required_media() {
    let dir = TempDir::new().unwrap();
    let proxy_ref = "media/proxy/staged.wav";
    stage_file(dir.path(), proxy_ref, b"staged-proxy").unwrap();
    assert!(!dir.path().join(proxy_ref).exists());

    let project = {
        let sample_rate = 48_000;
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(id(1)),
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let pool = vec![MediaAsset::new(
            MediaId::from_uuid(id(10)),
            None,
            proxy_ref,
            "hash-staged",
            MediaStorageMode::ExternalOriginalWithProxy,
        )];
        Project::new(meta, Vec::new(), MixerState::default(), pool).unwrap()
    };
    let result = save_project(dir.path(), &project, ProjectRevision::new(1), "test").unwrap();

    assert!(dir.path().join(proxy_ref).exists());
    assert_eq!(result.manifest().required_media().len(), 1);
    assert_eq!(result.manifest().required_media()[0].proxy_ref, proxy_ref);
    assert_eq!(result.manifest().required_media()[0].hash, "hash-staged");

    // Presence verification flags nothing when the file exists.
    let outcome = load_project(dir.path());
    assert_eq!(outcome.decision(), &LoadDecision::UseCurrent);
    assert!(outcome.media_issues().is_empty());

    // Deleting the proxy is detected at load, but the project still opens (resolver path).
    fs::remove_file(dir.path().join(proxy_ref)).unwrap();
    let outcome = load_project(dir.path());
    assert_eq!(outcome.decision(), &LoadDecision::UseCurrent);
    assert_eq!(outcome.media_issues().len(), 1);
    assert!(outcome.media_issues()[0].proxy_missing);
}

/// v3.1 §F.3: retired refs wait in the ledger, respect grace, autosave keeps refs alive.
#[test]
fn gc_is_delayed_and_respects_grace_and_autosave_references() {
    let dir = TempDir::new().unwrap();
    let old_proxy = "media/proxy/old.wav";
    let new_proxy = "media/proxy/new.wav";
    for reference in [old_proxy, new_proxy] {
        let path = dir.path().join(reference);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"data").unwrap();
    }

    let with_old = project_with_media("with old", old_proxy);
    save_project(dir.path(), &with_old, ProjectRevision::new(1), "test").unwrap();

    // Autosave still references the old proxy.
    write_autosave(
        dir.path(),
        &with_old,
        ProjectRevision::new(1),
        "test",
        1,
        10,
    )
    .unwrap();

    let with_new = project_with_media("with new", new_proxy);
    float_persist::save_project_with_observer(
        dir.path(),
        &with_new,
        ProjectRevision::new(2),
        "test",
        1_000,
        &mut |_| SaveControl::Continue,
    )
    .unwrap();

    let ledger = read_gc_ledger(dir.path());
    assert_eq!(ledger.len(), 1);
    assert_eq!(ledger[0].reference, old_proxy);

    // Alive via autosave: kept even when out of grace.
    let report = run_gc(dir.path(), 0, 10_000).unwrap();
    assert!(report.deleted.is_empty());
    assert_eq!(report.kept_live, vec![old_proxy.to_owned()]);
    assert!(dir.path().join(old_proxy).exists());

    // Remove the autosave reference; inside grace it still survives.
    for autosave in float_persist::list_autosaves(dir.path()) {
        fs::remove_file(autosave).unwrap();
    }
    // Rotate the backup away from the old media while preserving its retirement.
    save_project(dir.path(), &with_new, ProjectRevision::new(3), "test").unwrap();
    let report = run_gc(dir.path(), 1_000_000, 2_500).unwrap();
    assert_eq!(report.kept_in_grace, vec![old_proxy.to_owned()]);
    assert!(dir.path().join(old_proxy).exists());

    // Out of grace and after a later successful save: deleted.
    let report = run_gc(dir.path(), 1_000, 1_000_000).unwrap();
    assert_eq!(report.deleted, vec![old_proxy.to_owned()]);
    assert!(!dir.path().join(old_proxy).exists());
    assert!(read_gc_ledger(dir.path()).is_empty());
}

/// Autosave rotation keeps only the configured generation count.
#[test]
fn autosave_rotation_prunes_old_generations() {
    let dir = TempDir::new().unwrap();
    let proxy_ref = "media/proxy/a.wav";
    write_media_files(dir.path(), proxy_ref);
    let project = project_with_media("rotating", proxy_ref);
    for sequence in 0..15u64 {
        write_autosave(
            dir.path(),
            &project,
            ProjectRevision::new(sequence),
            "test",
            sequence,
            10,
        )
        .unwrap();
    }
    let files = float_persist::list_autosaves(dir.path());
    assert_eq!(files.len(), 10);
    let newest = latest_valid_autosave(dir.path()).unwrap();
    assert_eq!(newest.revision.get(), 14);
}

#[test]
fn autosave_reuses_only_an_identical_valid_latest_generation() {
    let dir = TempDir::new().unwrap();
    let proxy_ref = "media/proxy/a.wav";
    write_media_files(dir.path(), proxy_ref);
    let project = project_with_media("idle", proxy_ref);
    let first = write_autosave(
        dir.path(),
        &project,
        ProjectRevision::new(5),
        "test-v1",
        0,
        10,
    )
    .unwrap();

    // Twenty idle timer ticks preserve the original recovery point and slot count.
    for sequence in 1..=20 {
        let reused = write_autosave(
            dir.path(),
            &project,
            ProjectRevision::new(5),
            "test-v1",
            sequence,
            10,
        )
        .unwrap();
        assert_eq!(reused, first);
        assert_eq!(float_persist::list_autosaves(dir.path()).len(), 1);
    }
    assert_eq!(latest_valid_autosave(dir.path()).unwrap().revision.get(), 5);

    // Revision, project bytes, and envelope app version each participate in identity.
    let changed_revision = write_autosave(
        dir.path(),
        &project,
        ProjectRevision::new(6),
        "test-v1",
        21,
        10,
    )
    .unwrap();
    assert_ne!(changed_revision, first);
    let changed_bytes = project_with_media("edited at same revision", proxy_ref);
    let changed_project = write_autosave(
        dir.path(),
        &changed_bytes,
        ProjectRevision::new(6),
        "test-v1",
        22,
        10,
    )
    .unwrap();
    assert_ne!(changed_project, changed_revision);
    let changed_version = write_autosave(
        dir.path(),
        &changed_bytes,
        ProjectRevision::new(6),
        "test-v2",
        23,
        10,
    )
    .unwrap();
    assert_ne!(changed_version, changed_project);

    // A corrupt newest generation is never reused, even if the intended bytes match.
    fs::write(&changed_version, b"corrupt").unwrap();
    let repaired = write_autosave(
        dir.path(),
        &changed_bytes,
        ProjectRevision::new(6),
        "test-v2",
        24,
        10,
    )
    .unwrap();
    assert_ne!(repaired, changed_version);
    assert_eq!(latest_valid_autosave(dir.path()).unwrap().revision.get(), 6);
    assert_eq!(float_persist::list_autosaves(dir.path()).len(), 5);
}

#[test]
fn autosave_sequence_continues_across_process_restart() {
    let dir = TempDir::new().unwrap();
    let proxy_ref = "media/proxy/a.wav";
    write_media_files(dir.path(), proxy_ref);
    let project = project_with_media("restart", proxy_ref);
    for sequence in 10..20 {
        write_autosave(
            dir.path(),
            &project,
            ProjectRevision::new(sequence),
            "test",
            sequence,
            10,
        )
        .unwrap();
    }

    write_autosave(
        dir.path(),
        &project,
        ProjectRevision::new(20),
        "test",
        1,
        10,
    )
    .unwrap();
    assert_eq!(
        latest_valid_autosave(dir.path()).unwrap().revision.get(),
        20
    );
    assert_eq!(float_persist::list_autosaves(dir.path()).len(), 10);
}

#[test]
fn autosave_lineage_is_optional_and_roundtrips_without_changing_project_state() {
    let dir = TempDir::new().unwrap();
    let project = project_with_media("lineage", "media/proxy/lineage.wav");
    save_project(dir.path(), &project, ProjectRevision::new(5), "test").unwrap();
    let base = float_persist::current_manifest_fingerprint(dir.path())
        .unwrap()
        .unwrap();
    float_persist::write_autosave_with_base_manifest(
        dir.path(),
        &project,
        ProjectRevision::new(5),
        "test",
        1,
        10,
        Some(base.clone()),
    )
    .unwrap();

    let candidate = latest_valid_autosave(dir.path()).unwrap();
    assert_eq!(candidate.base_manifest_hash.as_deref(), Some(base.as_str()));
    assert_eq!(
        candidate.loaded.project().meta().project_id(),
        project.meta().project_id()
    );
    assert_eq!(candidate.loaded.project().tracks(), project.tracks());
    assert_eq!(candidate.loaded.project().pool(), project.pool());
    let committed =
        float_persist::serialize_project_json(&project, ProjectRevision::new(5), "test").unwrap();
    assert!(
        !String::from_utf8(committed)
            .unwrap()
            .contains("recovery_base_manifest_hash")
    );

    float_persist::write_autosave(dir.path(), &project, ProjectRevision::new(5), "test", 2, 10)
        .unwrap();
    assert_eq!(
        latest_valid_autosave(dir.path())
            .unwrap()
            .base_manifest_hash,
        None,
        "legacy API must remain unbound"
    );
}

#[test]
fn gc_fails_closed_on_corrupt_manifest_and_escaping_reference() {
    let dir = TempDir::new().unwrap();
    let proxy_ref = "media/proxy/live.wav";
    write_media_files(dir.path(), proxy_ref);
    let project = project_with_media("gc", proxy_ref);
    save_project(dir.path(), &project, ProjectRevision::new(2), "test").unwrap();

    let ledger = dir.path().join(float_persist::GC_LEDGER);
    fs::create_dir_all(ledger.parent().unwrap()).unwrap();
    fs::write(
        &ledger,
        r#"{"reference":"media/proxy/retired.wav","retired_revision":1,"retired_at":0}
"#,
    )
    .unwrap();
    let retired = dir.path().join("media/proxy/retired.wav");
    fs::write(&retired, b"retired").unwrap();
    fs::write(dir.path().join("manifests/current.json"), b"not json").unwrap();
    assert!(run_gc(dir.path(), 0, 100).is_err());
    assert!(retired.exists());

    save_project(dir.path(), &project, ProjectRevision::new(3), "test").unwrap();
    fs::write(
        &ledger,
        r#"{"reference":"media/proxy/retired.wav","retired_revision":999,"retired_at":0}
"#,
    )
    .unwrap();
    let report = run_gc(dir.path(), 0, 100).unwrap();
    assert_eq!(
        report.kept_pending_save,
        vec!["media/proxy/retired.wav".to_owned()]
    );
    assert!(retired.exists());

    let sentinel = dir
        .path()
        .parent()
        .unwrap()
        .join(format!("float-gc-sentinel-{}", Uuid::new_v4()));
    fs::write(&sentinel, b"outside").unwrap();
    let reference = format!("../{}", sentinel.file_name().unwrap().to_string_lossy());
    fs::write(
        &ledger,
        serde_json::to_vec(&float_persist::GcEntry {
            reference,
            retired_revision: 2,
            retired_at: 0,
        })
        .unwrap(),
    )
    .unwrap();
    assert!(run_gc(dir.path(), 0, 100).is_err());
    assert!(sentinel.exists());
    fs::remove_file(sentinel).unwrap();
}

#[test]
fn gc_refuses_to_run_while_undo_owning_session_is_live() {
    let dir = TempDir::new().unwrap();
    let (guard, _) = SessionGuard::acquire(dir.path(), 1).unwrap();
    let ledger = dir.path().join(float_persist::GC_LEDGER);
    fs::create_dir_all(ledger.parent().unwrap()).unwrap();
    fs::write(
        ledger,
        serde_json::to_vec(&float_persist::GcEntry {
            reference: "media/proxy/retired.wav".to_owned(),
            retired_revision: 1,
            retired_at: 0,
        })
        .unwrap(),
    )
    .unwrap();
    assert!(run_gc(dir.path(), 0, 100).is_err());
    guard.close().unwrap();
}

#[test]
fn recovery_only_plugin_candidates_are_durable_and_collected_safely() {
    let dir = TempDir::new().unwrap();
    let project = project_with_media("candidate", "media/proxy/a.wav");
    save_project(dir.path(), &project, ProjectRevision::new(4), "test").unwrap();

    let bytes = b"opaque plugin state captured for autosave";
    let hash = blake3::hash(bytes).to_hex().to_string();
    // The ledger is committed before the caller attempts to write the blob. This
    // protects the crash/failure gap where no autosave or manifest can reference it.
    record_recovery_plugin_state_candidates(dir.path(), 4, std::slice::from_ref(&hash), 100)
        .unwrap();
    let blob_path = dir.path().join(float_persist::PLUGIN_STATE_DIR).join(&hash);
    assert!(!blob_path.exists());
    assert_eq!(
        run_gc(dir.path(), 1_000, 10_000)
            .unwrap()
            .kept_pending_save
            .len(),
        1
    );

    // A later save alone does not make an in-grace candidate collectible.
    store_plugin_state(dir.path(), bytes).unwrap();
    save_project(dir.path(), &project, ProjectRevision::new(5), "test").unwrap();
    assert_eq!(
        run_gc(dir.path(), 1_000, 500).unwrap().kept_in_grace.len(),
        1
    );

    // Once unreferenced, outside grace, and older than a committed generation,
    // the candidate is removed even if the attempted blob write never happened.
    let report = run_gc(dir.path(), 1_000, 10_000).unwrap();
    assert_eq!(
        report.deleted,
        vec![format!("{}/{}", float_persist::PLUGIN_STATE_DIR, hash)]
    );
    assert!(!blob_path.exists());
}

#[test]
fn recovery_plugin_candidates_respect_autosave_liveness_and_validate_hashes() {
    let dir = TempDir::new().unwrap();
    let project = project_with_media("candidate", "media/proxy/a.wav");
    save_project(dir.path(), &project, ProjectRevision::new(8), "test").unwrap();
    let hash = blake3::hash(b"state").to_hex().to_string();
    record_recovery_plugin_state_candidates(dir.path(), 8, std::slice::from_ref(&hash), 1).unwrap();
    store_plugin_state(dir.path(), b"state").unwrap();

    let instance = float_core::InstanceId::from_uuid(id(800));
    let mut bus = CommandBus::new(project.clone());
    bus.apply_batch(
        Batch::new(
            "candidate state",
            vec![
                Command::InsertEffect(InsertEffect {
                    track: TrackId::from_uuid(id(2)),
                    instance,
                    plugin_id: "builtin:float.eq".to_owned(),
                    at: 0,
                }),
                Command::LoadPluginPreset(LoadPluginPreset {
                    instance,
                    preset_ref: hash.clone(),
                    clear_parameter_overrides: false,
                }),
            ],
        ),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(1),
            float_core::CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
        ),
    )
    .unwrap();
    write_autosave(
        dir.path(),
        bus.project(),
        ProjectRevision::new(8),
        "test",
        1,
        10,
    )
    .unwrap();

    // Candidate syntax is checked before it can enter the durable ledger.
    assert!(
        record_recovery_plugin_state_candidates(dir.path(), 8, &["../outside".into()], 1).is_err()
    );

    // The autosave can be the only remaining reference after the candidate blob was
    // written, and remains protected even when the grace period has expired.
    let report = run_gc(dir.path(), 0, 10_000).unwrap();
    assert_eq!(
        report.kept_live,
        vec![format!("{}/{}", float_persist::PLUGIN_STATE_DIR, hash)]
    );
    assert!(
        dir.path()
            .join(float_persist::PLUGIN_STATE_DIR)
            .join(&hash)
            .exists()
    );

    // Once the projection is committed, the current manifest protects the blob.
    save_project(dir.path(), bus.project(), ProjectRevision::new(8), "test").unwrap();
    let report = run_gc(dir.path(), 0, 10_000).unwrap();
    assert_eq!(
        report.kept_live,
        vec![format!("{}/{}", float_persist::PLUGIN_STATE_DIR, hash)]
    );

    // Re-register and retire that current generation. The backup remains a recovery
    // source and therefore continues protecting the state reference.
    record_recovery_plugin_state_candidates(dir.path(), 8, std::slice::from_ref(&hash), 1).unwrap();
    for autosave in float_persist::list_autosaves(dir.path()) {
        fs::remove_file(autosave).unwrap();
    }
    save_project(dir.path(), &project, ProjectRevision::new(9), "test").unwrap();
    let report = run_gc(dir.path(), 0, 10_000).unwrap();
    assert!(
        report
            .kept_live
            .contains(&format!("{}/{}", float_persist::PLUGIN_STATE_DIR, hash))
    );
}

#[test]
fn startup_gc_sweeps_under_its_own_exclusive_lease() {
    let dir = TempDir::new().unwrap();
    let project = project_with_media("startup gc", "media/proxy/a.wav");
    save_project(dir.path(), &project, ProjectRevision::new(9), "test").unwrap();
    let hash = blake3::hash(b"retired startup state").to_hex().to_string();
    record_recovery_plugin_state_candidates(dir.path(), 8, std::slice::from_ref(&hash), 1).unwrap();
    store_plugin_state(dir.path(), b"retired startup state").unwrap();
    let (guard, _) = SessionGuard::acquire(dir.path(), 100).unwrap();
    assert!(run_gc(dir.path(), 0, 100).is_err());
    let report = guard.run_startup_gc(0, 100).unwrap();
    assert_eq!(
        report.deleted,
        vec![format!("{}/{hash}", float_persist::PLUGIN_STATE_DIR)]
    );
    assert!(SessionGuard::acquire(dir.path(), 101).is_err());
    guard.close().unwrap();
}
