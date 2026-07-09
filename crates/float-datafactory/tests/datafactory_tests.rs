//! Integration tests for float-datafactory.

use float_core::{ClipId, InstanceId, TrackId};
use float_datafactory::persistence::{read_jsonl, write_jsonl};
use float_datafactory::pipeline::generate_pair;
use float_datafactory::sampler::sample_batch;
use std::io::Cursor;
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
