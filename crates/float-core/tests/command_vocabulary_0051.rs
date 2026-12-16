//! Acceptance coverage for the 0051 command vocabulary expansion.

use float_core::{
    Actor, AddMarker, ApplyContext, Batch, BeatTick, ClipContent, ClipId, ClipPlacement, Command,
    CommandBus, CommandPolicy, Db, DeleteMarker, DuplicateClip, HumanizeNotes, LegatoNotes,
    MarkerId, MediaAsset, MediaId, MediaStorageMode, MidiClipContent, MixerState, MoveMarker, Note,
    PermissionLevel, Project, ProjectId, ProjectMeta, QuantizeNotes, RenameMarker, SampleTime,
    SetClipColor, SetClipMuted, SetClipReversed, StretchMode, TimeSignature, Timestamp, Track,
    TrackId, TrackKind, TrackMixState, TransposeNotes,
};
use schemars::schema_for;
use uuid::Uuid;

fn uuid(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn clip_id(value: u128) -> ClipId {
    ClipId::from_uuid(uuid(value))
}

fn marker_id(value: u128) -> MarkerId {
    MarkerId::from_uuid(uuid(value))
}

fn track_id(value: u128) -> TrackId {
    TrackId::from_uuid(uuid(value))
}

fn media_id(value: u128) -> MediaId {
    MediaId::from_uuid(uuid(value))
}

fn note(start: i64, len: i64, key: u8, velocity: u8) -> Note {
    Note {
        start: BeatTick::new(start).unwrap(),
        len: BeatTick::new(len).unwrap(),
        key,
        velocity,
        channel: 0,
    }
}

fn fixture() -> Project {
    let midi = float_core::Clip::new(
        clip_id(10),
        ClipPlacement::Musical {
            start: BeatTick::ZERO,
        },
        float_core::ClipExtent::Musical {
            len: BeatTick::new(3_840).unwrap(),
        },
        ClipContent::Midi(MidiClipContent {
            notes: vec![
                note(100, 100, 60, 80),
                note(480, 100, 60, 90),
                note(970, 100, 64, 100),
            ],
            events: Vec::new(),
            local_start: BeatTick::ZERO,
            local_len: BeatTick::new(3_840).unwrap(),
        }),
        float_core::ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let audio = float_core::Clip::new(
        clip_id(12),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        float_core::ClipExtent::samples(100).unwrap(),
        ClipContent::Audio(
            float_core::AudioClipContent::new(
                media_id(30),
                SampleTime::ZERO,
                100,
                StretchMode::None,
            )
            .unwrap(),
        ),
        float_core::ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(uuid(1)),
        48_000,
        float_core::TempoMap::constant(48_000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    Project::new(
        meta,
        vec![
            Track::with_clips(
                track_id(2),
                TrackKind::Midi,
                "MIDI",
                vec![midi],
                TrackMixState::default(),
            ),
            Track::new(track_id(3), TrackKind::Midi, "Target"),
            Track::with_clips(
                track_id(4),
                TrackKind::Audio,
                "Audio",
                vec![audio],
                TrackMixState::default(),
            ),
        ],
        MixerState::default(),
        vec![MediaAsset::new(
            media_id(30),
            None,
            "media/proxy/test.wav",
            "hash",
            MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap()
}

fn context(timestamp: i64) -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(timestamp),
        CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 16),
    )
    .with_confirmation(true)
}

fn apply_roundtrip(bus: &mut CommandBus, command: Command, timestamp: i64) -> Project {
    let before = bus.project().clone();
    bus.apply_batch(
        Batch::new("0051 acceptance", vec![command]),
        context(timestamp),
    )
    .unwrap();
    let after = bus.project().clone();
    assert_ne!(after, before, "command must change project state");
    bus.undo(
        &CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 16),
        true,
    )
    .unwrap();
    assert_eq!(
        bus.project(),
        &before,
        "undo must completely restore project"
    );
    bus.redo(
        &CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 16),
        true,
    )
    .unwrap();
    assert_eq!(
        bus.project(),
        &after,
        "redo must completely restore applied state"
    );
    after
}

fn midi_notes(project: &Project) -> &[Note] {
    let (_, clip) = project.clip(clip_id(10)).unwrap();
    let ClipContent::Midi(midi) = &clip.content else {
        panic!("expected MIDI")
    };
    &midi.notes
}

#[test]
fn quantize_swing_end_and_legacy_payload() {
    let mut bus = CommandBus::new(fixture());
    let notes = midi_notes(bus.project()).to_vec();
    let command: QuantizeNotes = serde_json::from_value(serde_json::json!({
        "clip_id": clip_id(10), "note_ids": notes, "grid": 480,
        "strength": 1.0, "swing": 0.5, "quantize_end": true
    }))
    .unwrap();
    let after = apply_roundtrip(&mut bus, Command::QuantizeNotes(command), 100);
    assert_eq!(midi_notes(&after)[1].start.get(), 600);
    assert_eq!(midi_notes(&after)[1].len.get(), 1);
    let legacy: QuantizeNotes = serde_json::from_value(serde_json::json!({
        "clip_id": clip_id(10), "note_ids": [], "grid": 480, "strength": 1.0
    }))
    .unwrap();
    assert_eq!(legacy.swing, 0.0);
    assert!(!legacy.quantize_end);
}

#[test]
fn quantize_rejects_invalid_grid_and_swing_without_mutation() {
    for (grid, swing) in [(0, 0.0), (480, -0.01), (480, 1.01)] {
        let mut bus = CommandBus::new(fixture());
        let before = bus.project().clone();
        let command = QuantizeNotes {
            clip_id: clip_id(10),
            note_ids: midi_notes(&before).to_vec(),
            grid: BeatTick::new(grid).unwrap(),
            strength: 1.0,
            swing,
            quantize_end: true,
        };
        assert!(
            bus.apply_batch(
                Batch::new("invalid quantize", vec![Command::QuantizeNotes(command)]),
                context(101)
            )
            .is_err()
        );
        assert_eq!(bus.project(), &before);
    }
}

#[test]
fn quantize_strength_interpolates_and_legacy_ties_round_up() {
    let mut bus = CommandBus::new(fixture());
    let command = QuantizeNotes {
        clip_id: clip_id(10),
        note_ids: midi_notes(bus.project()).to_vec(),
        grid: BeatTick::new(200).unwrap(),
        strength: 0.5,
        swing: 0.0,
        quantize_end: false,
    };
    let after = apply_roundtrip(&mut bus, Command::QuantizeNotes(command), 102);
    assert_eq!(midi_notes(&after)[0].start.get(), 150);
    assert_eq!(midi_notes(&after)[0].len.get(), 100);
}

#[test]
fn track_pitch_bend_range_validates_and_undoes() {
    let mut bus = CommandBus::new(fixture());
    assert_eq!(
        bus.project().track(track_id(2)).unwrap().pitch_bend_range(),
        2
    );
    let after = apply_roundtrip(
        &mut bus,
        Command::SetTrackParam(float_core::SetTrackParam {
            track: track_id(2),
            value: float_core::TrackParam::PitchBendRange(24),
        }),
        103,
    );
    assert_eq!(after.track(track_id(2)).unwrap().pitch_bend_range(), 24);
    for value in [0, 25] {
        let before = bus.project().clone();
        let command = Command::SetTrackParam(float_core::SetTrackParam {
            track: track_id(2),
            value: float_core::TrackParam::PitchBendRange(value),
        });
        assert!(
            bus.apply_batch(Batch::new("invalid range", vec![command]), context(104))
                .is_err()
        );
        assert_eq!(bus.project(), &before);
    }
}

#[test]
fn quantize_schema_describes_optional_extensions_and_bounds() {
    let schema = serde_json::to_value(schema_for!(QuantizeNotes)).unwrap();
    let required = schema["required"].as_array().unwrap();
    assert!(!required.contains(&serde_json::json!("swing")));
    assert!(!required.contains(&serde_json::json!("quantize_end")));
    assert_eq!(schema["properties"]["swing"]["minimum"], 0.0);
    assert_eq!(schema["properties"]["swing"]["maximum"], 1.0);
    assert_eq!(schema["properties"]["grid"]["minimum"], 1);
    let track_param = serde_json::to_string(&schema_for!(float_core::TrackParam)).unwrap();
    assert!(track_param.contains("pitch_bend_range"));
    assert!(track_param.contains("\"maximum\":24"));
}

#[test]
fn all_twelve_new_commands_apply_undo_and_redo() {
    let mut bus = CommandBus::new(fixture());
    let source_notes = midi_notes(bus.project()).to_vec();

    let duplicated = apply_roundtrip(
        &mut bus,
        Command::DuplicateClip(DuplicateClip {
            source_clip_id: clip_id(10),
            clipboard: None,
            new_clip_id: clip_id(11),
            target_track_id: track_id(3),
            at: ClipPlacement::Musical {
                start: BeatTick::new(1_920).unwrap(),
            },
        }),
        1,
    );
    assert_eq!(duplicated.clip(clip_id(11)).unwrap().0, track_id(3));

    let muted = apply_roundtrip(
        &mut bus,
        Command::SetClipMuted(SetClipMuted {
            clip_id: clip_id(10),
            muted: true,
        }),
        2,
    );
    assert!(muted.clip(clip_id(10)).unwrap().1.muted);

    let colored = apply_roundtrip(
        &mut bus,
        Command::SetClipColor(SetClipColor {
            clip_id: clip_id(10),
            color: Some("#12abEF".into()),
        }),
        3,
    );
    assert_eq!(
        colored.clip(clip_id(10)).unwrap().1.color.as_deref(),
        Some("#12abEF")
    );

    let added = apply_roundtrip(
        &mut bus,
        Command::AddMarker(AddMarker {
            marker_id: marker_id(20),
            name: "Verse".into(),
            position: ClipPlacement::Absolute {
                start: SampleTime::new(100).unwrap(),
            },
        }),
        4,
    );
    assert_eq!(added.markers()[0].name, "Verse");
    let moved = apply_roundtrip(
        &mut bus,
        Command::MoveMarker(MoveMarker {
            marker_id: marker_id(20),
            position: ClipPlacement::Musical {
                start: BeatTick::new(960).unwrap(),
            },
        }),
        5,
    );
    assert_eq!(
        moved.markers()[0].position,
        ClipPlacement::Musical {
            start: BeatTick::new(960).unwrap()
        }
    );
    let renamed = apply_roundtrip(
        &mut bus,
        Command::RenameMarker(RenameMarker {
            marker_id: marker_id(20),
            name: "Chorus".into(),
        }),
        6,
    );
    assert_eq!(renamed.markers()[0].name, "Chorus");
    let deleted = apply_roundtrip(
        &mut bus,
        Command::DeleteMarker(DeleteMarker {
            marker_id: marker_id(20),
        }),
        7,
    );
    assert!(deleted.markers().is_empty());

    let quantized = apply_roundtrip(
        &mut bus,
        Command::QuantizeNotes(QuantizeNotes {
            clip_id: clip_id(10),
            note_ids: source_notes.clone(),
            grid: BeatTick::new(480).unwrap(),
            strength: 1.0,
            swing: 0.0,
            quantize_end: false,
        }),
        8,
    );
    assert_eq!(midi_notes(&quantized)[0].start, BeatTick::ZERO);
    let current = midi_notes(bus.project()).to_vec();
    let transposed = apply_roundtrip(
        &mut bus,
        Command::TransposeNotes(TransposeNotes {
            clip_id: clip_id(10),
            note_ids: current,
            semitones: 12,
        }),
        9,
    );
    assert_eq!(midi_notes(&transposed)[0].key, 72);
    let current = midi_notes(bus.project()).to_vec();
    let humanized = apply_roundtrip(
        &mut bus,
        Command::HumanizeNotes(HumanizeNotes {
            clip_id: clip_id(10),
            note_ids: current,
            timing_range: 30.0,
            velocity_range: 20.0,
            seed: 42,
        }),
        10,
    );
    assert_ne!(midi_notes(&humanized), midi_notes(&transposed));
    let current = midi_notes(bus.project()).to_vec();
    let legato = apply_roundtrip(
        &mut bus,
        Command::LegatoNotes(LegatoNotes {
            clip_id: clip_id(10),
            note_ids: current,
        }),
        11,
    );
    assert!(midi_notes(&legato)[0].len.get() > 100);
    let reversed = apply_roundtrip(
        &mut bus,
        Command::SetClipReversed(SetClipReversed {
            clip_id: clip_id(12),
            reversed: true,
        }),
        12,
    );
    assert!(reversed.clip(clip_id(12)).unwrap().1.reversed);
}

fn humanized(seed: u64) -> Project {
    let mut bus = CommandBus::new(fixture());
    let notes = midi_notes(bus.project()).to_vec();
    apply_roundtrip(
        &mut bus,
        Command::HumanizeNotes(HumanizeNotes {
            clip_id: clip_id(10),
            note_ids: notes,
            timing_range: 40.0,
            velocity_range: 30.0,
            seed,
        }),
        1,
    )
}

#[test]
fn humanize_is_deterministic_for_same_seed_and_varies_for_different_seeds() {
    assert_eq!(humanized(123), humanized(123));
    assert_ne!(humanized(123), humanized(456));
}

#[test]
fn published_command_schema_contains_all_twelve_new_commands() {
    let schema = serde_json::to_string(&schema_for!(Command)).unwrap();
    for kind in [
        "duplicate_clip",
        "set_clip_muted",
        "set_clip_color",
        "add_marker",
        "move_marker",
        "rename_marker",
        "delete_marker",
        "quantize_notes",
        "transpose_notes",
        "humanize_notes",
        "legato_notes",
        "set_clip_reversed",
    ] {
        assert!(schema.contains(kind), "published schema is missing {kind}");
    }
}
