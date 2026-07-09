//! Integration tests for float-datafactory.

use float_core::{
    Batch, ClipId, CreativeIntentId, InstanceId, PreferenceAction, RefineRouting, TrackId,
};
use float_datafactory::dataset::{
    Provenance, TRAINING_EXAMPLE_SCHEMA_VERSION, TrainingExample,
    journal_records_to_training_examples, merge_training_examples, read_training_jsonl,
    synthesis_pairs_to_training_examples, write_training_jsonl,
};
use float_datafactory::persistence::{SignalInfo, SynthesisPair};
use float_datafactory::persistence::{read_jsonl, write_jsonl};
use float_datafactory::pipeline::generate_pair;
use float_datafactory::sampler::sample_batch;
use float_dsp::{
    AnalysisKind, AnalysisSummary, BandEnergySummary, DiagnosticSummary, FrameRange,
    LoudnessSummary, SpectrumSummary,
};
use float_persist::{JournalRecord, REFINE_JOURNAL_SCHEMA_VERSION, append_journal_record};
use std::io::{Cursor, Write};
use tempfile::tempdir;
use uuid::Uuid;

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
