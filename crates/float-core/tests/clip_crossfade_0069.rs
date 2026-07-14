//! Command, validation, structured-diff, and single-undo coverage for task 0069.

use float_core::{
    Actor, ApplyBatchResult, ApplyContext, AudioClipContent, Batch, Clip, ClipContent, ClipExtent,
    ClipFades, ClipId, ClipPlacement, Command, CommandBus, CommandError, CommandImpl,
    CommandPolicy, Db, DurationValue, Fade, FadeCurve, MediaAsset, MediaId, MediaStorageMode,
    MixerState, PermissionLevel, Project, ProjectId, ProjectMeta, SampleTime, SetCrossfade,
    StretchMode, TimeSignature, Timestamp, Track, TrackId, TrackKind, TrackMixState,
};
use uuid::Uuid;

fn id(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn clip_id(value: u128) -> ClipId {
    ClipId::from_uuid(id(value))
}

fn track_id(value: u128) -> TrackId {
    TrackId::from_uuid(id(value))
}

fn media_id(value: u128) -> MediaId {
    MediaId::from_uuid(id(value))
}

fn audio_clip(value: u128, start: i64, len: i64) -> Clip {
    Clip::new(
        clip_id(value),
        ClipPlacement::Absolute {
            start: SampleTime::new(start).unwrap(),
        },
        ClipExtent::samples(len).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media_id(1), SampleTime::ZERO, len, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap()
}

fn project(clips: Vec<Clip>) -> Project {
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(id(1)),
        48_000,
        float_core::TempoMap::constant(48_000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let track = Track::with_clips(
        track_id(1),
        TrackKind::Audio,
        "crossfade",
        clips,
        TrackMixState::default(),
    );
    let asset = MediaAsset::new(
        media_id(1),
        None,
        "media/proxy/crossfade.wav",
        "crossfade-hash",
        MediaStorageMode::CopiedOriginal,
    );
    Project::new(meta, vec![track], MixerState::default(), vec![asset]).unwrap()
}

fn context(timestamp: i64) -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(timestamp),
        CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
    )
}

fn command(len: i64) -> Command {
    Command::SetCrossfade(SetCrossfade {
        track: track_id(1),
        left_clip: clip_id(10),
        right_clip: clip_id(11),
        len: DurationValue::Samples(len),
        curve: FadeCurve::EqualPower,
    })
}

#[test]
fn set_and_clear_crossfade_each_round_trip_in_one_undo() {
    let mut bus = CommandBus::new(project(vec![
        audio_clip(10, 0, 100),
        audio_clip(11, 80, 100),
    ]));
    let original = bus.project().clone();

    let result = bus
        .apply_batch(Batch::new("Set crossfade", vec![command(20)]), context(1))
        .unwrap();
    let ApplyBatchResult::Committed(commit) = result else {
        panic!("crossfade must commit");
    };
    assert_eq!(commit.structured_diff().changes().len(), 2);
    assert_eq!(commit.structured_diff().impact().affected_entities(), 2);
    let set_state = bus.project().clone();
    let (_, left) = set_state.clip(clip_id(10)).unwrap();
    let (_, right) = set_state.clip(clip_id(11)).unwrap();
    let expected = Fade::new(DurationValue::Samples(20), FadeCurve::EqualPower).unwrap();
    assert_eq!(left.fades.fade_out, Some(expected));
    assert_eq!(right.fades.fade_in, Some(expected));

    bus.undo(
        &CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
        false,
    )
    .unwrap();
    assert_eq!(bus.project(), &original);
    bus.redo(
        &CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
        false,
    )
    .unwrap();
    assert_eq!(bus.project(), &set_state);

    bus.apply_batch(Batch::new("Clear crossfade", vec![command(0)]), context(2))
        .unwrap();
    let (_, left) = bus.project().clip(clip_id(10)).unwrap();
    let (_, right) = bus.project().clip(clip_id(11)).unwrap();
    assert_eq!(left.fades.fade_out, None);
    assert_eq!(right.fades.fade_in, None);

    bus.undo(
        &CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
        false,
    )
    .unwrap();
    assert_eq!(bus.project(), &set_state);
}

#[test]
fn crossfade_rejects_gaps_non_adjacent_pairs_and_partial_lengths() {
    let gapped = project(vec![audio_clip(10, 0, 100), audio_clip(11, 100, 100)]);
    assert_eq!(
        command(20).validate(&gapped),
        Err(CommandError::CrossfadeNoOverlap)
    );

    let separated = project(vec![
        audio_clip(10, 0, 200),
        audio_clip(12, 50, 200),
        audio_clip(11, 100, 200),
    ]);
    assert_eq!(
        command(100).validate(&separated),
        Err(CommandError::CrossfadeNotAdjacent)
    );

    let overlapping = project(vec![audio_clip(10, 0, 100), audio_clip(11, 80, 100)]);
    assert_eq!(
        command(10).validate(&overlapping),
        Err(CommandError::CrossfadeLengthMismatch {
            expected_samples: 20,
            left_samples: 10,
            right_samples: 10,
        })
    );
}

#[test]
fn crossfade_json_defaults_to_equal_power() {
    let mut value = serde_json::to_value(command(20)).unwrap();
    value["payload"].as_object_mut().unwrap().remove("curve");
    let decoded: Command = serde_json::from_value(value).unwrap();
    let Command::SetCrossfade(decoded) = decoded else {
        panic!("expected SetCrossfade");
    };
    assert_eq!(decoded.curve, FadeCurve::EqualPower);
}
