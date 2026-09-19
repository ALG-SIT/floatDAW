//! Acceptance tests ensuring only one instrument can exist on a track.

use float_core::{
    Actor, AddTrack, ApplyContext, Batch, Command, CommandBus, CommandError, CommandPolicy,
    InsertEffect, InstanceId, MixerState, PermissionLevel, Project, ProjectId, ProjectMeta,
    ReplacePluginChain, TimeSignature, Timestamp, Track, TrackId, TrackKind,
};
use uuid::Uuid;

fn track_id(seed: u128) -> TrackId {
    TrackId::from_uuid(Uuid::from_u128(seed))
}

fn instance_id(seed: u128) -> InstanceId {
    InstanceId::from_uuid(Uuid::from_u128(seed))
}

fn project(tracks: Vec<Track>) -> Project {
    let tempo_map = float_core::TempoMap::constant(48_000, 120.0).unwrap();
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(Uuid::from_u128(1)),
        48_000,
        tempo_map,
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    Project::new(meta, tracks, MixerState::default(), Vec::new()).unwrap()
}

fn permissive_context() -> ApplyContext {
    let policy = CommandPolicy::new(
        PermissionLevel::ExecuteDestructiveRequiresConfirm,
        true,
        true,
        Vec::new(),
        64,
    );
    ApplyContext::execute(Actor::User, Timestamp::new(1), policy)
}

#[test]
fn cannot_insert_two_instruments_on_one_track() {
    let mut bus = CommandBus::new(project(Vec::new()));
    let track = track_id(1);

    bus.apply_batch(
        Batch::new(
            "Add MIDI track",
            vec![Command::AddTrack(AddTrack {
                id: track,
                kind: TrackKind::Midi,
                name: "MIDI 1".to_owned(),
            })],
        ),
        permissive_context(),
    )
    .unwrap();

    // Insert first instrument: float.synth
    bus.apply_batch(
        Batch::new(
            "Insert synth",
            vec![Command::InsertEffect(InsertEffect {
                track,
                instance: instance_id(101),
                plugin_id: "builtin:float.synth".to_owned(),
                at: 0,
            })],
        ),
        permissive_context(),
    )
    .unwrap();

    // Insert second instrument: float.drums -> should fail with MultipleInstruments
    let err = bus
        .apply_batch(
            Batch::new(
                "Insert drums",
                vec![Command::InsertEffect(InsertEffect {
                    track,
                    instance: instance_id(102),
                    plugin_id: "builtin:float.drums".to_owned(),
                    at: 0,
                })],
            ),
            permissive_context(),
        )
        .unwrap_err();

    assert!(matches!(err, CommandError::MultipleInstruments(t) if t == track));
}

#[test]
fn replace_plugin_chain_rejects_multiple_instruments() {
    let mut bus = CommandBus::new(project(Vec::new()));
    let track = track_id(2);

    bus.apply_batch(
        Batch::new(
            "Add MIDI track",
            vec![Command::AddTrack(AddTrack {
                id: track,
                kind: TrackKind::Midi,
                name: "MIDI 2".to_owned(),
            })],
        ),
        permissive_context(),
    )
    .unwrap();

    // Replace chain with synth and drums -> should fail with MultipleInstruments
    let err = bus
        .apply_batch(
            Batch::new(
                "Replace with two instruments",
                vec![Command::ReplacePluginChain(ReplacePluginChain {
                    track,
                    plugin_ids: vec![
                        "builtin:float.synth".to_owned(),
                        "builtin:float.drums".to_owned(),
                    ],
                })],
            ),
            permissive_context(),
        )
        .unwrap_err();

    assert!(matches!(err, CommandError::MultipleInstruments(t) if t == track));
}

#[test]
fn single_instrument_with_effects_succeeds() {
    let mut bus = CommandBus::new(project(Vec::new()));
    let track = track_id(3);

    bus.apply_batch(
        Batch::new(
            "Add MIDI track",
            vec![Command::AddTrack(AddTrack {
                id: track,
                kind: TrackKind::Midi,
                name: "MIDI 3".to_owned(),
            })],
        ),
        permissive_context(),
    )
    .unwrap();

    // Synth + EQ + Delay
    bus.apply_batch(
        Batch::new(
            "Replace with synth and effects",
            vec![Command::ReplacePluginChain(ReplacePluginChain {
                track,
                plugin_ids: vec![
                    "builtin:float.synth".to_owned(),
                    "builtin:float.eq".to_owned(),
                    "builtin:float.delay".to_owned(),
                ],
            })],
        ),
        permissive_context(),
    )
    .unwrap();

    // Replace synth with drums (single instrument + effects)
    bus.apply_batch(
        Batch::new(
            "Replace synth with drums",
            vec![Command::ReplacePluginChain(ReplacePluginChain {
                track,
                plugin_ids: vec![
                    "builtin:float.drums".to_owned(),
                    "builtin:float.eq".to_owned(),
                ],
            })],
        ),
        permissive_context(),
    )
    .unwrap();
}
