//! Transaction, permission, history, and structured-diff acceptance tests.

use float_core::{
    Actor, AddClip, AddMediaAsset, AddTrack, ApplyBatchResult, ApplyContext, AudioClipContent,
    Batch, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Command, CommandBus,
    CommandError, CommandKind, CommandPolicy, Db, DeleteClip, DeleteTrack, DurationValue, Edge,
    Fade, FadeCurve, MediaAsset, MediaId, MediaStorageMode, MixerState, MoveClip, PermissionLevel,
    Project, ProjectId, ProjectMeta, SampleTime, SetClipGain, SetClipTimebase, SetFade, SetTempo,
    SetTrackParam, SplitClip, StretchMode, TimeBase, TimeSignature, Timestamp, Track, TrackId,
    TrackKind, TrackMixState, TrackParam, TrimClip,
};
use proptest::prelude::*;
use uuid::Uuid;

const PROPERTY_CASES: u32 = 256;

fn project_id(value: u128) -> ProjectId {
    ProjectId::from_uuid(Uuid::from_u128(value))
}

fn track_id(value: u128) -> TrackId {
    TrackId::from_uuid(Uuid::from_u128(value))
}

fn clip_id(value: u128) -> ClipId {
    ClipId::from_uuid(Uuid::from_u128(value))
}

fn media_id(value: u128) -> MediaId {
    MediaId::from_uuid(Uuid::from_u128(value))
}

fn media_asset() -> MediaAsset {
    MediaAsset::new(
        media_id(10),
        None,
        "media/proxy/10.wav",
        "hash-10",
        MediaStorageMode::ExternalOriginalWithProxy,
    )
}

fn project(tracks: Vec<Track>) -> Project {
    let tempo_map = float_core::TempoMap::constant(48_000, 120.0).unwrap();
    let meta = ProjectMeta::new(
        1,
        project_id(1),
        48_000,
        tempo_map,
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    Project::new(meta, tracks, MixerState::default(), vec![media_asset()]).unwrap()
}

fn project_with_bpm(tracks: Vec<Track>, bpm: f64) -> Project {
    let tempo_map = float_core::TempoMap::constant(48_000, bpm).unwrap();
    let meta = ProjectMeta::new(
        1,
        project_id(1),
        48_000,
        tempo_map,
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    Project::new(meta, tracks, MixerState::default(), vec![media_asset()]).unwrap()
}

fn audio_clip(id: u128, sample: i64, length: i64) -> Clip {
    Clip::new(
        clip_id(id),
        ClipPlacement::Absolute {
            start: SampleTime::new(sample).unwrap(),
        },
        ClipExtent::samples(length).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media_id(10), SampleTime::ZERO, length, StretchMode::None)
                .unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap()
}

fn audio_track(id: u128, clips: Vec<Clip>) -> Track {
    Track::with_clips(
        track_id(id),
        TrackKind::Audio,
        format!("Audio {id}"),
        clips,
        TrackMixState::default(),
    )
}

fn permissive_policy(max_batch_size: usize) -> CommandPolicy {
    CommandPolicy::new(
        PermissionLevel::ExecuteDestructiveRequiresConfirm,
        true,
        true,
        Vec::new(),
        max_batch_size,
    )
}

fn user_context(timestamp: i64, policy: CommandPolicy) -> ApplyContext {
    ApplyContext::execute(Actor::User, Timestamp::new(timestamp), policy)
}

#[test]
fn imported_media_is_registered_only_through_command_bus() {
    let mut bus = CommandBus::new(project(Vec::new()));
    let imported = MediaAsset::new(
        media_id(11),
        Some("media/original/hash.wav".to_owned()),
        "media/proxy/hash-48000.wav",
        "hash-11",
        MediaStorageMode::CopiedOriginal,
    );

    bus.apply_batch(
        Batch::new(
            "Import media",
            vec![Command::AddMediaAsset(AddMediaAsset {
                asset: imported.clone(),
            })],
        ),
        user_context(1, permissive_policy(8)),
    )
    .unwrap();

    assert_eq!(bus.project().media_asset(media_id(11)), Some(&imported));
    assert_eq!(bus.revision().get(), 1);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(PROPERTY_CASES))]

    #[test]
    fn dry_run_failure_never_partially_applies(
        id in 2u128..=u128::MAX,
        suffix in "[a-zA-Z0-9 _-]{0,24}",
    ) {
        let mut bus = CommandBus::new(project(Vec::new()));
        let before = bus.clone();
        let id = track_id(id);
        let batch = Batch::new(
            "duplicate during dry-run",
            vec![
                Command::AddTrack(AddTrack {
                    id,
                    kind: TrackKind::Audio,
                    name: format!("first {suffix}"),
                }),
                Command::AddTrack(AddTrack {
                    id,
                    kind: TrackKind::Audio,
                    name: format!("second {suffix}"),
                }),
            ],
        );

        let error = bus
            .apply_batch(batch, user_context(1, permissive_policy(16)))
            .unwrap_err();

        prop_assert_eq!(error, CommandError::DuplicateTrack(id));
        prop_assert_eq!(bus, before);
    }
}

#[test]
fn snapshot_undo_redo_roundtrip_restores_project_state() {
    let mut bus = CommandBus::new(project(Vec::new()));
    let before = bus.project().clone();
    let result = bus
        .apply_batch(
            Batch::new(
                "add track",
                vec![Command::AddTrack(AddTrack {
                    id: track_id(2),
                    kind: TrackKind::Audio,
                    name: "Voice".into(),
                })],
            ),
            user_context(10, permissive_policy(16)),
        )
        .unwrap();
    assert!(matches!(result, ApplyBatchResult::Committed(_)));
    let after = bus.project().clone();

    bus.undo(&permissive_policy(16), false).unwrap();
    assert_eq!(bus.project(), &before);
    bus.redo(&permissive_policy(16), false).unwrap();
    assert_eq!(bus.project(), &after);
    assert_eq!(bus.revision().get(), 3);
}

#[test]
fn batch_can_add_track_then_add_clip_to_that_track_and_undo_both() {
    let mut bus = CommandBus::new(project(Vec::new()));
    let before = bus.project().clone();

    bus.apply_batch(
        Batch::new(
            "add track with clip",
            vec![
                Command::AddTrack(AddTrack {
                    id: track_id(2),
                    kind: TrackKind::Audio,
                    name: "Voice".into(),
                }),
                Command::AddClip(AddClip {
                    track: track_id(2),
                    clip: clip_id(20),
                    placement: ClipPlacement::Absolute {
                        start: SampleTime::new(100).unwrap(),
                    },
                    extent: ClipExtent::samples(480).unwrap(),
                    content: ClipContent::Audio(
                        AudioClipContent::new(
                            media_id(10),
                            SampleTime::ZERO,
                            480,
                            StretchMode::None,
                        )
                        .unwrap(),
                    ),
                }),
            ],
        ),
        user_context(1, permissive_policy(16)),
    )
    .unwrap();

    assert!(bus.project().track(track_id(2)).is_some());
    assert!(bus.project().clip(clip_id(20)).is_some());
    assert_eq!(bus.history().len(), 1);

    bus.undo(&permissive_policy(16), false).unwrap();
    assert_eq!(bus.project(), &before);
}

#[test]
fn dependent_batch_failure_leaves_complete_bus_state_unchanged() {
    let mut bus = CommandBus::new(project(Vec::new()));
    let before = bus.clone();

    let error = bus
        .apply_batch(
            Batch::new(
                "invalid dependent clip",
                vec![
                    Command::AddTrack(AddTrack {
                        id: track_id(2),
                        kind: TrackKind::Audio,
                        name: "Voice".into(),
                    }),
                    Command::AddClip(AddClip {
                        track: track_id(999),
                        clip: clip_id(20),
                        placement: ClipPlacement::Absolute {
                            start: SampleTime::ZERO,
                        },
                        extent: ClipExtent::samples(480).unwrap(),
                        content: ClipContent::Audio(
                            AudioClipContent::new(
                                media_id(10),
                                SampleTime::ZERO,
                                480,
                                StretchMode::None,
                            )
                            .unwrap(),
                        ),
                    }),
                ],
            ),
            user_context(1, permissive_policy(16)),
        )
        .unwrap_err();

    assert_eq!(error, CommandError::TrackNotFound(track_id(999)));
    assert_eq!(bus, before);
}

#[test]
fn destructive_command_is_rejected_or_requires_confirmation() {
    let track = audio_track(2, Vec::new());
    let mut safe_bus = CommandBus::new(project(vec![track.clone()]));
    let batch = Batch::new(
        "delete",
        vec![Command::DeleteTrack(DeleteTrack { track: track.id() })],
    );
    let error = safe_bus
        .apply_batch(
            batch.clone(),
            user_context(
                1,
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
            ),
        )
        .unwrap_err();
    assert_eq!(error, CommandError::DestructiveNotAllowed);

    let mut confirm_bus = CommandBus::new(project(vec![track]));
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 16);
    let error = confirm_bus
        .apply_batch(batch.clone(), user_context(2, policy.clone()))
        .unwrap_err();
    assert_eq!(
        error,
        CommandError::ConfirmationRequired {
            kind: Some(CommandKind::DeleteTrack)
        }
    );
    confirm_bus
        .apply_batch(batch, user_context(3, policy).with_confirmation(true))
        .unwrap();
    assert!(confirm_bus.project().tracks().is_empty());
}

#[test]
fn result_diff_can_make_a_safe_command_destructive() {
    let track = audio_track(2, vec![audio_clip(20, 0, 48_000)]);
    let mut bus = CommandBus::new(project(vec![track]));
    let batch = Batch::new(
        "trim to zero",
        vec![Command::TrimClip(float_core::TrimClip {
            clip: clip_id(20),
            edge: float_core::Edge::End,
            new_length: DurationValue::Samples(0),
        })],
    );

    let error = bus
        .apply_batch(
            batch,
            user_context(
                1,
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
            ),
        )
        .unwrap_err();

    assert_eq!(error, CommandError::DestructiveNotAllowed);
}

#[test]
fn planned_command_returns_phase_in_not_available_error() {
    let mut bus = CommandBus::new(project(Vec::new()));
    let error = bus
        .apply_batch(
            Batch::new(
                "tempo",
                vec![Command::SetTempo(SetTempo {
                    bpm: 90.0,
                    at: None,
                })],
            ),
            user_context(1, permissive_policy(16)),
        )
        .unwrap_err();

    assert_eq!(
        error,
        CommandError::NotAvailable {
            kind: CommandKind::SetTempo,
            planned_phase: Some(1),
        }
    );
}

#[test]
fn batch_count_and_result_impact_are_both_bounded() {
    let track = audio_track(
        2,
        vec![
            audio_clip(20, 0, 100),
            audio_clip(21, 100, 100),
            audio_clip(22, 200, 100),
        ],
    );
    let mut count_bus = CommandBus::new(project(vec![track.clone()]));
    let count_error = count_bus
        .apply_batch(
            Batch::new(
                "two params",
                vec![
                    Command::SetTrackParam(SetTrackParam {
                        track: track.id(),
                        value: TrackParam::Mute(true),
                    }),
                    Command::SetTrackParam(SetTrackParam {
                        track: track.id(),
                        value: TrackParam::Solo(true),
                    }),
                ],
            ),
            user_context(1, permissive_policy(1)),
        )
        .unwrap_err();
    assert_eq!(
        count_error,
        CommandError::BatchTooLarge {
            actual: 2,
            maximum: 1,
        }
    );

    let mut impact_bus = CommandBus::new(project(vec![track.clone()]));
    let impact_error = impact_bus
        .apply_batch(
            Batch::new(
                "delete populated track",
                vec![Command::DeleteTrack(DeleteTrack { track: track.id() })],
            ),
            user_context(2, permissive_policy(3)).with_confirmation(true),
        )
        .unwrap_err();
    assert_eq!(
        impact_error,
        CommandError::DiffTooLarge {
            actual: 4,
            maximum: 3,
        }
    );
}

#[test]
fn set_clip_timebase_diff_contains_exact_quantization_error() {
    let track = audio_track(2, vec![audio_clip(20, 1, 100)]);
    let mut bus = CommandBus::new(project_with_bpm(vec![track], 1.5));
    let result = bus
        .apply_batch(
            Batch::new(
                "musical timebase",
                vec![Command::SetClipTimebase(SetClipTimebase {
                    clip: clip_id(20),
                    timebase: TimeBase::Musical,
                })],
            ),
            user_context(1, permissive_policy(16)),
        )
        .unwrap();
    let ApplyBatchResult::Committed(result) = result else {
        panic!("expected commit");
    };
    let change = &result.structured_diff().changes()[0];

    assert_eq!(change.quantize_error_samples, Some(-1));
    let (_, clip) = bus.project().clip(clip_id(20)).unwrap();
    assert_eq!(
        clip.placement
            .resolve_to_sample(bus.project().meta().tempo_map())
            .get()
            + change.quantize_error_samples.unwrap(),
        1
    );
}

#[test]
fn user_and_ai_entries_share_one_chronological_history() {
    let mut bus = CommandBus::new(project(Vec::new()));
    bus.apply_batch(
        Batch::new(
            "user track",
            vec![Command::AddTrack(AddTrack {
                id: track_id(2),
                kind: TrackKind::Audio,
                name: "User".into(),
            })],
        ),
        user_context(100, permissive_policy(16)),
    )
    .unwrap();
    bus.apply_batch(
        Batch::new(
            "ai track",
            vec![Command::AddTrack(AddTrack {
                id: track_id(3),
                kind: TrackKind::Audio,
                name: "AI".into(),
            })],
        ),
        ApplyContext::execute(
            Actor::AI {
                session_id: "session-7".into(),
            },
            Timestamp::new(200),
            permissive_policy(16),
        ),
    )
    .unwrap();

    assert_eq!(bus.history().len(), 2);
    assert_eq!(bus.history()[0].actor(), &Actor::User);
    assert_eq!(
        bus.history()[1].actor(),
        &Actor::AI {
            session_id: "session-7".into()
        }
    );
    assert_eq!(bus.history()[0].timestamp().get(), 100);
    assert_eq!(bus.history()[1].timestamp().get(), 200);
}

#[test]
fn propose_mode_returns_draft_without_mutating_bus() {
    let mut bus = CommandBus::new(project(Vec::new()));
    let before = bus.clone();
    let result = bus
        .apply_batch(
            Batch::new(
                "proposal",
                vec![Command::AddTrack(AddTrack {
                    id: track_id(2),
                    kind: TrackKind::Audio,
                    name: "Draft".into(),
                })],
            ),
            ApplyContext::propose(
                Actor::AI {
                    session_id: "proposal".into(),
                },
                Timestamp::new(5),
                CommandPolicy::for_level(PermissionLevel::ProposeOnly, 16),
            ),
        )
        .unwrap();
    let ApplyBatchResult::Proposed(draft) = result else {
        panic!("expected proposal");
    };

    assert_eq!(draft.base_revision().get(), 0);
    assert_eq!(draft.project().tracks().len(), 1);
    assert_eq!(bus, before);
}

#[test]
fn add_clip_accepts_explicit_v3_3_domains() {
    let track = audio_track(2, Vec::new());
    let mut bus = CommandBus::new(project(vec![track]));
    bus.apply_batch(
        Batch::new(
            "place import",
            vec![Command::AddClip(AddClip {
                track: track_id(2),
                clip: clip_id(20),
                placement: ClipPlacement::Absolute {
                    start: SampleTime::new(321).unwrap(),
                },
                extent: ClipExtent::samples(480).unwrap(),
                content: ClipContent::Audio(
                    AudioClipContent::new(
                        media_id(10),
                        SampleTime::new(12).unwrap(),
                        480,
                        StretchMode::None,
                    )
                    .unwrap(),
                ),
            })],
        ),
        user_context(1, permissive_policy(16)),
    )
    .unwrap();

    let (_, clip) = bus.project().clip(clip_id(20)).unwrap();
    assert_eq!(
        clip.placement,
        ClipPlacement::Absolute {
            start: SampleTime::new(321).unwrap()
        }
    );
}

#[test]
fn available_clip_and_track_commands_apply_end_to_end() {
    let first = audio_track(2, vec![audio_clip(20, 0, 100)]);
    let second = audio_track(3, Vec::new());
    let mut bus = CommandBus::new(project(vec![first, second]));

    bus.apply_batch(
        Batch::new(
            "track params",
            vec![
                Command::SetTrackParam(SetTrackParam {
                    track: track_id(2),
                    value: TrackParam::Volume(Db::new(-6.0).unwrap()),
                }),
                Command::SetTrackParam(SetTrackParam {
                    track: track_id(2),
                    value: TrackParam::Pan(float_core::Pan::new(0.25).unwrap()),
                }),
                Command::SetTrackParam(SetTrackParam {
                    track: track_id(2),
                    value: TrackParam::Mute(true),
                }),
                Command::SetTrackParam(SetTrackParam {
                    track: track_id(2),
                    value: TrackParam::Solo(true),
                }),
            ],
        ),
        user_context(1, permissive_policy(16)),
    )
    .unwrap();
    bus.apply_batch(
        Batch::new(
            "split",
            vec![Command::SplitClip(SplitClip {
                clip: clip_id(20),
                right_clip: clip_id(21),
                at: DurationValue::Samples(40),
            })],
        ),
        user_context(2, permissive_policy(16)),
    )
    .unwrap();
    bus.apply_batch(
        Batch::new(
            "trim and style",
            vec![
                Command::TrimClip(TrimClip {
                    clip: clip_id(21),
                    edge: Edge::Start,
                    new_length: DurationValue::Samples(30),
                }),
                Command::SetFade(SetFade {
                    clip: clip_id(20),
                    edge: Edge::Start,
                    fade: Some(Fade::new(DurationValue::Samples(10), FadeCurve::Linear).unwrap()),
                }),
                Command::SetClipGain(SetClipGain {
                    clip: clip_id(21),
                    gain: Db::new(-3.0).unwrap(),
                }),
            ],
        ),
        user_context(3, permissive_policy(16)),
    )
    .unwrap();
    bus.apply_batch(
        Batch::new(
            "move",
            vec![Command::MoveClip(MoveClip {
                clip: clip_id(21),
                to: ClipPlacement::Absolute {
                    start: SampleTime::new(1_000).unwrap(),
                },
                track: Some(track_id(3)),
            })],
        ),
        user_context(4, permissive_policy(16)),
    )
    .unwrap();

    let track = bus.project().track(track_id(2)).unwrap();
    assert_eq!(track.volume().get(), -6.0);
    assert_eq!(track.pan().get(), 0.25);
    assert!(track.mute());
    assert!(track.solo());
    let (_, left) = bus.project().clip(clip_id(20)).unwrap();
    assert_eq!(left.extent, ClipExtent::Samples { len: 40 });
    assert_eq!(left.fades.fade_in.unwrap().len, DurationValue::Samples(10));
    let (right_track, right) = bus.project().clip(clip_id(21)).unwrap();
    assert_eq!(right_track, track_id(3));
    assert_eq!(right.extent, ClipExtent::Samples { len: 30 });
    assert_eq!(
        right.placement,
        ClipPlacement::Absolute {
            start: SampleTime::new(1_000).unwrap()
        }
    );
    assert_eq!(right.gain.get(), -3.0);
    let ClipContent::Audio(right_audio) = &right.content else {
        panic!("expected audio content");
    };
    assert_eq!(right_audio.source_start.get(), 70);
    assert_eq!(right_audio.source_len, 30);

    bus.apply_batch(
        Batch::new(
            "delete left",
            vec![Command::DeleteClip(DeleteClip { clip: clip_id(20) })],
        ),
        user_context(5, permissive_policy(16)).with_confirmation(true),
    )
    .unwrap();
    assert!(bus.project().clip(clip_id(20)).is_none());
}
