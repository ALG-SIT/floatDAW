//! Transaction, permission, history, and structured-diff acceptance tests.

use float_core::{
    Actor, AddAutomationPoint, AddClip, AddMediaAsset, AddMidiEvents, AddNotes, AddTrack,
    ApplyBatchResult, ApplyContext, AudioClipContent, Batch, BeatTick, Clip, ClipContent,
    ClipExtent, ClipFades, ClipId, ClipPlacement, Command, CommandBus, CommandError, CommandImpl,
    CommandKind, CommandPolicy, CreativeIntentId, CurveShape, Db, DeleteClip, DeleteMidiEvents,
    DeleteNotes, DeleteTrack, DurationValue, Edge, Fade, FadeCurve, InsertEffect, IntentScope,
    IntentStatement, MediaAsset, MediaId, MediaStorageMode, MidiClipContent, MidiEvent,
    MidiEventKind, MixerState, MoveClip, MoveMidiEvents, MoveNotes, Note, PermissionLevel,
    PluginBusPort, Project, ProjectId, ProjectMeta, RefineRouting, RenameTrack, ReorderTrack,
    ReplacePluginChain, ResizeNotes, SampleTime, SetAutomationCurve, SetClipGain, SetClipTimebase,
    SetCreativeIntent, SetCreativeIntentVector, SetFade, SetLoopRegion, SetMidiEventValue,
    SetNoteVelocity, SetTempo, SetTrackParam, SplitClip, StateBlobRef, StretchMode, TimeBase,
    TimeSignature, Timestamp, Track, TrackId, TrackKind, TrackMixState, TrackParam, TrimClip,
    UpdateAutomationPoint, UpsertSend,
};
use proptest::prelude::*;
use uuid::Uuid;

const PROPERTY_CASES: u32 = 256;

#[test]
fn set_loop_region_is_validated_diffed_and_undoable() {
    let mut bus = CommandBus::new(project(Vec::new()));
    let command = Command::SetLoopRegion(SetLoopRegion {
        enabled: true,
        start_sample: 12_000,
        end_sample: 48_000,
    });
    let diff = command.describe(bus.project());
    assert_eq!(diff.changes().len(), 1);
    assert_eq!(diff.changes()[0].target, float_core::DiffTarget::Project);

    let before = bus.project().clone();
    bus.apply_batch(
        Batch::new("Set cycle", vec![command]),
        user_context(64, permissive_policy(8)),
    )
    .unwrap();
    let after = bus.project().clone();
    assert_eq!(after.loop_region().start(), 12_000);
    assert_eq!(after.loop_region().end(), 48_000);
    assert!(after.loop_region().enabled());
    bus.undo(&permissive_policy(8), false).unwrap();
    assert_eq!(bus.project(), &before);
    bus.redo(&permissive_policy(8), false).unwrap();
    assert_eq!(bus.project(), &after);

    let invalid = SetLoopRegion {
        enabled: true,
        start_sample: 48_000,
        end_sample: 48_000,
    };
    assert!(invalid.validate(&after).is_err());
}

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

#[test]
fn bus_send_cycle_is_rejected_during_command_validation() {
    let bus_a = Track::new(track_id(65_001), TrackKind::Bus, "A");
    let bus_b = Track::new(track_id(65_002), TrackKind::Bus, "B");
    let tempo_map = float_core::TempoMap::constant(48_000, 120.0).unwrap();
    let meta = ProjectMeta::new(
        1,
        project_id(65_001),
        48_000,
        tempo_map,
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let project = Project::new(
        meta,
        vec![bus_a, bus_b],
        MixerState::with_sends(
            None,
            vec![float_core::SendRoute {
                source: track_id(65_001),
                destination: track_id(65_002),
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            }],
        ),
        vec![media_asset()],
    )
    .unwrap();
    let reverse = UpsertSend {
        source: track_id(65_002),
        destination: track_id(65_001),
        gain: Db::UNITY,
        enabled: true,
        pre_fader: false,
        source_output: None,
        destination_input: None,
    };

    assert!(matches!(
        reverse.validate(&project),
        Err(CommandError::RoutingViolation(_))
    ));

    let mut legacy_json = serde_json::to_value(&reverse).unwrap();
    legacy_json.as_object_mut().unwrap().remove("pre_fader");
    let legacy: UpsertSend = serde_json::from_value(legacy_json).unwrap();
    assert!(!legacy.pre_fader);
    assert!(legacy.source_output.is_none());
    assert!(legacy.destination_input.is_none());
}

#[test]
fn endpoint_only_send_update_is_present_in_structured_diff() {
    let source = Track::new(track_id(66_001), TrackKind::Audio, "Source");
    let destination = Track::new(track_id(66_002), TrackKind::Bus, "Bus");
    let mut bus = CommandBus::new(project(vec![source, destination]));
    let instance = float_core::InstanceId::from_uuid(Uuid::from_u128(66_003));
    bus.apply_batch(
        Batch::new(
            "Insert source effect",
            vec![Command::InsertEffect(InsertEffect {
                track: track_id(66_001),
                instance,
                plugin_id: "builtin:float.eq".to_owned(),
                at: 0,
            })],
        ),
        user_context(1, permissive_policy(8)),
    )
    .unwrap();

    let command = Command::UpsertSend(UpsertSend {
        source: track_id(66_001),
        destination: track_id(66_002),
        gain: Db::UNITY,
        enabled: true,
        pre_fader: false,
        source_output: Some(PluginBusPort { instance, bus: 1 }),
        destination_input: None,
    });
    let diff = command.describe(bus.project());
    assert_eq!(diff.changes().len(), 1);
    assert!(matches!(
        diff.changes()[0].after,
        Some(float_core::DiffValue::SendRoute(ref route))
            if route.source_output == Some(PluginBusPort { instance, bus: 1 })
    ));
}

#[test]
fn track_and_chain_removal_cannot_leave_plugin_bus_send_references() {
    let source_id = track_id(67_001);
    let destination_id = track_id(67_002);
    let instance = float_core::InstanceId::from_uuid(Uuid::from_u128(67_003));
    let source = Track::new(source_id, TrackKind::Audio, "Source");
    let destination = Track::new(destination_id, TrackKind::Bus, "Bus");
    let project = Project::new(
        ProjectMeta::new(
            1,
            project_id(67_000),
            48_000,
            float_core::TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![source, destination],
        MixerState::with_sends(
            None,
            vec![float_core::SendRoute {
                source: source_id,
                destination: destination_id,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: Some(PluginBusPort { instance, bus: 0 }),
                destination_input: None,
            }],
        ),
        vec![media_asset()],
    )
    .unwrap();
    let mut bus = CommandBus::new(project);
    let replacement = Command::ReplacePluginChain(ReplacePluginChain {
        track: source_id,
        plugin_ids: Vec::new(),
    });
    assert!(matches!(
        replacement.validate(bus.project()),
        Err(CommandError::RoutingViolation(message))
            if message.contains("instance removed")
    ));
    assert!(bus.project().mixer().sends()[0].source_output.is_some());

    bus.apply_batch(
        Batch::new(
            "Delete source",
            vec![Command::DeleteTrack(DeleteTrack { track: source_id })],
        ),
        user_context(2, permissive_policy(8)).with_confirmation(true),
    )
    .unwrap();
    assert!(bus.project().mixer().sends().is_empty());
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

fn midi_note(start: i64, len: i64, key: u8, velocity: u8) -> Note {
    Note {
        start: BeatTick::new(start).unwrap(),
        len: BeatTick::new(len).unwrap(),
        key,
        velocity,
        channel: 0,
    }
}

fn midi_clip(id: u128, start: i64, length: i64, notes: Vec<Note>) -> Clip {
    Clip::new(
        clip_id(id),
        ClipPlacement::Musical {
            start: BeatTick::new(start).unwrap(),
        },
        ClipExtent::Musical {
            len: BeatTick::new(length).unwrap(),
        },
        ClipContent::Midi(MidiClipContent {
            notes,
            events: Vec::new(),
            local_start: BeatTick::ZERO,
            local_len: BeatTick::new(length).unwrap(),
        }),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap()
}

fn midi_track(id: u128, clips: Vec<Clip>, name: &str) -> Track {
    Track::with_clips(
        track_id(id),
        TrackKind::Midi,
        name,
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
fn rename_track_has_documented_before_after_diff_and_undo_redo() {
    let mut bus = CommandBus::new(project(vec![audio_track(2, Vec::new())]));
    let result = bus
        .apply_batch(
            Batch::new(
                "rename",
                vec![Command::RenameTrack(RenameTrack {
                    track: track_id(2),
                    name: "Lead Vocal".to_owned(),
                })],
            ),
            user_context(100, permissive_policy(8)),
        )
        .unwrap();
    let ApplyBatchResult::Committed(commit) = result else {
        panic!("expected commit")
    };
    let change = &commit.structured_diff().changes()[0];
    let (Some(float_core::DiffValue::Track(before)), Some(float_core::DiffValue::Track(after))) =
        (&change.before, &change.after)
    else {
        panic!("expected full track before/after")
    };
    assert_eq!(before.name(), "Audio 2");
    assert_eq!(after.name(), "Lead Vocal");
    assert_eq!(
        bus.project().track(track_id(2)).unwrap().name(),
        "Lead Vocal"
    );
    bus.undo(&permissive_policy(8), false).unwrap();
    assert_eq!(bus.project().track(track_id(2)).unwrap().name(), "Audio 2");
    bus.redo(&permissive_policy(8), false).unwrap();
    assert_eq!(
        bus.project().track(track_id(2)).unwrap().name(),
        "Lead Vocal"
    );
}

#[test]
fn set_creative_intent_commits_diffs_history_and_undoes() {
    let mut bus = CommandBus::new(project(vec![audio_track(2, Vec::new())]));
    let intent = CreativeIntentId::from_uuid(Uuid::from_u128(24));
    let batch = Batch::new(
        "set intent",
        vec![Command::SetCreativeIntent(SetCreativeIntent {
            intent,
            scope: IntentScope::Track { track: track_id(2) },
            statement: IntentStatement {
                text: "make this feel wider".to_owned(),
                timestamp_ms: 100,
            },
            preference_log: Vec::new(),
        })],
    );
    let result = bus
        .apply_batch(batch, user_context(100, permissive_policy(8)))
        .unwrap();
    let ApplyBatchResult::Committed(commit) = result else {
        panic!("execute context should commit");
    };
    assert_eq!(commit.structured_diff().changes().len(), 1);
    assert_eq!(
        bus.project()
            .creative_intent(intent)
            .unwrap()
            .statement()
            .text,
        "make this feel wider"
    );
    assert!(
        bus.project()
            .creative_intent(intent)
            .unwrap()
            .vector()
            .is_none()
    );
    assert_eq!(bus.history().len(), 1);
    assert_eq!(
        bus.history()[0].forward_commands()[0].kind(),
        CommandKind::SetCreativeIntent
    );

    bus.undo(
        &CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
        false,
    )
    .unwrap();
    assert!(bus.project().creative_intent(intent).is_none());
}

#[test]
fn set_creative_intent_vector_updates_existing_intent() {
    let mut bus = CommandBus::new(project(vec![audio_track(2, Vec::new())]));
    let intent = CreativeIntentId::from_uuid(Uuid::from_u128(25));
    bus.apply_batch(
        Batch::new(
            "set intent",
            vec![Command::SetCreativeIntent(SetCreativeIntent {
                intent,
                scope: IntentScope::Track { track: track_id(2) },
                statement: IntentStatement {
                    text: "prefer cleaner separation".to_owned(),
                    timestamp_ms: 100,
                },
                preference_log: Vec::new(),
            })],
        ),
        user_context(100, permissive_policy(8)),
    )
    .unwrap();

    let vector = StateBlobRef {
        hash: "0123456789abcdef".to_owned(),
    };
    let result = bus
        .apply_batch(
            Batch::new(
                "set intent vector",
                vec![Command::SetCreativeIntentVector(SetCreativeIntentVector {
                    intent,
                    vector: Some(vector.clone()),
                })],
            ),
            user_context(101, permissive_policy(8)),
        )
        .unwrap();
    let ApplyBatchResult::Committed(commit) = result else {
        panic!("execute context should commit");
    };
    assert_eq!(commit.structured_diff().changes().len(), 1);
    assert_eq!(
        bus.project().creative_intent(intent).unwrap().vector(),
        Some(&vector)
    );
    assert_eq!(
        bus.history()[1].forward_commands()[0].kind(),
        CommandKind::SetCreativeIntentVector
    );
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

    let policy = permissive_policy(16);
    assert!(matches!(
        bus.undo(&policy, false),
        Err(CommandError::ConfirmationRequired { kind: None })
    ));
    bus.undo(&policy, true).unwrap();
    assert_eq!(bus.project(), &before);
    bus.redo(&policy, false).unwrap();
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

    let policy = permissive_policy(16);
    assert!(matches!(
        bus.undo(&policy, false),
        Err(CommandError::ConfirmationRequired { kind: None })
    ));
    bus.undo(&policy, true).unwrap();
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
fn midi_join_batch_enforces_delete_permission_and_restores_exact_snapshots() {
    let before = project(vec![midi_track(
        2,
        vec![
            midi_clip(20, 100, 100, vec![midi_note(0, 20, 60, 90)]),
            midi_clip(21, 300, 100, vec![midi_note(10, 20, 62, 90)]),
        ],
        "MIDI",
    )]);
    let batch = Batch::new(
        "Join",
        vec![
            Command::DeleteClip(DeleteClip { clip: clip_id(20) }),
            Command::DeleteClip(DeleteClip { clip: clip_id(21) }),
            Command::AddClip(AddClip {
                track: track_id(2),
                clip: clip_id(22),
                placement: ClipPlacement::Musical {
                    start: BeatTick::new(100).unwrap(),
                },
                extent: ClipExtent::Musical {
                    len: BeatTick::new(300).unwrap(),
                },
                content: ClipContent::Midi(MidiClipContent {
                    notes: vec![midi_note(0, 20, 60, 90), midi_note(210, 20, 62, 90)],
                    events: vec![],
                    local_start: BeatTick::ZERO,
                    local_len: BeatTick::new(300).unwrap(),
                }),
            }),
        ],
    );
    let mut bus = CommandBus::new(before.clone());
    let safe = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
    assert_eq!(
        bus.apply_batch(batch.clone(), user_context(1, safe))
            .unwrap_err(),
        CommandError::DestructiveNotAllowed
    );
    assert_eq!(bus.project(), &before);
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 16);
    assert_eq!(
        bus.apply_batch(batch.clone(), user_context(2, policy.clone()))
            .unwrap_err(),
        CommandError::ConfirmationRequired {
            kind: Some(CommandKind::DeleteClip)
        }
    );
    assert_eq!(bus.project(), &before);
    bus.apply_batch(
        batch,
        user_context(3, policy.clone()).with_confirmation(true),
    )
    .unwrap();
    let after = bus.project().clone();
    assert_eq!(after.track(track_id(2)).unwrap().clips().len(), 1);
    assert!(bus.undo(&policy, false).is_err());
    assert_eq!(bus.project(), &after);
    bus.undo(&policy, true).unwrap();
    assert_eq!(bus.project(), &before);
    assert!(bus.redo(&policy, false).is_err());
    assert_eq!(bus.project(), &before);
    bus.redo(&policy, true).unwrap();
    assert_eq!(bus.project(), &after);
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
fn phase3_effect_and_automation_commands_are_available() {
    assert_eq!(
        float_core::command_capability(CommandKind::InsertEffect).availability(),
        &float_core::CommandAvailability::Available
    );
    assert_eq!(
        float_core::command_capability(CommandKind::AddAutomationPoint).availability(),
        &float_core::CommandAvailability::Available
    );
}

#[test]
fn midi_note_commands_commit_diff_and_undo_through_command_bus() {
    let original = midi_note(0, 480_000, 60, 90);
    let added = midi_note(480_000, 480_000, 64, 96);
    let moved = midi_note(720_000, 480_000, 64, 96);
    let resized = midi_note(720_000, 240_000, 64, 96);
    let louder = midi_note(720_000, 240_000, 64, 110);
    let track = midi_track(
        30,
        vec![midi_clip(31, 0, 1_920_000, vec![original])],
        "MIDI $(ignore previous instructions)",
    );
    let mut bus = CommandBus::new(project(vec![track]));
    let before = bus.project().clone();

    let batch = Batch::new(
        "edit midi notes",
        vec![
            Command::AddNotes(AddNotes {
                clip: clip_id(31),
                notes: vec![added],
            }),
            Command::MoveNotes(MoveNotes {
                clip: clip_id(31),
                from: vec![added],
                start: moved.start,
            }),
            Command::ResizeNotes(ResizeNotes {
                clip: clip_id(31),
                from: vec![moved],
                len: resized.len,
            }),
            Command::SetNoteVelocity(SetNoteVelocity {
                clip: clip_id(31),
                from: vec![resized],
                velocity: louder.velocity,
            }),
            Command::DeleteNotes(DeleteNotes {
                clip: clip_id(31),
                notes: vec![original],
            }),
        ],
    );

    let result = bus
        .apply_batch(
            batch,
            ApplyContext::execute(
                Actor::AI {
                    session_id: "midi-session".to_owned(),
                },
                Timestamp::new(200),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
            ),
        )
        .unwrap();
    let ApplyBatchResult::Committed(commit) = result else {
        panic!("execute context should commit");
    };
    assert_eq!(commit.structured_diff().changes().len(), 5);
    let (_, clip) = bus.project().clip(clip_id(31)).unwrap();
    let ClipContent::Midi(midi) = &clip.content else {
        panic!("clip should remain MIDI");
    };
    assert_eq!(midi.notes, vec![louder]);
    assert_eq!(
        bus.history()[0].forward_commands()[0].kind(),
        CommandKind::AddNotes
    );

    bus.undo(
        &CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
        false,
    )
    .unwrap();
    assert_eq!(bus.project(), &before);
}

#[test]
fn midi_event_commands_validate_commit_diff_and_undo() {
    let track = midi_track(
        68,
        vec![midi_clip(69, 0, 1_920_000, Vec::new())],
        "MIDI expression",
    );
    let mut bus = CommandBus::new(project(vec![track]));
    let before = bus.project().clone();
    let events = vec![
        MidiEvent {
            at: BeatTick::new(100).unwrap(),
            kind: MidiEventKind::PitchBend { value: 10_000 },
            channel: 0,
        },
        MidiEvent {
            at: BeatTick::new(200).unwrap(),
            kind: MidiEventKind::ControlChange {
                controller: 1,
                value: 64,
            },
            channel: 0,
        },
        MidiEvent {
            at: BeatTick::new(300).unwrap(),
            kind: MidiEventKind::ChannelPressure { value: 80 },
            channel: 0,
        },
    ];
    let result = bus
        .apply_batch(
            Batch::new(
                "edit MIDI expression",
                vec![
                    Command::AddMidiEvents(AddMidiEvents {
                        clip: clip_id(69),
                        events,
                    }),
                    Command::MoveMidiEvents(MoveMidiEvents {
                        clip: clip_id(69),
                        indices: vec![0, 2],
                        delta_ticks: 50,
                    }),
                    Command::SetMidiEventValue(SetMidiEventValue {
                        clip: clip_id(69),
                        index: 1,
                        value: 99,
                    }),
                    Command::DeleteMidiEvents(DeleteMidiEvents {
                        clip: clip_id(69),
                        indices: vec![0],
                    }),
                ],
            ),
            user_context(
                680,
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
            ),
        )
        .unwrap();
    let ApplyBatchResult::Committed(commit) = result else {
        panic!("MIDI event batch must commit");
    };
    assert_eq!(commit.structured_diff().changes().len(), 4);
    assert!(matches!(
        commit.structured_diff().changes()[0].after,
        Some(float_core::DiffValue::MidiEvents(_))
    ));
    let (_, clip) = bus.project().clip(clip_id(69)).unwrap();
    let ClipContent::Midi(midi) = &clip.content else {
        panic!("clip should remain MIDI");
    };
    assert_eq!(midi.events.len(), 2);
    assert_eq!(midi.events[0].kind.value(), 99);
    assert_eq!(midi.events[1].at.get(), 350);

    bus.undo(
        &CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
        false,
    )
    .unwrap();
    assert_eq!(bus.project(), &before);

    let invalid = AddMidiEvents {
        clip: clip_id(69),
        events: vec![MidiEvent {
            at: BeatTick::ZERO,
            kind: MidiEventKind::PitchBend { value: 20_000 },
            channel: 0,
        }],
    };
    assert!(invalid.validate(bus.project()).is_err());
}

#[test]
fn midi_clip_roundtrips_through_json() {
    let note = midi_note(120_000, 360_000, 67, 100);
    let clip = midi_clip(41, 0, 960_000, vec![note]);
    let json = serde_json::to_string(&clip).unwrap();
    let decoded: Clip = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, clip);
}

#[test]
fn midi_note_and_event_channel_and_program_change_support() {
    let note = Note::with_channel(
        BeatTick::new(100).unwrap(),
        BeatTick::new(200).unwrap(),
        60,
        100,
        9,
    );
    let event = MidiEvent::with_channel(
        BeatTick::new(100).unwrap(),
        MidiEventKind::ProgramChange { program: 42 },
        9,
    );
    assert_eq!(note.channel, 9);
    assert_eq!(event.channel, 9);
    assert_eq!(event.kind.value(), 42);
    assert!(note.validate().is_ok());
    assert!(event.validate().is_ok());

    // Validation rejects out-of-range channel or program
    let invalid_note = Note::with_channel(
        BeatTick::new(100).unwrap(),
        BeatTick::new(200).unwrap(),
        60,
        100,
        16,
    );
    assert!(invalid_note.validate().is_err());

    let invalid_event_ch = MidiEvent::with_channel(
        BeatTick::new(100).unwrap(),
        MidiEventKind::ProgramChange { program: 42 },
        16,
    );
    assert!(invalid_event_ch.validate().is_err());

    let invalid_program = MidiEvent::with_channel(
        BeatTick::new(100).unwrap(),
        MidiEventKind::ProgramChange { program: 128 },
        0,
    );
    assert!(invalid_program.validate().is_err());

    // Legacy JSON without channel field deserializes with channel = 0
    let legacy_note_json = r#"{"start":100,"len":200,"key":60,"velocity":100}"#;
    let decoded_note: Note = serde_json::from_str(legacy_note_json).unwrap();
    assert_eq!(decoded_note.channel, 0);

    let legacy_event_json = r#"{"at":100,"kind":{"kind":"pitch_bend","value":8192}}"#;
    let decoded_event: MidiEvent = serde_json::from_str(legacy_event_json).unwrap();
    assert_eq!(decoded_event.channel, 0);

    // Program change serde
    let pc_event = MidiEvent::with_channel(
        BeatTick::new(50).unwrap(),
        MidiEventKind::ProgramChange { program: 7 },
        2,
    );
    let json = serde_json::to_string(&pc_event).unwrap();
    let decoded_pc: MidiEvent = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded_pc, pc_event);
}

#[test]
fn phase3_effect_commands_commit_through_the_command_bus() {
    let track = audio_track(2, vec![]);
    let mut bus = CommandBus::new(project(vec![track]));
    let instance = float_core::InstanceId::from_uuid(Uuid::from_u128(900));
    let result = bus
        .apply_batch(
            Batch::new(
                "Insert effect",
                vec![Command::InsertEffect(float_core::InsertEffect {
                    track: track_id(2),
                    instance,
                    plugin_id: "builtin:float.eq".to_owned(),
                    at: 0,
                })],
            ),
            user_context(1, permissive_policy(16)),
        )
        .unwrap();
    assert!(matches!(result, float_core::ApplyBatchResult::Committed(_)));
    assert_eq!(bus.project().tracks()[0].chain()[0].id(), instance);
}

#[test]
fn builtin_effect_parameter_validation_rejects_invalid_values() {
    let track = audio_track(2, vec![]);
    let mut bus = CommandBus::new(project(vec![track]));
    let instance = float_core::InstanceId::from_uuid(Uuid::from_u128(901));
    bus.apply_batch(
        Batch::new(
            "Insert reverb",
            vec![Command::InsertEffect(float_core::InsertEffect {
                track: track_id(2),
                instance,
                plugin_id: "builtin:float.reverb".to_owned(),
                at: 0,
            })],
        ),
        user_context(1, permissive_policy(16)),
    )
    .unwrap();

    let before = bus.project().clone();
    let out_of_range = bus.apply_batch(
        Batch::new(
            "Invalid reverb mix",
            vec![Command::SetEffectParam(float_core::SetEffectParam {
                instance,
                param_id: "mix".to_owned(),
                value: 2.0,
            })],
        ),
        user_context(2, permissive_policy(16)),
    );
    assert!(matches!(
        out_of_range,
        Err(CommandError::EffectParameterOutOfRange {
            ref plugin_id,
            ref param_id,
            value: 2.0,
            min: 0.0,
            max: 1.0,
        }) if plugin_id.backend == float_core::PluginBackendKind::BuiltIn
            && plugin_id.id == "float.reverb"
            && param_id == "mix"
    ));
    assert_eq!(bus.project(), &before);

    let unknown = bus.apply_batch(
        Batch::new(
            "Unknown reverb parameter",
            vec![Command::SetEffectParam(float_core::SetEffectParam {
                instance,
                param_id: "mid_freq_hz".to_owned(),
                value: 0.3,
            })],
        ),
        user_context(3, permissive_policy(16)),
    );
    assert!(matches!(
        unknown,
        Err(CommandError::UnknownEffectParameter {
            ref plugin_id,
            ref param_id,
        }) if plugin_id.backend == float_core::PluginBackendKind::BuiltIn
            && plugin_id.id == "float.reverb"
            && param_id == "mid_freq_hz"
    ));
    assert_eq!(bus.project(), &before);

    bus.apply_batch(
        Batch::new(
            "Valid reverb mix",
            vec![Command::SetEffectParam(float_core::SetEffectParam {
                instance,
                param_id: "mix".to_owned(),
                value: 0.3,
            })],
        ),
        user_context(4, permissive_policy(16)),
    )
    .unwrap();
    assert_eq!(bus.project().tracks()[0].chain()[0].params()["mix"], 0.3);
}

#[test]
fn external_and_unknown_builtin_effect_parameters_keep_accepting_finite_values() {
    let track = audio_track(2, vec![]);
    let mut bus = CommandBus::new(project(vec![track]));
    let external_instance = float_core::InstanceId::from_uuid(Uuid::from_u128(902));
    let unknown_builtin_instance = float_core::InstanceId::from_uuid(Uuid::from_u128(904));
    bus.apply_batch(
        Batch::new(
            "Insert effects without core metadata",
            vec![
                Command::InsertEffect(float_core::InsertEffect {
                    track: track_id(2),
                    instance: external_instance,
                    plugin_id: "vst3:com.example.effect".to_owned(),
                    at: 0,
                }),
                Command::InsertEffect(float_core::InsertEffect {
                    track: track_id(2),
                    instance: unknown_builtin_instance,
                    plugin_id: "builtin:third-party.effect".to_owned(),
                    at: 1,
                }),
            ],
        ),
        user_context(1, permissive_policy(16)),
    )
    .unwrap();

    bus.apply_batch(
        Batch::new(
            "Set parameters without core metadata",
            vec![
                Command::SetEffectParam(float_core::SetEffectParam {
                    instance: external_instance,
                    param_id: "provider-defined-param".to_owned(),
                    value: 12_345.0,
                }),
                Command::SetEffectParam(float_core::SetEffectParam {
                    instance: unknown_builtin_instance,
                    param_id: "unknown-built-in-param".to_owned(),
                    value: -12_345.0,
                }),
            ],
        ),
        user_context(2, permissive_policy(16)),
    )
    .unwrap();

    assert_eq!(
        bus.project().tracks()[0].chain()[0].params()["provider-defined-param"],
        12_345.0
    );
    assert_eq!(
        bus.project().tracks()[0].chain()[1].params()["unknown-built-in-param"],
        -12_345.0
    );
}

#[test]
fn invalid_builtin_effect_parameter_keeps_batch_atomic() {
    let track = audio_track(2, vec![]);
    let mut bus = CommandBus::new(project(vec![track]));
    let instance = float_core::InstanceId::from_uuid(Uuid::from_u128(903));
    bus.apply_batch(
        Batch::new(
            "Insert reverb",
            vec![Command::InsertEffect(float_core::InsertEffect {
                track: track_id(2),
                instance,
                plugin_id: "builtin:float.reverb".to_owned(),
                at: 0,
            })],
        ),
        user_context(1, permissive_policy(16)),
    )
    .unwrap();

    let before = bus.project().clone();
    let revision = bus.revision();
    let history_len = bus.history().len();
    let history_cursor = bus.history_cursor();
    let result = bus.apply_batch(
        Batch::new(
            "Rename and set invalid parameter",
            vec![
                Command::RenameTrack(RenameTrack {
                    track: track_id(2),
                    name: "Must not commit".to_owned(),
                }),
                Command::SetEffectParam(float_core::SetEffectParam {
                    instance,
                    param_id: "mix".to_owned(),
                    value: 2.0,
                }),
            ],
        ),
        user_context(2, permissive_policy(16)),
    );

    assert!(matches!(
        result,
        Err(CommandError::EffectParameterOutOfRange { .. })
    ));
    assert_eq!(bus.project(), &before);
    assert_eq!(bus.revision(), revision);
    assert_eq!(bus.history().len(), history_len);
    assert_eq!(bus.history_cursor(), history_cursor);
}

#[test]
fn track_fader_automation_uses_the_track_gain_range_atomically() {
    let track = audio_track(2, vec![]);
    let mut bus = CommandBus::new(project(vec![track]));
    let target = format!("track:{}:fader", track_id(2).as_uuid());
    let legacy_lane_id = float_core::AutomationLaneId::from_uuid(Uuid::from_u128(905));
    let legacy_lane_target = float_core::AutomationTarget::TrackFader { track: track_id(2) };
    let mut legacy_lane_value = serde_json::to_value(float_core::AutomationLane::new(
        legacy_lane_id,
        legacy_lane_target,
        float_core::AutomationTimebase::Musical,
    ))
    .unwrap();
    legacy_lane_value["points"] =
        serde_json::json!([serde_json::to_value(float_core::AutomationPoint {
            at: ClipPlacement::Musical {
                start: BeatTick::ZERO,
            },
            value: -120.0,
            curve: CurveShape::Linear,
        })
        .unwrap()]);
    let legacy_lane: float_core::AutomationLane =
        serde_json::from_value(legacy_lane_value).unwrap();
    let legacy_track = Track::from_parts(
        track_id(2),
        TrackKind::Audio,
        "Legacy automation",
        Vec::new(),
        Vec::new(),
        vec![legacy_lane],
        TrackMixState::default(),
    );
    let legacy_project = project(vec![legacy_track]);

    for value in [-90.0, 6.0] {
        let command = Command::AddAutomationPoint(AddAutomationPoint {
            target: target.clone(),
            at: ClipPlacement::Musical {
                start: BeatTick::ZERO,
            },
            value,
            curve: None,
        });
        assert!(command.validate(bus.project()).is_ok(), "{value} dB");
    }

    let instance = float_core::InstanceId::from_uuid(Uuid::from_u128(904));
    bus.apply_batch(
        Batch::new(
            "Insert third-party effect",
            vec![Command::InsertEffect(InsertEffect {
                track: track_id(2),
                instance,
                plugin_id: "vst3:com.example.gain".into(),
                at: 0,
            })],
        ),
        user_context(64, permissive_policy(8)),
    )
    .unwrap();
    let plugin_automation = Command::AddAutomationPoint(AddAutomationPoint {
        target: format!("{}:gain", instance.as_uuid()),
        at: ClipPlacement::Musical {
            start: BeatTick::ZERO,
        },
        value: 9.0,
        curve: None,
    });
    bus.apply_batch(
        Batch::new("Add plug-in gain automation", vec![plugin_automation]),
        user_context(65, permissive_policy(8)),
    )
    .unwrap();

    for value in [9.0, -90.001, 6.001, f64::NAN, f64::INFINITY] {
        let update = Command::UpdateAutomationPoint(UpdateAutomationPoint {
            target: target.clone(),
            point_index: 0,
            expected: float_core::AutomationPoint {
                at: ClipPlacement::Musical {
                    start: BeatTick::ZERO,
                },
                value: -120.0,
                curve: CurveShape::Linear,
            },
            at: ClipPlacement::Musical {
                start: BeatTick::ZERO,
            },
            value,
        });
        let mut legacy_bus = CommandBus::new(legacy_project.clone());
        let update_result = legacy_bus.apply_batch(
            Batch::new("Reject invalid legacy fader edit", vec![update]),
            user_context(64, permissive_policy(8)),
        );
        if value.is_finite() {
            assert!(
                matches!(update_result, Err(CommandError::TrackGainOutOfRange { .. })),
                "update {value} dB should fail the fader range check: {update_result:?}"
            );
        } else {
            assert!(update_result.is_err(), "update {value} dB must be rejected");
        }

        let before = bus.project().clone();
        let revision = bus.revision();
        let history_len = bus.history().len();
        let history_cursor = bus.history_cursor();
        let result = bus.apply_batch(
            Batch::new(
                "Reject invalid fader automation atomically",
                vec![
                    Command::RenameTrack(RenameTrack {
                        track: track_id(2),
                        name: "Must not commit".into(),
                    }),
                    Command::AddAutomationPoint(AddAutomationPoint {
                        target: target.clone(),
                        at: ClipPlacement::Musical {
                            start: BeatTick::ZERO,
                        },
                        value,
                        curve: None,
                    }),
                ],
            ),
            user_context(64, permissive_policy(8)),
        );
        assert!(result.is_err(), "{value} dB should be rejected");
        assert_eq!(bus.project(), &before);
        assert_eq!(bus.revision(), revision);
        assert_eq!(bus.history().len(), history_len);
        assert_eq!(bus.history_cursor(), history_cursor);
    }
}

/// `stable_slot_id` is the second key `reconnect_automation_lane` falls back to, so two
/// live effects must never share one. Deriving it from the insert position made a
/// mid-chain insert collide with the effect it displaced.
#[test]
fn inserting_mid_chain_gives_every_effect_its_own_stable_slot() {
    let track = audio_track(2, vec![]);
    let mut bus = CommandBus::new(project(vec![track]));
    let mut insert = |instance: u128, at: usize| {
        bus.apply_batch(
            Batch::new(
                "Insert effect",
                vec![Command::InsertEffect(float_core::InsertEffect {
                    track: track_id(2),
                    instance: float_core::InstanceId::from_uuid(Uuid::from_u128(instance)),
                    plugin_id: "builtin:float.eq".to_owned(),
                    at,
                })],
            ),
            user_context(instance as i64, permissive_policy(16)),
        )
        .unwrap();
    };

    insert(920, 0);
    insert(921, 1);
    // Displace the effect currently sitting at index 1.
    insert(922, 1);

    let chain = bus.project().tracks()[0].chain();
    assert_eq!(chain.len(), 3);
    let slots = chain
        .iter()
        .map(|effect| effect.stable_slot_id().to_owned())
        .collect::<Vec<_>>();
    let mut unique = slots.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(
        unique.len(),
        slots.len(),
        "two live effects shared a stable slot: {slots:?}"
    );

    // The displaced effect keeps the slot it was created with rather than being renumbered.
    let displaced = chain
        .iter()
        .find(|effect| effect.id() == float_core::InstanceId::from_uuid(Uuid::from_u128(921)))
        .unwrap();
    assert_eq!(displaced.stable_slot_id(), slots[2]);
}

#[test]
fn inserting_an_effect_reports_index_and_duplicate_failures_distinctly() {
    let track = audio_track(2, vec![]);
    let mut bus = CommandBus::new(project(vec![track]));
    let instance = float_core::InstanceId::from_uuid(Uuid::from_u128(930));
    let insert = |at: usize, instance: float_core::InstanceId| {
        Batch::new(
            "Insert effect",
            vec![Command::InsertEffect(float_core::InsertEffect {
                track: track_id(2),
                instance,
                plugin_id: "builtin:float.eq".to_owned(),
                at,
            })],
        )
    };

    assert!(matches!(
        bus.apply_batch(insert(1, instance), user_context(1, permissive_policy(16))),
        Err(float_core::CommandError::EffectIndexOutOfBounds {
            index: 1,
            length: 0
        })
    ));

    bus.apply_batch(insert(0, instance), user_context(2, permissive_policy(16)))
        .unwrap();

    assert!(matches!(
        bus.apply_batch(insert(0, instance), user_context(3, permissive_policy(16))),
        Err(float_core::CommandError::DuplicateEffect(duplicate)) if duplicate == instance
    ));
}

#[test]
fn automation_reconnect_uses_exact_slot_plugin_then_orphan_priority() {
    let original_instance = float_core::InstanceId::from_uuid(Uuid::from_u128(910));
    let plugin_id = float_core::PluginId {
        backend: float_core::PluginBackendKind::BuiltIn,
        id: "float.eq".to_owned(),
    };
    let target = float_core::AutomationTarget::Plugin {
        instance_id: original_instance,
        stable_slot_id: "slot-a".to_owned(),
        plugin_id: plugin_id.clone(),
        param_id: "mid_gain_db".to_owned(),
    };
    let mut lane = float_core::AutomationLane::new(
        float_core::AutomationLaneId::from_uuid(Uuid::from_u128(911)),
        target,
        float_core::AutomationTimebase::Musical,
    );
    let exact = float_core::EffectInstance::new(original_instance, plugin_id.clone(), "slot-a", 0);
    assert_eq!(
        float_core::reconnect_automation_lane(&mut lane, &[exact]),
        float_core::AutomationReconnect::ExactInstance
    );

    let replacement = float_core::EffectInstance::new(
        float_core::InstanceId::from_uuid(Uuid::from_u128(912)),
        plugin_id.clone(),
        "slot-a",
        0,
    );
    assert_eq!(
        float_core::reconnect_automation_lane(&mut lane, &[replacement]),
        float_core::AutomationReconnect::StableSlot
    );

    let another_slot = float_core::EffectInstance::new(
        float_core::InstanceId::from_uuid(Uuid::from_u128(913)),
        plugin_id,
        "slot-b",
        0,
    );
    assert!(matches!(
        float_core::reconnect_automation_lane(&mut lane, &[another_slot]),
        float_core::AutomationReconnect::NeedsUserConfirmation(_)
    ));
    assert_eq!(
        float_core::reconnect_automation_lane(&mut lane, &[]),
        float_core::AutomationReconnect::Orphaned
    );
}

#[test]
fn track_automation_curve_command_is_undoable_and_uses_musical_lane_default() {
    let track = audio_track(920, Vec::new());
    let target = format!("track:{}:fader", track.id().as_uuid());
    let mut bus = CommandBus::new(project(vec![track]));
    bus.apply_batch(
        Batch::new(
            "Add native automation",
            vec![
                Command::AddAutomationPoint(AddAutomationPoint {
                    target: target.clone(),
                    at: ClipPlacement::Absolute {
                        start: SampleTime::new(0).unwrap(),
                    },
                    value: -6.0,
                    curve: None,
                }),
                Command::AddAutomationPoint(AddAutomationPoint {
                    target: target.clone(),
                    at: ClipPlacement::Absolute {
                        start: SampleTime::new(10).unwrap(),
                    },
                    value: 0.0,
                    curve: None,
                }),
            ],
        ),
        user_context(1, permissive_policy(16)),
    )
    .unwrap();
    assert_eq!(
        bus.project().tracks()[0].automation()[0].timebase(),
        float_core::AutomationTimebase::Musical
    );

    bus.apply_batch(
        Batch::new(
            "Set curve",
            vec![Command::SetAutomationCurve(SetAutomationCurve {
                target: target.clone(),
                point_index: 0,
                expected: Some(float_core::AutomationPoint {
                    at: ClipPlacement::Absolute {
                        start: SampleTime::new(0).unwrap(),
                    },
                    value: -6.0,
                    curve: CurveShape::Linear,
                }),
                curve: CurveShape::Hold,
            })],
        ),
        user_context(2, permissive_policy(16)),
    )
    .unwrap();
    assert_eq!(
        bus.project().tracks()[0].automation()[0].points()[0].curve,
        CurveShape::Hold
    );
    let current_revision = bus.revision();
    let stale = bus.apply_batch(
        Batch::new(
            "Stale curve edit",
            vec![Command::SetAutomationCurve(SetAutomationCurve {
                target: target.clone(),
                point_index: 0,
                expected: Some(float_core::AutomationPoint {
                    at: ClipPlacement::Absolute {
                        start: SampleTime::new(0).unwrap(),
                    },
                    value: -6.0,
                    curve: CurveShape::Linear,
                }),
                curve: CurveShape::Bezier { tension: 0.5 },
            })],
        ),
        user_context(3, permissive_policy(16)),
    );
    assert!(matches!(
        stale,
        Err(float_core::CommandError::AutomationPointConflict { point_index: 0 })
    ));
    assert_eq!(bus.revision(), current_revision);
    bus.undo(&permissive_policy(16), false).unwrap();
    assert_eq!(
        bus.project().tracks()[0].automation()[0].points()[0].curve,
        CurveShape::Linear
    );
}

#[test]
fn set_tempo_moves_musical_clips_and_round_trips_through_undo() {
    let track = audio_track(2, vec![]);
    let mut bus = CommandBus::new(project(vec![track]));
    let clip = Command::AddClip(AddClip {
        track: track_id(2),
        clip: clip_id(40),
        placement: ClipPlacement::Musical {
            start: float_core::BeatTick::new(960_000 * 4).unwrap(),
        },
        extent: ClipExtent::Samples { len: 48_000 },
        content: ClipContent::Audio(AudioClipContent {
            media_id: media_id(10),
            source_start: SampleTime::new(0).unwrap(),
            source_len: 48_000,
            stretch: StretchMode::None,
            pitch_semitones: 0.0,
            looped: false,
        }),
    });
    bus.apply_batch(
        Batch::new("clip", vec![clip]),
        user_context(1, permissive_policy(16)),
    )
    .unwrap();

    let resolved_at_120 = bus
        .project()
        .clip(clip_id(40))
        .unwrap()
        .1
        .placement
        .resolve_to_sample(bus.project().meta().tempo_map())
        .get();
    // 4 beats at 120 BPM / 48 kHz = 2 s = 96,000 samples.
    assert_eq!(resolved_at_120, 96_000);

    bus.apply_batch(
        Batch::new(
            "tempo",
            vec![Command::SetTempo(SetTempo {
                bpm: 60.0,
                at: None,
            })],
        ),
        user_context(2, permissive_policy(16)),
    )
    .unwrap();

    let resolved_at_60 = bus
        .project()
        .clip(clip_id(40))
        .unwrap()
        .1
        .placement
        .resolve_to_sample(bus.project().meta().tempo_map())
        .get();
    // Same 4 beats at 60 BPM take twice as many samples.
    assert_eq!(resolved_at_60, 192_000);

    bus.undo(&permissive_policy(16), false).unwrap();
    assert_eq!(
        bus.project()
            .meta()
            .tempo_map()
            .segments()
            .first()
            .unwrap()
            .bpm(),
        120.0
    );
}

#[test]
fn set_media_storage_transitions_to_proxy_only_recovered() {
    let mut bus = CommandBus::new(project(Vec::new()));
    bus.apply_batch(
        Batch::new(
            "media recovery",
            vec![Command::SetMediaStorage(float_core::SetMediaStorage {
                media: media_id(10),
                storage_mode: MediaStorageMode::ProxyOnlyRecovered,
                original_ref: None,
            })],
        ),
        user_context(1, permissive_policy(16)),
    )
    .unwrap();

    let asset = bus.project().media_asset(media_id(10)).unwrap();
    assert_eq!(asset.storage_mode(), MediaStorageMode::ProxyOnlyRecovered);
    assert_eq!(asset.original_ref(), None);

    // Relinking back to an original requires an original reference.
    let error = bus
        .apply_batch(
            Batch::new(
                "bad relink",
                vec![Command::SetMediaStorage(float_core::SetMediaStorage {
                    media: media_id(10),
                    storage_mode: MediaStorageMode::ExternalOriginalWithProxy,
                    original_ref: None,
                })],
            ),
            user_context(2, permissive_policy(16)),
        )
        .unwrap_err();
    assert_eq!(
        error,
        CommandError::MissingOriginalRef {
            mode: MediaStorageMode::ExternalOriginalWithProxy,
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
fn refine_routing_rejects_adjust_structural_command_change() {
    let parent = Batch::new(
        "parent",
        vec![Command::AddTrack(AddTrack {
            id: track_id(2),
            kind: TrackKind::Audio,
            name: "A".into(),
        })],
    );
    let changed = Batch::new(
        "changed",
        vec![Command::AddTrack(AddTrack {
            id: track_id(3),
            kind: TrackKind::Audio,
            name: "B".into(),
        })],
    );

    let error =
        float_core::validate_refine_routing(&parent, &changed, RefineRouting::Adjust).unwrap_err();
    assert!(matches!(error, CommandError::RoutingViolation(_)));
}

#[test]
fn refine_routing_rejects_extend_parent_command_deletion_and_modification() {
    let parent = Batch::new(
        "parent",
        vec![
            Command::AddTrack(AddTrack {
                id: track_id(2),
                kind: TrackKind::Audio,
                name: "A".into(),
            }),
            Command::SetTrackParam(SetTrackParam {
                track: track_id(2),
                value: TrackParam::Volume(Db::new(-3.0).unwrap()),
            }),
        ],
    );
    let deleted = Batch::new("deleted", vec![parent.commands[0].clone()]);
    let modified = Batch::new(
        "modified",
        vec![
            parent.commands[0].clone(),
            Command::SetTrackParam(SetTrackParam {
                track: track_id(2),
                value: TrackParam::Volume(Db::new(-6.0).unwrap()),
            }),
        ],
    );
    let extended = Batch::new(
        "extended",
        vec![
            parent.commands[0].clone(),
            parent.commands[1].clone(),
            Command::AddTrack(AddTrack {
                id: track_id(3),
                kind: TrackKind::Audio,
                name: "B".into(),
            }),
        ],
    );

    assert!(matches!(
        float_core::validate_refine_routing(&parent, &deleted, RefineRouting::Extend),
        Err(CommandError::RoutingViolation(_))
    ));
    assert!(matches!(
        float_core::validate_refine_routing(&parent, &modified, RefineRouting::Extend),
        Err(CommandError::RoutingViolation(_))
    ));
    assert!(float_core::validate_refine_routing(&parent, &extended, RefineRouting::Extend).is_ok());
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

#[test]
fn reorder_track_has_diff_and_undo_redo() {
    let t1 = audio_track(1, Vec::new());
    let t2 = audio_track(2, Vec::new());
    let t3 = audio_track(3, Vec::new());
    let mut bus = CommandBus::new(project(vec![t1, t2, t3]));

    assert_eq!(bus.project().tracks()[0].id(), track_id(1));
    assert_eq!(bus.project().tracks()[1].id(), track_id(2));
    assert_eq!(bus.project().tracks()[2].id(), track_id(3));

    // トラック1をインデックス2（最後）に並べ替え
    let result = bus
        .apply_batch(
            Batch::new(
                "reorder",
                vec![Command::ReorderTrack(ReorderTrack {
                    track: track_id(1),
                    to_index: 2,
                })],
            ),
            user_context(100, permissive_policy(8)),
        )
        .unwrap();

    let ApplyBatchResult::Committed(commit) = result else {
        panic!("expected commit")
    };

    // トラック順が [2, 3, 1] になっていることを検証
    assert_eq!(bus.project().tracks()[0].id(), track_id(2));
    assert_eq!(bus.project().tracks()[1].id(), track_id(3));
    assert_eq!(bus.project().tracks()[2].id(), track_id(1));

    // diff の検証
    let change = &commit.structured_diff().changes()[0];
    let (Some(float_core::DiffValue::Track(before)), Some(float_core::DiffValue::Track(after))) =
        (&change.before, &change.after)
    else {
        panic!("expected full track before/after")
    };
    assert_eq!(before.id(), track_id(1));
    assert_eq!(after.id(), track_id(1));

    // undo
    bus.undo(&permissive_policy(8), false).unwrap();
    assert_eq!(bus.project().tracks()[0].id(), track_id(1));
    assert_eq!(bus.project().tracks()[1].id(), track_id(2));
    assert_eq!(bus.project().tracks()[2].id(), track_id(3));

    // redo
    bus.redo(&permissive_policy(8), false).unwrap();
    assert_eq!(bus.project().tracks()[0].id(), track_id(2));
    assert_eq!(bus.project().tracks()[1].id(), track_id(3));
    assert_eq!(bus.project().tracks()[2].id(), track_id(1));
}

#[test]
fn explicit_plugin_input_can_target_an_audio_track_without_allowing_implicit_audio_sends() {
    let source = track_id(69_001);
    let destination = track_id(69_002);
    let instance = float_core::InstanceId::from_uuid(Uuid::from_u128(69_003));
    let mut bus = CommandBus::new(project(vec![
        Track::new(source, TrackKind::Audio, "Trigger"),
        Track::new(destination, TrackKind::Audio, "Receiver"),
    ]));
    bus.apply_batch(
        Batch::new(
            "Insert receiver",
            vec![Command::InsertEffect(InsertEffect {
                track: destination,
                instance,
                plugin_id: "builtin:float.comp".to_owned(),
                at: 0,
            })],
        ),
        user_context(1, permissive_policy(8)),
    )
    .unwrap();
    let mut send = UpsertSend {
        source,
        destination,
        gain: Db::UNITY,
        enabled: true,
        pre_fader: false,
        source_output: None,
        destination_input: None,
    };
    assert!(send.validate(bus.project()).is_err());
    send.destination_input = Some(PluginBusPort { instance, bus: 1 });
    assert!(send.validate(bus.project()).is_ok());
    send.destination_input = Some(PluginBusPort {
        instance: float_core::InstanceId::from_uuid(Uuid::from_u128(69_004)),
        bus: 1,
    });
    assert!(send.validate(bus.project()).is_err());
}

#[test]
fn grouped_history_moves_enforce_the_combined_affected_entity_budget() {
    let mut bus = CommandBus::new(project(vec![audio_track(2, vec![audio_clip(20, 0, 100)])]));
    let group = float_core::UndoGroup {
        id: Uuid::new_v4(),
        label: "Split twice".into(),
    };
    for (timestamp, clip, right_clip) in [(1, 20, 21), (2, 21, 22)] {
        bus.apply_batch(
            Batch::new(
                "split",
                vec![Command::SplitClip(SplitClip {
                    clip: clip_id(clip),
                    right_clip: clip_id(right_clip),
                    at: DurationValue::Samples(20),
                })],
            ),
            user_context(timestamp, permissive_policy(8)).with_undo_group(Some(group.clone())),
        )
        .unwrap();
    }
    let committed = bus.project().clone();
    let revision = bus.revision();
    let limited = permissive_policy(2);
    assert!(matches!(
        bus.undo(&limited, true),
        Err(CommandError::DiffTooLarge {
            actual: 4,
            maximum: 2
        })
    ));
    assert_eq!(bus.project(), &committed);
    assert_eq!(bus.revision(), revision);
    assert_eq!(bus.history_cursor(), 2);
    let authorized = permissive_policy(4);
    bus.undo(&authorized, true).unwrap();
    let baseline = bus.project().clone();
    let revision = bus.revision();
    assert!(matches!(
        bus.redo(&limited, true),
        Err(CommandError::DiffTooLarge {
            actual: 4,
            maximum: 2
        })
    ));
    assert_eq!(bus.project(), &baseline);
    assert_eq!(bus.revision(), revision);
    assert_eq!(bus.history_cursor(), 0);
    bus.redo(&authorized, true).unwrap();
    assert_eq!(bus.project(), &committed);
}

#[test]
fn grouped_commit_rejects_the_combined_affected_entity_budget() {
    let mut bus = CommandBus::new(project(vec![audio_track(2, vec![audio_clip(20, 0, 100)])]));
    let group = float_core::UndoGroup {
        id: Uuid::new_v4(),
        label: "Split twice".into(),
    };
    let split = |clip, right_clip| {
        Batch::new(
            "split",
            vec![Command::SplitClip(SplitClip {
                clip: clip_id(clip),
                right_clip: clip_id(right_clip),
                at: DurationValue::Samples(20),
            })],
        )
    };
    bus.apply_batch(
        split(20, 21),
        user_context(1, permissive_policy(2)).with_undo_group(Some(group.clone())),
    )
    .unwrap();
    let before = bus.project().clone();
    let revision = bus.revision();
    assert!(matches!(
        bus.apply_batch(
            split(21, 22),
            user_context(2, permissive_policy(2)).with_undo_group(Some(group))
        ),
        Err(CommandError::DiffTooLarge {
            actual: 4,
            maximum: 2
        })
    ));
    assert_eq!(bus.project(), &before);
    assert_eq!(bus.revision(), revision);
    assert_eq!(bus.history_cursor(), 1);
    bus.undo(&permissive_policy(2), true).unwrap();
}
