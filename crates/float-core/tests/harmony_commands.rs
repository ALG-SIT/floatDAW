//! Acceptance coverage for the chord track, key signatures and note conforming.

use float_core::{
    Actor, ApplyContext, Batch, BeatTick, ChordEvent, ChordId, ChordQuality, ChordSymbol,
    ClipContent, ClipId, ClipPlacement, Command, CommandBus, CommandError, CommandKind,
    CommandPolicy, ConformNotes, Db, DeleteChord, DeleteKeySignature, DiffOperation, DiffTarget,
    HarmonyFollowMode, KeySignature, KeySignatureId, MidiClipContent, MixerState, Note,
    PermissionClass, PermissionLevel, Project, ProjectId, ProjectMeta, ReplaceChords, ScaleMode,
    TimeSignature, Timestamp, Track, TrackId, TrackKind, TrackMixState, UpsertChord,
    UpsertKeySignature, command_capability,
};
use uuid::Uuid;

const BAR: i64 = 4 * float_core::TICKS_PER_QUARTER;

fn tick(value: i64) -> BeatTick {
    BeatTick::new(value).unwrap()
}

fn clip_id() -> ClipId {
    ClipId::from_uuid(Uuid::from_u128(10))
}

fn chord(id: u128, bar: i64, bars: i64, root: u8, quality: ChordQuality) -> ChordEvent {
    ChordEvent {
        id: ChordId::from_uuid(Uuid::from_u128(id)),
        start: tick(bar * BAR),
        length: tick(bars * BAR),
        symbol: ChordSymbol::new(root, quality).unwrap(),
    }
}

fn key(id: u128, bar: i64, tonic: u8, mode: ScaleMode) -> KeySignature {
    KeySignature {
        id: KeySignatureId::from_uuid(Uuid::from_u128(id)),
        position: tick(bar * BAR),
        tonic,
        mode,
    }
}

fn note(start: i64, key: u8) -> Note {
    Note::new(tick(start), tick(BAR / 4), key, 100)
}

/// One MIDI clip that starts at bar 1 and whose content begins one bar in (local_start),
/// so note positions exercise the clip-to-timeline mapping.
fn fixture() -> Project {
    let clip = float_core::Clip::new(
        clip_id(),
        ClipPlacement::Musical { start: tick(BAR) },
        float_core::ClipExtent::Musical { len: tick(2 * BAR) },
        ClipContent::Midi(MidiClipContent {
            // Timeline bar 1 (local 1 bar) and timeline bar 2 (local 2 bars).
            notes: vec![note(BAR, 65), note(2 * BAR, 65)],
            events: Vec::new(),
            local_start: tick(BAR),
            local_len: tick(3 * BAR),
        }),
        float_core::ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(Uuid::from_u128(1)),
        48_000,
        float_core::TempoMap::constant(48_000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    Project::new(
        meta,
        vec![Track::with_clips(
            TrackId::from_uuid(Uuid::from_u128(2)),
            TrackKind::Midi,
            "Keys",
            vec![clip],
            TrackMixState::default(),
        )],
        MixerState::default(),
        Vec::new(),
    )
    .unwrap()
}

fn policy() -> CommandPolicy {
    CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64)
}

fn context(timestamp: i64) -> ApplyContext {
    ApplyContext::execute(Actor::User, Timestamp::new(timestamp), policy()).with_confirmation(true)
}

fn apply(bus: &mut CommandBus, commands: Vec<Command>, timestamp: i64) -> Result<(), CommandError> {
    bus.apply_batch(Batch::new("harmony", commands), context(timestamp))
        .map(|_| ())
}

fn notes(project: &Project) -> Vec<u8> {
    let (_, clip) = project.clip(clip_id()).unwrap();
    let ClipContent::Midi(midi) = &clip.content else {
        panic!("expected MIDI");
    };
    midi.notes.iter().map(|note| note.key).collect()
}

#[test]
fn chord_track_edits_are_sorted_undoable_and_redoable() {
    let mut bus = CommandBus::new(fixture());
    let empty = bus.project().clone();
    apply(
        &mut bus,
        vec![
            Command::UpsertChord(UpsertChord {
                chord: chord(2, 1, 1, 7, ChordQuality::Dominant7),
            }),
            Command::UpsertChord(UpsertChord {
                chord: chord(1, 0, 1, 0, ChordQuality::Major),
            }),
            Command::UpsertKeySignature(UpsertKeySignature {
                key: key(1, 0, 0, ScaleMode::Major),
            }),
        ],
        1,
    )
    .unwrap();
    let edited = bus.project().clone();
    let roots: Vec<u8> = edited
        .harmony()
        .chords
        .iter()
        .map(|c| c.symbol.root)
        .collect();
    assert_eq!(roots, vec![0, 7], "chords are kept sorted by start");
    assert_eq!(edited.harmony().key_at(0).unwrap().mode, ScaleMode::Major);

    bus.undo(&policy(), true).unwrap();
    assert_eq!(bus.project(), &empty);
    bus.redo(&policy(), true).unwrap();
    assert_eq!(bus.project(), &edited);

    // Upsert with an existing ID moves and re-spells it instead of duplicating.
    let mut moved = chord(2, 2, 2, 9, ChordQuality::Minor7);
    moved.symbol.bass = Some(7);
    apply(
        &mut bus,
        vec![Command::UpsertChord(UpsertChord {
            chord: moved.clone(),
        })],
        2,
    )
    .unwrap();
    assert_eq!(bus.project().harmony().chords.len(), 2);
    assert_eq!(bus.project().harmony().chords[1], moved);
    bus.undo(&policy(), true).unwrap();
    assert_eq!(bus.project(), &edited);
}

#[test]
fn overlapping_chords_and_duplicate_key_positions_are_rejected_atomically() {
    let mut bus = CommandBus::new(fixture());
    apply(
        &mut bus,
        vec![Command::UpsertChord(UpsertChord {
            chord: chord(1, 0, 2, 0, ChordQuality::Major),
        })],
        1,
    )
    .unwrap();
    let before = bus.project().clone();
    // The second command overlaps bar 1 of the existing two-bar chord.
    let error = apply(
        &mut bus,
        vec![
            Command::UpsertKeySignature(UpsertKeySignature {
                key: key(1, 0, 0, ScaleMode::Major),
            }),
            Command::UpsertChord(UpsertChord {
                chord: chord(2, 1, 1, 5, ChordQuality::Major),
            }),
        ],
        2,
    )
    .unwrap_err();
    assert!(matches!(error, CommandError::Project(_)), "{error:?}");
    assert_eq!(bus.project(), &before, "batch must leave no partial edit");

    apply(
        &mut bus,
        vec![Command::UpsertKeySignature(UpsertKeySignature {
            key: key(1, 0, 0, ScaleMode::Major),
        })],
        3,
    )
    .unwrap();
    let error = apply(
        &mut bus,
        vec![Command::UpsertKeySignature(UpsertKeySignature {
            key: key(2, 0, 9, ScaleMode::NaturalMinor),
        })],
        4,
    )
    .unwrap_err();
    assert!(matches!(error, CommandError::Project(_)), "{error:?}");
}

#[test]
fn invalid_symbols_and_lengths_are_rejected_before_apply() {
    let mut bus = CommandBus::new(fixture());
    let mut bad_root = chord(1, 0, 1, 0, ChordQuality::Major);
    bad_root.symbol.root = 12;
    let mut empty = chord(2, 0, 1, 0, ChordQuality::Major);
    empty.length = BeatTick::ZERO;
    for chord in [bad_root, empty] {
        assert!(
            apply(
                &mut bus,
                vec![Command::UpsertChord(UpsertChord { chord })],
                1
            )
            .is_err()
        );
    }
    assert!(bus.project().harmony().is_empty());
}

#[test]
fn harmony_removals_require_existing_targets_and_are_reversible() {
    for kind in [
        CommandKind::DeleteChord,
        CommandKind::DeleteKeySignature,
        CommandKind::ReplaceChords,
    ] {
        assert_eq!(
            command_capability(kind).permission_class(),
            PermissionClass::Safe
        );
    }
    for kind in [
        CommandKind::UpsertChord,
        CommandKind::UpsertKeySignature,
        CommandKind::ConformNotes,
    ] {
        assert_eq!(
            command_capability(kind).permission_class(),
            PermissionClass::Safe
        );
    }
    let mut bus = CommandBus::new(fixture());
    let missing = ChordId::from_uuid(Uuid::from_u128(99));
    assert_eq!(
        apply(
            &mut bus,
            vec![Command::DeleteChord(DeleteChord { chord_id: missing })],
            1
        )
        .unwrap_err(),
        CommandError::ChordNotFound(missing)
    );
    apply(
        &mut bus,
        vec![
            Command::UpsertChord(UpsertChord {
                chord: chord(1, 0, 1, 0, ChordQuality::Major),
            }),
            Command::UpsertKeySignature(UpsertKeySignature {
                key: key(1, 0, 0, ScaleMode::Major),
            }),
        ],
        2,
    )
    .unwrap();
    apply(
        &mut bus,
        vec![
            Command::DeleteChord(DeleteChord {
                chord_id: ChordId::from_uuid(Uuid::from_u128(1)),
            }),
            Command::DeleteKeySignature(DeleteKeySignature {
                key_id: KeySignatureId::from_uuid(Uuid::from_u128(1)),
            }),
        ],
        3,
    )
    .unwrap();
    assert!(bus.project().harmony().is_empty());
}

#[test]
fn replace_chords_swaps_a_range_and_reports_each_change() {
    let mut bus = CommandBus::new(fixture());
    apply(
        &mut bus,
        vec![
            Command::UpsertChord(UpsertChord {
                chord: chord(1, 0, 1, 0, ChordQuality::Major),
            }),
            Command::UpsertChord(UpsertChord {
                chord: chord(2, 1, 2, 7, ChordQuality::Major),
            }),
            Command::UpsertChord(UpsertChord {
                chord: chord(3, 4, 1, 5, ChordQuality::Major),
            }),
        ],
        1,
    )
    .unwrap();
    let before = bus.project().clone();
    let replace = ReplaceChords {
        start: tick(0),
        end: tick(2 * BAR),
        chords: vec![
            chord(10, 0, 1, 9, ChordQuality::Minor),
            chord(11, 1, 1, 2, ChordQuality::Minor),
        ],
    };
    let diff = float_core::CommandImpl::describe(&replace, bus.project());
    let deletes = diff
        .changes()
        .iter()
        .filter(|c| c.operation == DiffOperation::Delete)
        .count();
    let adds = diff
        .changes()
        .iter()
        .filter(|c| c.operation == DiffOperation::Add)
        .count();
    // Chord 2 (bars 1-3) overlaps the range, so it is removed whole.
    assert_eq!((deletes, adds), (2, 2));
    assert!(
        diff.changes()
            .iter()
            .all(|c| matches!(c.target, DiffTarget::Chord(_)))
    );

    apply(&mut bus, vec![Command::ReplaceChords(replace)], 2).unwrap();
    let roots: Vec<u8> = bus
        .project()
        .harmony()
        .chords
        .iter()
        .map(|c| c.symbol.root)
        .collect();
    assert_eq!(roots, vec![9, 2, 5], "chord outside the range survives");
    bus.undo(&policy(), true).unwrap();
    assert_eq!(bus.project(), &before);

    // A replacement chord outside the range is rejected.
    let outside = ReplaceChords {
        start: tick(0),
        end: tick(BAR),
        chords: vec![chord(12, 1, 1, 0, ChordQuality::Major)],
    };
    assert!(matches!(
        apply(&mut bus, vec![Command::ReplaceChords(outside)], 3),
        Err(CommandError::ChordOutsideRange(_))
    ));
    assert_eq!(bus.project(), &before);
}

#[test]
fn conform_notes_uses_absolute_timeline_positions() {
    let mut bus = CommandBus::new(fixture());
    // Bar 1: Am, bar 2: G. Both notes are F (65).
    apply(
        &mut bus,
        vec![
            Command::UpsertKeySignature(UpsertKeySignature {
                key: key(1, 0, 0, ScaleMode::Major),
            }),
            Command::UpsertChord(UpsertChord {
                chord: chord(1, 1, 1, 9, ChordQuality::Minor),
            }),
            Command::UpsertChord(UpsertChord {
                chord: chord(2, 2, 1, 7, ChordQuality::Major),
            }),
        ],
        1,
    )
    .unwrap();
    let original = bus.project().clone();
    let note_ids = {
        let (_, clip) = original.clip(clip_id()).unwrap();
        let ClipContent::Midi(midi) = &clip.content else {
            unreachable!()
        };
        midi.notes.clone()
    };
    apply(
        &mut bus,
        vec![Command::ConformNotes(ConformNotes {
            clip_id: clip_id(),
            note_ids: note_ids.clone(),
            mode: HarmonyFollowMode::Chord,
            reference_root: None,
        })],
        2,
    )
    .unwrap();
    // F over Am -> E (64); F over G -> G (67) is 2 away, D (62) 3 away, so G.
    assert_eq!(notes(bus.project()), vec![64, 67]);
    bus.undo(&policy(), true).unwrap();
    assert_eq!(bus.project(), &original);

    apply(
        &mut bus,
        vec![Command::ConformNotes(ConformNotes {
            clip_id: clip_id(),
            note_ids,
            mode: HarmonyFollowMode::Bass,
            reference_root: None,
        })],
        3,
    )
    .unwrap();
    // Nearest A to 65 is 69; nearest G is 67.
    assert_eq!(notes(bus.project()), vec![69, 67]);
}

#[test]
fn conform_rejects_unknown_notes_and_bad_reference_root() {
    let mut bus = CommandBus::new(fixture());
    let before = bus.project().clone();
    let unknown = ConformNotes {
        clip_id: clip_id(),
        note_ids: vec![note(0, 1)],
        mode: HarmonyFollowMode::Scale,
        reference_root: None,
    };
    assert!(apply(&mut bus, vec![Command::ConformNotes(unknown)], 1).is_err());
    let bad_root = ConformNotes {
        clip_id: clip_id(),
        note_ids: vec![],
        mode: HarmonyFollowMode::Parallel,
        reference_root: Some(12),
    };
    assert!(apply(&mut bus, vec![Command::ConformNotes(bad_root)], 2).is_err());
    assert_eq!(bus.project(), &before);
}

#[test]
fn harmony_commands_roundtrip_through_json_and_published_schema() {
    let command = Command::UpsertChord(UpsertChord {
        chord: chord(1, 0, 1, 2, ChordQuality::Minor7),
    });
    let json = serde_json::to_value(&command).unwrap();
    assert_eq!(json["kind"], "upsert_chord");
    assert_eq!(json["payload"]["chord"]["symbol"]["quality"], "minor7");
    let back: Command = serde_json::from_value(json).unwrap();
    assert_eq!(back, command);
    let schema = serde_json::to_string(&schemars::schema_for!(Command)).unwrap();
    for kind in [
        "upsert_chord",
        "delete_chord",
        "replace_chords",
        "upsert_key_signature",
        "delete_key_signature",
        "conform_notes",
    ] {
        assert!(schema.contains(kind), "published schema lacks {kind}");
    }
}
