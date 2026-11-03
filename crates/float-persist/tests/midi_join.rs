//! MIDI join transactions survive project persistence.
use float_core::{
    Actor, AddClip, ApplyContext, Batch, BeatTick, Clip, ClipContent, ClipExtent, ClipFades,
    ClipId, ClipPlacement, Command, CommandBus, CommandPolicy, Db, DeleteClip, MidiClipContent,
    MidiEvent, MidiEventKind, MixerState, Note, PermissionLevel, Project, ProjectId, ProjectMeta,
    TempoMap, TimeSignature, Timestamp, Track, TrackId, TrackKind, TrackMixState,
};
use float_persist::{load_project, save_project};
use uuid::Uuid;

fn tick(value: i64) -> BeatTick {
    BeatTick::new(value).unwrap()
}
fn cid(value: u128) -> ClipId {
    ClipId::from_uuid(Uuid::from_u128(value))
}

#[test]
fn confirmed_join_undo_redo_save_reload_preserves_midi() {
    let track_id = TrackId::from_uuid(Uuid::from_u128(2));
    let content = |start, key| MidiClipContent {
        notes: vec![Note {
            start: tick(start),
            len: tick(20),
            key,
            velocity: 90,
            channel: 0,
        }],
        events: vec![MidiEvent {
            at: tick(start),
            kind: MidiEventKind::PitchBend { value: 100 },
            channel: 0,
        }],
        local_start: tick(20),
        local_len: tick(100),
    };
    let clip = |id, start, key| {
        Clip::new(
            cid(id),
            ClipPlacement::Musical { start: tick(start) },
            ClipExtent::Musical { len: tick(100) },
            ClipContent::Midi(content(30, key)),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap()
    };
    let meta = ProjectMeta::new(
        float_persist::SCHEMA_VERSION,
        ProjectId::from_uuid(Uuid::from_u128(1)),
        48_000,
        TempoMap::constant(48_000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let track = Track::with_clips(
        track_id,
        TrackKind::Midi,
        "MIDI",
        vec![clip(20, 100, 60), clip(21, 300, 62)],
        TrackMixState::default(),
    );
    let before = Project::new(meta, vec![track], MixerState::default(), vec![]).unwrap();
    let mut bus = CommandBus::new(before.clone());
    let joined = MidiClipContent {
        notes: vec![
            Note {
                start: tick(10),
                len: tick(20),
                key: 60,
                velocity: 90,
                channel: 0,
            },
            Note {
                start: tick(210),
                len: tick(20),
                key: 62,
                velocity: 90,
                channel: 0,
            },
        ],
        events: vec![
            MidiEvent {
                at: tick(10),
                kind: MidiEventKind::PitchBend { value: 100 },
                channel: 0,
            },
            MidiEvent {
                at: tick(210),
                kind: MidiEventKind::PitchBend { value: 100 },
                channel: 0,
            },
        ],
        local_start: tick(0),
        local_len: tick(300),
    };
    let batch = Batch::new(
        "Join",
        vec![
            Command::DeleteClip(DeleteClip { clip: cid(20) }),
            Command::DeleteClip(DeleteClip { clip: cid(21) }),
            Command::AddClip(AddClip {
                track: track_id,
                clip: cid(22),
                placement: ClipPlacement::Musical { start: tick(100) },
                extent: ClipExtent::Musical { len: tick(300) },
                content: ClipContent::Midi(joined),
            }),
        ],
    );
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 16);
    bus.apply_batch(
        batch,
        ApplyContext::execute(Actor::User, Timestamp::new(1), policy.clone())
            .with_confirmation(true),
    )
    .unwrap();
    let after = bus.project().clone();
    bus.undo(&policy, true).unwrap();
    assert_eq!(bus.project(), &before);
    bus.redo(&policy, true).unwrap();
    assert_eq!(bus.project(), &after);
    let dir = tempfile::tempdir().unwrap();
    save_project(dir.path(), bus.project(), bus.revision(), "test").unwrap();
    let loaded = load_project(dir.path());
    assert_eq!(loaded.loaded().unwrap().project(), &after);
}
