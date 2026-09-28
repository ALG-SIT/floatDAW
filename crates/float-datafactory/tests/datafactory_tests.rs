//! Integration tests for float-datafactory.

use float_core::{
    AddTrack, Batch, ClipId, Command, CreativeIntentId, Db, InstanceId, PreferenceAction,
    RefineRouting, SetClipGain, TrackId, TrackKind,
};
use float_datafactory::dataset::{
    Provenance, TRAINING_EXAMPLE_SCHEMA_VERSION, TrainingExample, export_training_examples,
    journal_records_to_training_examples, merge_training_examples, read_shared_jsonl,
    read_training_jsonl, synthesis_pairs_to_training_examples, write_shared_jsonl,
    write_training_jsonl,
};
use float_datafactory::persistence::{SignalInfo, SynthesisPair};
use float_datafactory::persistence::{read_jsonl, write_jsonl};
use float_datafactory::pipeline::generate_pair;
use float_datafactory::sampler::sample_batch;
use float_dsp::{
    AnalysisKind, AnalysisSummary, BandEnergySummary, DiagnosticSummary, FrameRange,
    LoudnessSummary, SpectrumSummary,
};
use float_persist::{
    Anonymization, ExportPolicy, Granularity, JournalRecord, REFINE_JOURNAL_SCHEMA_VERSION,
    append_journal_record, export_journal_records,
};
use std::io::{Cursor, Write};
use tempfile::tempdir;
use uuid::Uuid;

#[test]
fn checked_in_training_command_fixture_is_exact_rust_serialization() {
    let command = Command::SetClipGain(SetClipGain {
        clip: ClipId::from_uuid(Uuid::from_u128(1)),
        gain: Db::new(-6.0).unwrap(),
    });
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../training/fixtures/rust_set_clip_gain.json"
    ))
    .unwrap();
    assert_eq!(serde_json::to_value(command).unwrap(), fixture);
}

#[test]
fn test_batch_sampling_validity() {
    let track_id = TrackId::from_uuid(Uuid::new_v4());
    let clip_id = ClipId::from_uuid(Uuid::new_v4());
    let effect_id = InstanceId::from_uuid(Uuid::new_v4());

    let batch = sample_batch(42, track_id, clip_id, effect_id);
    assert!(
        !batch.commands.is_empty(),
        "Sampled batch should not be empty"
    );
    assert_eq!(batch.label, "sampled-batch-42");
}

#[test]
fn test_offline_pair_generation_e2e() {
    let pair = generate_pair(100).expect("Should successfully generate a pair");
    assert_eq!(pair.seed, 100);
    assert_eq!(pair.schema_version, 1);
    assert!(pair.analysis_before.frames > 0);
    assert!(pair.analysis_after.frames > 0);
}

#[test]
fn test_schema_roundtrip() {
    let pair = generate_pair(77).expect("Failed to generate test pair");
    let mut buffer = Vec::new();
    write_jsonl(&mut buffer, std::slice::from_ref(&pair)).expect("Failed to write JSONL");

    let reader = Cursor::new(buffer);
    let read_pairs = read_jsonl(reader).expect("Failed to read JSONL");

    assert_eq!(read_pairs.len(), 1);
    assert_eq!(read_pairs[0], pair);
}

#[test]
fn test_seed_determinism() {
    let pair_a = generate_pair(99).expect("Failed to generate pair A");
    let pair_b = generate_pair(99).expect("Failed to generate pair B");
    assert_eq!(
        pair_a, pair_b,
        "Generation with same seed must be completely identical"
    );

    let pair_c = generate_pair(100).expect("Failed to generate pair C");
    assert_ne!(
        pair_a, pair_c,
        "Generation with different seeds should differ"
    );
}

#[test]
fn test_b_journal_to_training_example_preserves_label_intent_batch_and_delta() {
    let intent = CreativeIntentId::from_uuid(uuid_from(10));
    let batch = Batch::new("real-batch", vec![]);
    let record = JournalRecord {
        schema_version: REFINE_JOURNAL_SCHEMA_VERSION,
        draft_id: uuid_from(1),
        parent_draft_id: Some(uuid_from(2)),
        routing: Some(RefineRouting::Adjust),
        batch: batch.clone(),
        analysis_before: Some(analysis(48_000, -20.0, 1_000.0, 0, 1)),
        analysis_after: Some(analysis(48_000, -18.5, 1_250.0, 2, 1)),
        preference: PreferenceAction::Refined(RefineRouting::Adjust),
        intent_ref: Some(intent),
        session_id: "session-b".to_owned(),
        timestamp_ms: 123_456,
    };

    let (examples, skipped) = journal_records_to_training_examples(&[record]);

    assert_eq!(skipped, 0);
    assert_eq!(examples.len(), 1);
    let example = &examples[0];
    assert_eq!(example.schema_version, TRAINING_EXAMPLE_SCHEMA_VERSION);
    assert_eq!(example.command_batch, batch);
    assert_eq!(
        example.preference_label,
        Some(PreferenceAction::Refined(RefineRouting::Adjust))
    );
    assert_eq!(example.output_features.delta.integrated_lufs, Some(1.5));
    assert_eq!(
        example.output_features.delta.spectral_centroid_hz,
        Some(250.0)
    );
    assert_eq!(
        example.output_features.delta.silence_interval_count,
        Some(2)
    );
    match &example.provenance {
        Provenance::RealTrajectoryB {
            draft_id,
            parent_draft_id,
            routing,
            intent_ref,
            session_id,
            timestamp_ms,
        } => {
            assert_eq!(*draft_id, uuid_from(1));
            assert_eq!(*parent_draft_id, Some(uuid_from(2)));
            assert_eq!(*routing, Some(RefineRouting::Adjust));
            assert_eq!(*intent_ref, Some(intent));
            assert_eq!(session_id, "session-b");
            assert_eq!(*timestamp_ms, 123_456);
        }
        Provenance::SyntheticA { .. } => panic!("expected real trajectory provenance"),
    }
}

#[test]
fn test_a_synthesis_pair_to_training_example() {
    let pair = synthesis_pair(42, "synthetic-batch");
    let examples = synthesis_pairs_to_training_examples(std::slice::from_ref(&pair));

    assert_eq!(examples.len(), 1);
    let example = &examples[0];
    assert_eq!(example.schema_version, TRAINING_EXAMPLE_SCHEMA_VERSION);
    assert_eq!(example.command_batch, pair.command_batch);
    assert_eq!(example.preference_label, None);
    assert_eq!(example.output_features.delta.integrated_lufs, Some(3.0));
    match &example.provenance {
        Provenance::SyntheticA {
            seed,
            input_signal_info,
        } => {
            assert_eq!(*seed, 42);
            assert_eq!(input_signal_info.generator_type, "unit-test");
        }
        Provenance::RealTrajectoryB { .. } => panic!("expected synthetic provenance"),
    }
}

#[test]
fn test_unified_training_jsonl_roundtrip_and_preference_labels() {
    let synthetic = TrainingExample::from_synthesis_pair(synthesis_pair(7, "synthetic"));
    let real_record = JournalRecord {
        schema_version: REFINE_JOURNAL_SCHEMA_VERSION,
        draft_id: uuid_from(3),
        parent_draft_id: None,
        routing: None,
        batch: Batch::new("real", vec![]),
        analysis_before: Some(analysis(44_100, -16.0, 700.0, 0, 0)),
        analysis_after: Some(analysis(44_100, -19.0, 500.0, 0, 0)),
        preference: PreferenceAction::Rejected,
        intent_ref: Some(CreativeIntentId::from_uuid(uuid_from(11))),
        session_id: "session-roundtrip".to_owned(),
        timestamp_ms: 999,
    };
    let real = TrainingExample::from_journal_record(real_record).unwrap();
    let examples = vec![synthetic, real];

    let mut buffer = Vec::new();
    write_training_jsonl(&mut buffer, &examples).unwrap();
    let read_back = read_training_jsonl(Cursor::new(buffer)).unwrap();

    assert_eq!(read_back, examples);
    assert_eq!(read_back[0].preference_label, None);
    assert_eq!(
        read_back[1].preference_label,
        Some(PreferenceAction::Rejected)
    );
}

#[test]
fn test_unified_dataset_export_is_deterministic_and_respects_journal_truncation() {
    let dir = tempdir().unwrap();
    let valid_record = JournalRecord {
        schema_version: REFINE_JOURNAL_SCHEMA_VERSION,
        draft_id: uuid_from(4),
        parent_draft_id: None,
        routing: None,
        batch: Batch::new("valid-real", vec![]),
        analysis_before: Some(analysis(48_000, -14.0, 900.0, 0, 0)),
        analysis_after: Some(analysis(48_000, -13.0, 950.0, 0, 0)),
        preference: PreferenceAction::Adopted,
        intent_ref: Some(CreativeIntentId::from_uuid(uuid_from(12))),
        session_id: "session-deterministic".to_owned(),
        timestamp_ms: 4_000,
    };
    append_journal_record(dir.path(), &valid_record).unwrap();
    let mut journal = std::fs::OpenOptions::new()
        .append(true)
        .open(dir.path().join(float_persist::REFINE_JOURNAL))
        .unwrap();
    writeln!(journal, "00000000 {{\"not\":\"valid\"}}").unwrap();

    let loaded_a = float_datafactory::dataset::load_journal_training_examples(dir.path());
    let loaded_b = float_datafactory::dataset::load_journal_training_examples(dir.path());
    assert!(loaded_a.truncated);
    assert_eq!(loaded_a.examples.len(), 1);
    assert_eq!(loaded_a, loaded_b);

    let synthetic_pairs = vec![synthesis_pair(1, "first"), synthesis_pair(2, "second")];
    let (merged_a, skipped_a) =
        merge_training_examples(&synthetic_pairs, std::slice::from_ref(&valid_record));
    let (merged_b, skipped_b) =
        merge_training_examples(&synthetic_pairs, std::slice::from_ref(&valid_record));
    assert_eq!(skipped_a, 0);
    assert_eq!(skipped_b, 0);

    let mut out_a = Vec::new();
    let mut out_b = Vec::new();
    write_training_jsonl(&mut out_a, &merged_a).unwrap();
    write_training_jsonl(&mut out_b, &merged_b).unwrap();
    assert_eq!(out_a, out_b);
}

fn synthesis_pair(seed: u64, label: &str) -> SynthesisPair {
    SynthesisPair {
        schema_version: float_datafactory::persistence::SCHEMA_VERSION,
        seed,
        input_signal_info: SignalInfo {
            sample_rate: 48_000,
            length_samples: 2_048,
            generator_type: "unit-test".to_owned(),
        },
        command_batch: Batch::new(label, vec![]),
        analysis_before: analysis(48_000, -21.0, 800.0, 1, 0),
        analysis_after: analysis(48_000, -18.0, 1_100.0, 1, 2),
    }
}

fn analysis(
    sample_rate: u32,
    integrated_lufs: f64,
    centroid_hz: f64,
    silence_count: usize,
    clipping_count: usize,
) -> AnalysisSummary {
    AnalysisSummary {
        kind: AnalysisKind::Full,
        sample_rate,
        channels: 2,
        frames: 2_048,
        loudness: Some(LoudnessSummary {
            integrated_lufs: Some(integrated_lufs),
            max_short_term_lufs: Some(integrated_lufs + 1.0),
            true_peak_dbtp: integrated_lufs + 10.0,
        }),
        spectrum: Some(SpectrumSummary {
            bands: BandEnergySummary {
                low_db: -40.0,
                low_mid_db: -30.0,
                mid_db: -20.0,
                high_mid_db: -25.0,
                high_db: -35.0,
            },
            centroid_hz,
            crest_factor_db: 6.0,
        }),
        diagnostics: Some(DiagnosticSummary {
            silence: ranges(silence_count),
            clipping: ranges(clipping_count),
        }),
        embedding: None,
    }
}

fn ranges(count: usize) -> Vec<FrameRange> {
    (0..count)
        .map(|index| FrameRange {
            start_frame: index as u64 * 10,
            end_frame: index as u64 * 10 + 5,
        })
        .collect()
}

fn uuid_from(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

#[test]
fn test_opt_in_local_first_gate() {
    let rec = JournalRecord {
        schema_version: REFINE_JOURNAL_SCHEMA_VERSION,
        draft_id: uuid_from(1),
        parent_draft_id: None,
        routing: None,
        batch: Batch::new("test", vec![]),
        analysis_before: Some(analysis(48_000, -20.0, 1000.0, 0, 0)),
        analysis_after: Some(analysis(48_000, -18.0, 1100.0, 0, 0)),
        preference: PreferenceAction::Adopted,
        intent_ref: Some(CreativeIntentId::from_uuid(uuid_from(10))),
        session_id: "session-1".to_owned(),
        timestamp_ms: 12345,
    };
    let example = TrainingExample::from_journal_record(rec.clone()).unwrap();

    // 1. Default policy is opt-out
    let default_policy = ExportPolicy::default();
    assert!(!default_policy.opt_in);

    // 2. Exporting with opt-out policy must return empty vectors (local-first gate)
    let journal_exports = export_journal_records(std::slice::from_ref(&rec), &default_policy);
    assert!(
        journal_exports.is_empty(),
        "Export must be empty when opt-in is false"
    );

    let training_exports =
        export_training_examples(std::slice::from_ref(&example), &default_policy);
    assert!(
        training_exports.is_empty(),
        "Export must be empty when opt-in is false"
    );

    // 3. Enabling opt-in should allow exporting
    let opt_in_policy = ExportPolicy {
        opt_in: true,
        ..default_policy
    };
    let journal_exports_opt_in = export_journal_records(&[rec], &opt_in_policy);
    assert_eq!(journal_exports_opt_in.len(), 1);

    let training_exports_opt_in = export_training_examples(&[example], &opt_in_policy);
    assert_eq!(training_exports_opt_in.len(), 1);
}

#[test]
fn test_sharing_granularity_differences() {
    let rec = JournalRecord {
        schema_version: REFINE_JOURNAL_SCHEMA_VERSION,
        draft_id: uuid_from(1),
        parent_draft_id: Some(uuid_from(2)),
        routing: Some(RefineRouting::Adjust),
        batch: Batch::new("test-batch", vec![]),
        analysis_before: Some(analysis(48_000, -20.0, 1000.0, 0, 0)),
        analysis_after: Some(analysis(48_000, -18.0, 1100.0, 0, 0)),
        preference: PreferenceAction::Adopted,
        intent_ref: Some(CreativeIntentId::from_uuid(uuid_from(10))),
        session_id: "session-1".to_owned(),
        timestamp_ms: 12345,
    };

    // MeasurementsOnly (Minimal)
    let policy_min = ExportPolicy {
        opt_in: true,
        granularity: Granularity::MeasurementsOnly,
        anonymize: Anonymization::None,
    };
    let exported_min = &export_journal_records(std::slice::from_ref(&rec), &policy_min)[0];
    assert!(exported_min.input_features.is_some());
    assert!(exported_min.output_features.is_some());
    assert_eq!(
        exported_min.preference_label,
        Some(PreferenceAction::Adopted)
    );
    assert!(
        exported_min.command_batch.is_none(),
        "MeasurementsOnly must not contain command parameter batch"
    );
    assert!(
        exported_min.metadata.is_none(),
        "MeasurementsOnly must not contain metadata"
    );

    // MeasurementsPlusBatch
    let policy_plus = ExportPolicy {
        opt_in: true,
        granularity: Granularity::MeasurementsPlusBatch,
        anonymize: Anonymization::None,
    };
    let exported_plus = &export_journal_records(std::slice::from_ref(&rec), &policy_plus)[0];
    assert!(exported_plus.input_features.is_some());
    assert!(exported_plus.output_features.is_some());
    assert_eq!(
        exported_plus.preference_label,
        Some(PreferenceAction::Adopted)
    );
    assert_eq!(
        exported_plus.command_batch,
        Some(rec.batch.clone()),
        "MeasurementsPlusBatch must contain command batch"
    );
    assert!(
        exported_plus.metadata.is_none(),
        "MeasurementsPlusBatch must not contain metadata"
    );

    // FullTrajectory
    let policy_full = ExportPolicy {
        opt_in: true,
        granularity: Granularity::FullTrajectory,
        anonymize: Anonymization::None,
    };
    let exported_full = &export_journal_records(std::slice::from_ref(&rec), &policy_full)[0];
    assert!(exported_full.input_features.is_some());
    assert!(exported_full.output_features.is_some());
    assert_eq!(
        exported_full.preference_label,
        Some(PreferenceAction::Adopted)
    );
    assert_eq!(exported_full.command_batch, Some(rec.batch.clone()));
    let meta = exported_full.metadata.as_ref().unwrap();
    assert_eq!(meta.source_type, "real_trajectory_b");
    assert_eq!(meta.draft_id, Some(rec.draft_id.to_string()));
    assert_eq!(
        meta.parent_draft_id,
        Some(rec.parent_draft_id.unwrap().to_string())
    );
    assert_eq!(
        meta.intent_ref,
        Some(rec.intent_ref.unwrap().as_uuid().to_string())
    );
    assert_eq!(meta.session_id, Some(rec.session_id.clone()));
    assert_eq!(meta.timestamp_ms, Some(rec.timestamp_ms));
}

#[test]
fn test_versioned_shared_bundle_roundtrip_and_determinism() {
    let rec1 = JournalRecord {
        schema_version: REFINE_JOURNAL_SCHEMA_VERSION,
        draft_id: uuid_from(1),
        parent_draft_id: None,
        routing: None,
        batch: Batch::new("test1", vec![]),
        analysis_before: Some(analysis(48_000, -20.0, 1000.0, 0, 0)),
        analysis_after: Some(analysis(48_000, -18.0, 1100.0, 0, 0)),
        preference: PreferenceAction::Adopted,
        intent_ref: Some(CreativeIntentId::from_uuid(uuid_from(10))),
        session_id: "session-1".to_owned(),
        timestamp_ms: 12345,
    };
    let rec2 = JournalRecord {
        schema_version: REFINE_JOURNAL_SCHEMA_VERSION,
        draft_id: uuid_from(2),
        parent_draft_id: None,
        routing: None,
        batch: Batch::new("test2", vec![]),
        analysis_before: Some(analysis(48_000, -15.0, 900.0, 0, 0)),
        analysis_after: Some(analysis(48_000, -12.0, 950.0, 0, 0)),
        preference: PreferenceAction::Rejected,
        intent_ref: Some(CreativeIntentId::from_uuid(uuid_from(11))),
        session_id: "session-2".to_owned(),
        timestamp_ms: 54321,
    };

    let policy = ExportPolicy {
        opt_in: true,
        granularity: Granularity::FullTrajectory,
        anonymize: Anonymization::Hash,
    };

    // 1. Determinism: Same input and policy must produce identical bundles
    let bundle_a = export_journal_records(&[rec1.clone(), rec2.clone()], &policy);
    let bundle_b = export_journal_records(&[rec1.clone(), rec2.clone()], &policy);
    assert_eq!(bundle_a, bundle_b);

    // 2. Roundtrip through JSONL
    let mut buffer = Vec::new();
    write_shared_jsonl(&mut buffer, &bundle_a).unwrap();

    let read_back = read_shared_jsonl(Cursor::new(buffer)).unwrap();
    assert_eq!(read_back, bundle_a);
    assert_eq!(read_back[0].schema_version, 1);
}

#[test]
fn test_anonymization_modes() {
    let rec = JournalRecord {
        schema_version: REFINE_JOURNAL_SCHEMA_VERSION,
        draft_id: uuid_from(1),
        parent_draft_id: Some(uuid_from(2)),
        routing: None,
        batch: Batch::new("test", vec![]),
        analysis_before: Some(analysis(48_000, -20.0, 1000.0, 0, 0)),
        analysis_after: Some(analysis(48_000, -18.0, 1100.0, 0, 0)),
        preference: PreferenceAction::Adopted,
        intent_ref: Some(CreativeIntentId::from_uuid(uuid_from(10))),
        session_id: "my-private-session-id".to_owned(),
        timestamp_ms: 12345,
    };

    // Anonymization::None
    let policy_none = ExportPolicy {
        opt_in: true,
        granularity: Granularity::FullTrajectory,
        anonymize: Anonymization::None,
    };
    let exp_none = &export_journal_records(std::slice::from_ref(&rec), &policy_none)[0];
    let meta_none = exp_none.metadata.as_ref().unwrap();
    assert_eq!(meta_none.draft_id, Some(rec.draft_id.to_string()));
    assert_eq!(meta_none.session_id, Some(rec.session_id.clone()));
    assert_eq!(meta_none.timestamp_ms, Some(rec.timestamp_ms));

    // Anonymization::Hash
    let policy_hash = ExportPolicy {
        opt_in: true,
        granularity: Granularity::FullTrajectory,
        anonymize: Anonymization::Hash,
    };
    let exp_hash = &export_journal_records(std::slice::from_ref(&rec), &policy_hash)[0];
    let meta_hash = exp_hash.metadata.as_ref().unwrap();
    assert_ne!(meta_hash.draft_id, Some(rec.draft_id.to_string()));
    assert!(meta_hash.draft_id.is_some());
    assert_ne!(meta_hash.session_id, Some(rec.session_id.clone()));
    assert!(meta_hash.session_id.is_some());
    assert_eq!(
        meta_hash.timestamp_ms, None,
        "Timestamp must be dropped in Hash anonymization mode"
    );

    // Anonymization::Drop
    let policy_drop = ExportPolicy {
        opt_in: true,
        granularity: Granularity::FullTrajectory,
        anonymize: Anonymization::Drop,
    };
    let exp_drop = &export_journal_records(std::slice::from_ref(&rec), &policy_drop)[0];
    let meta_drop = exp_drop.metadata.as_ref().unwrap();
    assert!(meta_drop.draft_id.is_none());
    assert!(meta_drop.parent_draft_id.is_none());
    assert!(meta_drop.intent_ref.is_none());
    assert!(meta_drop.session_id.is_none());
    assert!(meta_drop.timestamp_ms.is_none());
}

#[test]
fn command_batch_anonymization_removes_names_paths_and_source_ids() {
    let source_id = uuid_from(42);
    let private_name = "Alice Lead /Users/alice/song.wav";
    let rec = JournalRecord {
        schema_version: REFINE_JOURNAL_SCHEMA_VERSION,
        draft_id: uuid_from(1),
        parent_draft_id: None,
        routing: None,
        batch: Batch::new(
            private_name,
            vec![Command::AddTrack(AddTrack {
                id: TrackId::from_uuid(source_id),
                kind: TrackKind::Audio,
                name: private_name.to_owned(),
            })],
        ),
        analysis_before: None,
        analysis_after: None,
        preference: PreferenceAction::Adopted,
        intent_ref: None,
        session_id: "private-session".to_owned(),
        timestamp_ms: 1,
    };
    let policy = ExportPolicy {
        opt_in: true,
        granularity: Granularity::MeasurementsPlusBatch,
        anonymize: Anonymization::Hash,
    };
    let json = serde_json::to_string(&export_journal_records(&[rec], &policy)).unwrap();
    assert!(!json.contains(private_name));
    assert!(!json.contains(&source_id.to_string()));
    assert!(!json.contains("/Users/alice"));
}

#[test]
fn sampled_trims_never_lengthen_the_clip_within_a_batch() {
    let track = TrackId::from_uuid(Uuid::nil());
    let clip = ClipId::from_uuid(Uuid::nil());
    let effect = InstanceId::from_uuid(Uuid::nil());
    for seed in 0..5_000 {
        let batch = sample_batch(seed, track, clip, effect);
        let mut len = 2048;
        for command in &batch.commands {
            if let Command::TrimClip(trim) = command {
                let float_core::DurationValue::Samples(next) = trim.new_length else {
                    panic!("seed {seed}: sampler must trim in samples");
                };
                assert!(
                    next <= len,
                    "seed {seed}: trim {next} exceeds current length {len}"
                );
                len = next;
            }
        }
    }
}

#[test]
fn generate_pair_succeeds_for_seeds_with_consecutive_trims() {
    // Seeds 1026 and 1089 previously produced a second, longer TrimClip in
    // one batch and aborted bulk generation with TrimOutOfBounds.
    for seed in [1026, 1089] {
        generate_pair(seed).unwrap_or_else(|error| panic!("seed {seed}: {error}"));
    }
}
