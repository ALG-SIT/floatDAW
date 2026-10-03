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

#[test]
fn host_resolved_roles_cover_native_backends_proposals_and_history() {
    for backend in ["vst3", "au", "clap"] {
        let track = track_id(50);
        let mut bus = CommandBus::new(project(Vec::new()));
        let native = format!("{backend}:external-synth");
        let role = float_core::PluginId {
            backend: match backend {
                "vst3" => float_core::PluginBackendKind::Vst3,
                "au" => float_core::PluginBackendKind::Au,
                _ => float_core::PluginBackendKind::Clap,
            },
            id: "external-synth".into(),
        };
        bus.register_instruments([role]);
        let setup = Batch::new(
            "Native instrument",
            vec![
                Command::AddTrack(AddTrack {
                    id: track,
                    kind: TrackKind::Midi,
                    name: "Native".into(),
                }),
                Command::InsertEffect(InsertEffect {
                    track,
                    instance: instance_id(501),
                    plugin_id: native.clone(),
                    at: 0,
                }),
            ],
        );
        bus.apply_batch(setup, permissive_context()).unwrap();
        let before = bus.project().clone();
        let revision = bus.revision();
        let bad = Batch::new(
            "Atomic rejection",
            vec![
                Command::AddTrack(AddTrack {
                    id: track_id(51),
                    kind: TrackKind::Audio,
                    name: "Must roll back".into(),
                }),
                Command::InsertEffect(InsertEffect {
                    track,
                    instance: instance_id(502),
                    plugin_id: "builtin:float.synth".into(),
                    at: 1,
                }),
            ],
        );
        for context in [
            permissive_context(),
            ApplyContext::propose(
                Actor::AI {
                    session_id: "test".into(),
                },
                Timestamp::new(2),
                CommandPolicy::for_level(PermissionLevel::ProposeOnly, 64),
            ),
        ] {
            assert!(
                matches!(bus.apply_batch(bad.clone(), context), Err(CommandError::MultipleInstruments(t)) if t == track)
            );
            assert_eq!(bus.project(), &before);
            assert_eq!(bus.revision(), revision);
        }
        let policy = permissive_context().policy().clone();
        bus.undo(&policy, true).unwrap();
        bus.redo(&policy, true).unwrap();
        assert_eq!(bus.project(), &before);
        assert!(matches!(
            bus.apply_batch(
                Batch::new(
                    "Replace invalid",
                    vec![Command::ReplacePluginChain(ReplacePluginChain {
                        track,
                        plugin_ids: vec![native, "builtin:float.synth".into()],
                    })]
                ),
                permissive_context()
            ),
            Err(CommandError::MultipleInstruments(_))
        ));
        bus.register_effects([float_core::PluginId {
            backend: match backend {
                "vst3" => float_core::PluginBackendKind::Vst3,
                "au" => float_core::PluginBackendKind::Au,
                _ => float_core::PluginBackendKind::Clap,
            },
            id: "external-effect".into(),
        }]);
        bus.apply_batch(
            Batch::new(
                "Native effect remains allowed",
                vec![Command::InsertEffect(InsertEffect {
                    track,
                    instance: instance_id(503),
                    plugin_id: format!("{backend}:external-effect"),
                    at: 1,
                })],
            ),
            permissive_context(),
        )
        .unwrap();
    }
}

#[test]
fn late_resolution_rejects_drafts_and_legacy_invalid_projects_remain_repairable() {
    let track = track_id(60);
    let mut bus = CommandBus::new(project(Vec::new()));
    let setup = Batch::new(
        "Legacy unresolved chain",
        vec![
            Command::AddTrack(AddTrack {
                id: track,
                kind: TrackKind::Midi,
                name: "Legacy".into(),
            }),
            Command::ReplacePluginChain(ReplacePluginChain {
                track,
                plugin_ids: vec!["builtin:float.synth".into(), "vst3:legacy".into()],
            }),
        ],
    );
    let context = ApplyContext::propose(
        Actor::User,
        Timestamp::new(1),
        permissive_context().policy().clone(),
    )
    .with_confirmation(true);
    let float_core::ApplyBatchResult::Proposed(draft) =
        bus.apply_batch(setup.clone(), context).unwrap()
    else {
        panic!()
    };
    let role = float_core::PluginId {
        backend: float_core::PluginBackendKind::Vst3,
        id: "legacy".into(),
    };
    bus.register_instruments([role.clone()]);
    assert!(matches!(
        bus.validate_draft_instruments(&draft),
        Err(CommandError::MultipleInstruments(_))
    ));
    assert!(matches!(
        bus.commit_draft(draft, permissive_context()),
        Err(CommandError::MultipleInstruments(_))
    ));
    // Existing manifests are not subjected to new-command insertion validation.
    let mut legacy = CommandBus::new(project(Vec::new()));
    // Older hosts treated unknown native IDs as effects.
    legacy.register_effects([role.clone()]);
    legacy.apply_batch(setup, permissive_context()).unwrap();
    let restored = legacy.project().clone();
    let mut loaded = CommandBus::new(restored);
    loaded.register_instruments([role]);
    loaded
        .apply_batch(
            Batch::new(
                "Repair",
                vec![Command::ReplacePluginChain(ReplacePluginChain {
                    track,
                    plugin_ids: vec!["vst3:legacy".into()],
                })],
            ),
            permissive_context(),
        )
        .unwrap();
    assert_eq!(loaded.project().track(track).unwrap().chain().len(), 1);
}

#[test]
fn unresolved_role_cannot_commit_behind_an_instrument_and_confirmed_midi_effect_can() {
    let track = track_id(70);
    let mut bus = CommandBus::new(project(Vec::new()));
    bus.apply_batch(
        Batch::new(
            "Setup",
            vec![
                Command::AddTrack(AddTrack {
                    id: track,
                    kind: TrackKind::Midi,
                    name: "Instrument".into(),
                }),
                Command::InsertEffect(InsertEffect {
                    track,
                    instance: instance_id(701),
                    plugin_id: "builtin:float.synth".into(),
                    at: 0,
                }),
            ],
        ),
        permissive_context(),
    )
    .unwrap();
    let before = bus.project().clone();
    let revision = bus.revision();
    let insert = Batch::new(
        "Unresolved",
        vec![Command::InsertEffect(InsertEffect {
            track,
            instance: instance_id(702),
            plugin_id: "au:unknown-role".into(),
            at: 1,
        })],
    );
    assert!(
        matches!(bus.apply_batch(insert.clone(), permissive_context()), Err(CommandError::PluginRoleUnresolved(t)) if t == track)
    );
    assert_eq!(bus.project(), &before);
    assert_eq!(bus.revision(), revision);
    let float_core::ApplyBatchResult::Proposed(draft) = bus
        .apply_batch(
            insert.clone(),
            ApplyContext::propose(
                Actor::User,
                Timestamp::new(2),
                permissive_context().policy().clone(),
            ),
        )
        .unwrap()
    else {
        panic!()
    };
    assert!(matches!(
        bus.validate_draft_instruments(&draft),
        Err(CommandError::PluginRoleUnresolved(_))
    ));
    assert!(matches!(
        bus.commit_draft(draft, permissive_context()),
        Err(CommandError::PluginRoleUnresolved(_))
    ));
    bus.register_effects([float_core::PluginId {
        backend: float_core::PluginBackendKind::Au,
        id: "unknown-role".into(),
    }]);
    bus.apply_batch(insert, permissive_context()).unwrap();
    assert_eq!(bus.project().track(track).unwrap().chain().len(), 2);
}
