//! Command, undo, validation, and backward-compatibility coverage for task 0057.

use float_core::{
    Actor, AddClip, ApplyContext, AudioClipContent, Batch, ClipContent, ClipExtent, ClipId,
    ClipPlacement, Command, CommandBus, CommandPolicy, MediaAsset, MediaId, MediaStorageMode,
    MixerState, PermissionLevel, Project, ProjectId, ProjectMeta, SampleTime, SetClipLoop,
    SetClipPitch, StretchMode, TimeSignature, Timestamp, Track, TrackId, TrackKind,
};
use uuid::Uuid;

fn id(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn project() -> (Project, TrackId, ClipId) {
    let track_id = TrackId::from_uuid(id(1));
    let clip_id = ClipId::from_uuid(id(2));
    let media_id = MediaId::from_uuid(id(3));
    let meta = ProjectMeta::new(
        2,
        ProjectId::from_uuid(id(4)),
        48_000,
        float_core::TempoMap::constant(48_000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let asset = MediaAsset::new(
        media_id,
        None,
        "media/proxy/test.wav".to_owned(),
        "hash".to_owned(),
        MediaStorageMode::CopiedOriginal,
    );
    let project = Project::new(
        meta,
        vec![Track::new(track_id, TrackKind::Audio, "Audio")],
        MixerState::default(),
        vec![asset],
    )
    .unwrap();
    let mut bus = CommandBus::new(project);
    bus.apply_batch(
        Batch::new(
            "add clip",
            vec![Command::AddClip(AddClip {
                track: track_id,
                clip: clip_id,
                placement: ClipPlacement::Absolute {
                    start: SampleTime::ZERO,
                },
                extent: ClipExtent::samples(4).unwrap(),
                content: ClipContent::Audio(
                    AudioClipContent::new(media_id, SampleTime::ZERO, 4, StretchMode::None)
                        .unwrap(),
                ),
            })],
        ),
        context(),
    )
    .unwrap();
    (bus.project().clone(), track_id, clip_id)
}

fn context() -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(1),
        CommandPolicy::new(
            PermissionLevel::ExecuteDestructiveRequiresConfirm,
            true,
            true,
            Vec::new(),
            64,
        ),
    )
    .with_confirmation(true)
}

#[test]
fn pitch_and_loop_are_undoable_and_loop_allows_right_extension() {
    let (project, _, clip_id) = project();
    let before = project.clone();
    let mut bus = CommandBus::new(project);
    bus.apply_batch(
        Batch::new(
            "pitch and loop",
            vec![
                Command::SetClipPitch(SetClipPitch {
                    clip: clip_id,
                    semitones: 7.25,
                }),
                Command::SetClipLoop(SetClipLoop {
                    clip: clip_id,
                    looped: true,
                }),
                Command::TrimClip(float_core::TrimClip {
                    clip: clip_id,
                    edge: float_core::Edge::End,
                    new_length: float_core::DurationValue::Samples(12),
                }),
            ],
        ),
        context(),
    )
    .unwrap();
    let (_, clip) = bus.project().clip(clip_id).unwrap();
    let ClipContent::Audio(audio) = &clip.content else {
        unreachable!();
    };
    assert_eq!(audio.pitch_semitones, 7.25);
    assert!(audio.looped);
    assert_eq!(audio.source_len, 4);
    assert_eq!(clip.extent, ClipExtent::Samples { len: 12 });
    bus.undo(
        &CommandPolicy::new(
            PermissionLevel::ExecuteDestructiveRequiresConfirm,
            true,
            true,
            Vec::new(),
            64,
        ),
        true,
    )
    .unwrap();
    assert_eq!(bus.project(), &before);
}

#[test]
fn legacy_audio_content_defaults_pitch_and_loop() {
    let media = MediaId::from_uuid(id(9));
    let value = serde_json::json!({
        "media_id": media,
        "source_start": 0,
        "source_len": 64,
        "stretch": { "type": "none" }
    });
    let content: AudioClipContent = serde_json::from_value(value).unwrap();
    assert_eq!(content.pitch_semitones, 0.0);
    assert!(!content.looped);
}

#[test]
fn pitch_range_is_enforced() {
    let (project, _, clip_id) = project();
    let mut bus = CommandBus::new(project);
    let error = bus
        .apply_batch(
            Batch::new(
                "invalid pitch",
                vec![Command::SetClipPitch(SetClipPitch {
                    clip: clip_id,
                    semitones: 24.01,
                })],
            ),
            context(),
        )
        .unwrap_err();
    assert!(error.to_string().contains("between -24 and 24"));
}
