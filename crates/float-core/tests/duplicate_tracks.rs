//! Atomic selection duplication, identity remapping, routing, and history contracts.

use float_core::*;
use uuid::Uuid;

fn id(n: u128) -> TrackId {
    TrackId::from_uuid(Uuid::from_u128(n))
}
fn fixture() -> Project {
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(Uuid::from_u128(100)),
        48000,
        TempoMap::constant(48000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    Project::new(
        meta,
        vec![
            Track::new(id(1), TrackKind::Audio, "A"),
            Track::new(id(2), TrackKind::Bus, "B"),
            Track::new(id(3), TrackKind::Master, "Master"),
        ],
        MixerState::new(Some(id(3))),
        vec![],
    )
    .unwrap()
}
fn command(tracks: &[TrackId]) -> Command {
    serde_json::from_value(serde_json::json!({"kind":"duplicate_tracks","payload":{"tracks":tracks,"seed":Uuid::from_u128(123456)}})).expect("duplicate_tracks must be executable")
}
fn context(level: PermissionLevel) -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(1),
        CommandPolicy::for_level(level, 64),
    )
}
#[test]
fn duplicate_tracks_with_regions_preserves_repeat_source_and_replays_atomically() {
    let mut project = fixture();
    let len = BeatTick::new(960).unwrap();
    let clip = Clip::new(
        ClipId::from_uuid(Uuid::from_u128(40)),
        ClipPlacement::Musical {
            start: BeatTick::ZERO,
        },
        ClipExtent::Musical { len },
        ClipContent::Midi(MidiClipContent {
            notes: vec![Note::new(BeatTick::ZERO, len, 60, 90)],
            events: vec![],
            local_start: BeatTick::ZERO,
            local_len: len,
        }),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let clip_id = clip.id;
    project.tracks_mut()[0] = Track::from_parts(
        id(1),
        TrackKind::Midi,
        "A",
        vec![clip],
        vec![],
        vec![],
        TrackMixState::default(),
    );
    let mut bus = CommandBus::new(project);
    let repeat = serde_json::from_value(serde_json::json!({
        "kind":"trim_clip", "payload":{"clip":clip_id,"edge":"loop_end",
        "new_length":{"type":"musical","value":2100}}
    }))
    .unwrap();
    bus.apply_batch(
        Batch::new("Repeat", vec![repeat]),
        context(PermissionLevel::ExecuteSafe),
    )
    .unwrap();
    let before = bus.project().clone();
    let mut json = serde_json::to_value(command(&[id(1), id(2)])).unwrap();
    assert!(json["payload"].get("include_clips").is_none());
    json["payload"]["include_clips"] = true.into();
    let cmd: Command = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(serde_json::to_value(&cmd).unwrap(), json);
    let batch = Batch::new("Copy with regions", vec![cmd]);
    for denied in [
        context(PermissionLevel::ReadOnly),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(1),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 2),
        ),
    ] {
        assert!(bus.apply_batch(batch.clone(), denied).is_err());
        assert_eq!(bus.project(), &before);
    }
    bus.apply_batch(batch.clone(), context(PermissionLevel::ExecuteSafe))
        .unwrap();
    let after = bus.project().clone();
    let mut expected = before.tracks()[0].clips()[0].clone();
    assert_eq!(expected.region_window().unwrap().period, Some(960));
    assert_eq!(&after.tracks()[0].clips()[0], &expected);
    let copied = &after.tracks()[1].clips()[0];
    assert_ne!(copied.id, expected.id);
    expected.id = copied.id;
    assert_eq!(copied, &expected);
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64);
    bus.undo(&policy, false).unwrap();
    assert_eq!(bus.project(), &before);
    bus.redo(&policy, false).unwrap();
    assert_eq!(bus.project(), &after);
    let mut replay = CommandBus::new(before);
    replay
        .apply_batch(batch, context(PermissionLevel::ExecuteSafe))
        .unwrap();
    assert_eq!(replay.project(), &after);
}

#[test]
fn duplicate_tracks_atomic_history_and_serialization() {
    let before = fixture();
    let mut bus = CommandBus::new(before.clone());
    let cmd = command(&[id(1), id(2)]);
    let roundtrip: Command = serde_json::from_str(&serde_json::to_string(&cmd).unwrap()).unwrap();
    assert_eq!(cmd, roundtrip);
    bus.apply_batch(
        Batch::new("Duplicate selection", vec![cmd]),
        context(PermissionLevel::ExecuteSafe),
    )
    .unwrap();
    assert_eq!(bus.project().tracks().len(), 5);
    assert_eq!(bus.history().len(), 1);
    let after = bus.project().clone();
    assert_ne!(after.tracks()[0].id(), after.tracks()[1].id());
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    bus.undo(&policy, true).unwrap();
    assert_eq!(bus.project(), &before);
    bus.redo(&policy, true).unwrap();
    assert_eq!(bus.project(), &after);
    bus.project().validate().unwrap();
}
#[test]
fn duplicate_tracks_rejects_invalid_duplicate_master_empty_and_permission_atomically() {
    for tracks in [vec![id(1), id(99)], vec![id(1), id(1)], vec![id(3)], vec![]] {
        let before = fixture();
        let mut bus = CommandBus::new(before.clone());
        assert!(
            bus.apply_batch(
                Batch::new(
                    "Invalid",
                    vec![
                        Command::RenameTrack(RenameTrack {
                            track: id(1),
                            name: "No".into()
                        }),
                        command(&tracks)
                    ]
                ),
                context(PermissionLevel::ExecuteSafe)
            )
            .is_err()
        );
        assert_eq!(bus.project(), &before);
        assert!(bus.history().is_empty());
    }
    let before = fixture();
    let mut bus = CommandBus::new(before.clone());
    assert!(
        bus.apply_batch(
            Batch::new("Denied", vec![command(&[id(1)])]),
            context(PermissionLevel::ReadOnly)
        )
        .is_err()
    );
    assert_eq!(bus.project(), &before);
}

#[test]
fn track_volume_command_uses_the_mixer_fader_range_atomically() {
    assert!(Db::new(f64::NAN).is_err());
    assert!(Db::new(f64::INFINITY).is_err());
    let before = fixture();
    let mut bus = CommandBus::new(before.clone());
    for value in [-90.0, 6.0] {
        bus.apply_batch(
            Batch::new(
                "Boundary gain",
                vec![Command::SetTrackParam(SetTrackParam {
                    track: id(1),
                    value: TrackParam::Volume(Db::new(value).unwrap()),
                })],
            ),
            context(PermissionLevel::ExecuteSafe),
        )
        .unwrap();
    }
    let before_rejected = bus.project().clone();
    for value in [-90.001, 6.001, f64::NAN, f64::INFINITY] {
        if !value.is_finite() {
            continue;
        }
        let command = Db::new(value).unwrap();
        assert!(
            bus.apply_batch(
                Batch::new(
                    "Out of range gain",
                    vec![
                        Command::RenameTrack(RenameTrack {
                            track: id(1),
                            name: "must roll back".into(),
                        }),
                        Command::SetTrackParam(SetTrackParam {
                            track: id(1),
                            value: TrackParam::Volume(command),
                        }),
                    ],
                ),
                context(PermissionLevel::ExecuteSafe),
            )
            .is_err()
        );
        assert_eq!(bus.project(), &before_rejected);
    }
}

#[test]
fn project_without_master_can_add_one_but_rejects_a_second() {
    let initial = fixture();
    let project = Project::new(
        initial.meta().clone(),
        initial.tracks()[..2].to_vec(),
        MixerState::new(None),
        vec![],
    )
    .unwrap();
    let mut bus = CommandBus::new(project);
    bus.apply_batch(
        Batch::new(
            "Create master",
            vec![Command::AddTrack(AddTrack {
                id: id(3),
                kind: TrackKind::Master,
                name: "Master".into(),
            })],
        ),
        context(PermissionLevel::ExecuteSafe),
    )
    .unwrap();
    assert!(
        bus.project()
            .tracks()
            .iter()
            .any(|track| track.kind() == TrackKind::Master)
    );
    assert!(
        bus.apply_batch(
            Batch::new(
                "Second master",
                vec![Command::AddTrack(AddTrack {
                    id: id(4),
                    kind: TrackKind::Master,
                    name: "Another Master".into(),
                })],
            ),
            context(PermissionLevel::ExecuteSafe),
        )
        .is_err()
    );
    assert_eq!(
        bus.project()
            .tracks()
            .iter()
            .filter(|track| track.kind() == TrackKind::Master)
            .count(),
        1
    );
}

#[test]
fn fader_gain_limit_does_not_apply_to_plugin_or_send_gain() {
    let plugin = PluginId {
        backend: PluginBackendKind::Vst3,
        id: "gain-range-fixture".into(),
    };
    let effect_id = InstanceId::from_uuid(Uuid::from_u128(0x1234));
    let source = Track::from_parts(
        id(1),
        TrackKind::Audio,
        "Source",
        vec![],
        vec![EffectInstance::new(effect_id, plugin, "gain-slot", 0)],
        vec![],
        TrackMixState::default(),
    );
    let project = Project::new(
        fixture().meta().clone(),
        vec![
            source,
            Track::new(id(2), TrackKind::Bus, "Bus"),
            Track::new(id(3), TrackKind::Master, "Master"),
        ],
        MixerState::new(Some(id(3))),
        vec![],
    )
    .unwrap();
    let mut bus = CommandBus::new(project);
    bus.apply_batch(
        Batch::new(
            "Independent gain domains",
            vec![
                Command::SetEffectParam(SetEffectParam {
                    instance: effect_id,
                    param_id: "gain_db".into(),
                    value: 9.0,
                }),
                Command::UpsertSend(UpsertSend {
                    source: id(1),
                    destination: id(2),
                    gain: Db::new(9.0).unwrap(),
                    enabled: true,
                    pre_fader: false,
                    source_output: None,
                    destination_input: None,
                }),
            ],
        ),
        context(PermissionLevel::ExecuteSafe),
    )
    .unwrap();
    assert_eq!(bus.project().track(id(1)).unwrap().volume().get(), 0.0);
    assert_eq!(
        bus.project().track(id(1)).unwrap().chain()[0].params()["gain_db"],
        9.0
    );
    assert_eq!(bus.project().mixer().sends()[0].gain.get(), 9.0);
    assert!(
        bus.apply_batch(
            Batch::new(
                "Out of range track fader",
                vec![Command::SetTrackParam(SetTrackParam {
                    track: id(1),
                    value: TrackParam::Volume(Db::new(9.0).unwrap()),
                })],
            ),
            context(PermissionLevel::ExecuteSafe),
        )
        .is_err()
    );
}

#[test]
fn duplicate_tracks_remaps_editable_ids_automation_and_internal_bus_ports() {
    let base = fixture();
    let instance = InstanceId::from_uuid(Uuid::from_u128(10));
    let bus_instance = InstanceId::from_uuid(Uuid::from_u128(20));
    let plugin = PluginId {
        backend: PluginBackendKind::Vst3,
        id: "fixture".into(),
    };
    let effect: EffectInstance = serde_json::from_value(serde_json::json!({
        "id":instance,"plugin_id":plugin,"stable_slot_id":"original-slot","params":{"vst3:0":0.4},
        "enabled":false,"latency_samples":64,"state_ref":{"hash":"immutable-vendor-state"}
    }))
    .unwrap();
    let target = AutomationTarget::Plugin {
        instance_id: instance,
        stable_slot_id: "original-slot".into(),
        plugin_id: plugin.clone(),
        param_id: "vst3:0".into(),
    };
    let lanes = vec![
        AutomationLane::new(
            AutomationLaneId::from_uuid(Uuid::from_u128(30)),
            target,
            AutomationTimebase::Musical,
        ),
        AutomationLane::new(
            AutomationLaneId::from_uuid(Uuid::from_u128(31)),
            AutomationTarget::TrackPan { track: id(1) },
            AutomationTimebase::Musical,
        ),
    ];
    let len = BeatTick::new(960).unwrap();
    let clip = Clip::new(
        ClipId::from_uuid(Uuid::from_u128(40)),
        ClipPlacement::Musical {
            start: BeatTick::ZERO,
        },
        ClipExtent::Musical { len },
        ClipContent::Midi(MidiClipContent {
            notes: vec![Note::new(BeatTick::ZERO, len, 60, 90)],
            events: vec![],
            local_start: BeatTick::ZERO,
            local_len: len,
        }),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let source = Track::from_parts(
        id(1),
        TrackKind::Midi,
        "A",
        vec![clip],
        vec![effect],
        lanes,
        TrackMixState::default(),
    );
    let bus_track = Track::from_parts(
        id(2),
        TrackKind::Bus,
        "B",
        vec![],
        vec![EffectInstance::new(bus_instance, plugin, "bus-slot", 0)],
        vec![],
        TrackMixState::default(),
    );
    let routes = vec![
        SendRoute {
            source: id(1),
            destination: id(2),
            gain: Db::new(-6.0).unwrap(),
            enabled: false,
            pre_fader: true,
            source_output: Some(PluginBusPort { instance, bus: 1 }),
            destination_input: Some(PluginBusPort {
                instance: bus_instance,
                bus: 1,
            }),
        },
        SendRoute {
            source: id(2),
            destination: id(3),
            gain: Db::UNITY,
            enabled: true,
            pre_fader: false,
            source_output: None,
            destination_input: None,
        },
    ];
    let project = Project::new(
        base.meta().clone(),
        vec![source, bus_track, base.tracks()[2].clone()],
        MixerState::with_sends(Some(id(3)), routes.clone()),
        vec![],
    )
    .unwrap();
    let mut bus = CommandBus::new(project.clone());
    bus.apply_batch(
        Batch::new("Copy both", vec![command(&[id(1), id(2)])]),
        context(PermissionLevel::ExecuteSafe),
    )
    .unwrap();
    let copy = &bus.project().tracks()[1];
    let copy_bus = &bus.project().tracks()[3];
    assert_ne!(copy.id(), id(1));
    assert!(
        copy.clips().is_empty(),
        "duplicated tracks must not copy regions"
    );
    assert_eq!(
        bus.project().track(id(1)).unwrap().clips(),
        project.tracks()[0].clips()
    );
    assert_ne!(copy.chain()[0].id(), instance);
    assert_ne!(copy.chain()[0].stable_slot_id(), "original-slot");
    assert_eq!(
        copy.chain()[0].params(),
        project.tracks()[0].chain()[0].params()
    );
    assert_eq!(
        copy.chain()[0].enabled(),
        project.tracks()[0].chain()[0].enabled()
    );
    assert_eq!(
        copy.chain()[0].state_ref(),
        project.tracks()[0].chain()[0].state_ref()
    );
    assert_eq!(copy.chain()[0].latency_samples(), 64);
    assert_ne!(
        copy.automation()[0].id(),
        project.tracks()[0].automation()[0].id()
    );
    assert!(
        matches!(copy.automation()[0].target(),AutomationTarget::Plugin{instance_id,stable_slot_id,..} if *instance_id==copy.chain()[0].id() && stable_slot_id==copy.chain()[0].stable_slot_id())
    );
    assert_eq!(
        copy.automation()[1].target(),
        &AutomationTarget::TrackPan { track: copy.id() }
    );
    let sends = bus.project().mixer().sends();
    assert_eq!(&sends[..2], routes);
    assert_eq!(sends[2].source, copy.id());
    assert_eq!(sends[2].destination, copy_bus.id());
    assert_eq!(
        sends[2].source_output.as_ref().unwrap().instance,
        copy.chain()[0].id()
    );
    assert_eq!(
        sends[2].destination_input.as_ref().unwrap().instance,
        copy_bus.chain()[0].id()
    );
    assert!(sends[2].pre_fader);
    assert!(!sends[2].enabled);
    assert_eq!(sends[2].gain, routes[0].gain);
    assert_eq!(sends[3].source, copy_bus.id());
    assert_eq!(sends[3].destination, id(3));
    let copied_instance = copy.chain()[0].id();
    let copied_track = copy.id();
    bus.apply_batch(
        Batch::new(
            "Independent",
            vec![
                Command::SetEffectParam(SetEffectParam {
                    instance: copied_instance,
                    param_id: "vst3:0".into(),
                    value: 0.9,
                }),
                Command::RenameTrack(RenameTrack {
                    track: copied_track,
                    name: "Edited copy".into(),
                }),
            ],
        ),
        context(PermissionLevel::ExecuteSafe),
    )
    .unwrap();
    assert_eq!(
        bus.project().track(id(1)).unwrap(),
        project.track(id(1)).unwrap()
    );
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    bus.undo(&policy, true).unwrap();
    let after = bus.project().clone();
    bus.undo(&policy, true).unwrap();
    assert_eq!(bus.project(), &project);
    bus.redo(&policy, true).unwrap();
    assert_eq!(bus.project(), &after);
}

#[test]
fn duplication_is_safe_discoverable_and_rejects_seed_collisions_and_impact_overflow() {
    let project = fixture();
    let mut bus = CommandBus::new(project);
    let cmd = command(&[id(1), id(2)]);
    assert_eq!(cmd.kind(), CommandKind::DuplicateTracks);
    assert!(
        serde_json::to_string(&schemars::schema_for!(Command))
            .unwrap()
            .contains("include_clips")
    );
    assert!(COMMAND_KINDS.contains(&CommandKind::DuplicateTracks));
    assert_eq!(
        command_capability(cmd.kind()).permission_class(),
        PermissionClass::Safe
    );
    assert!(
        serde_json::to_string(&schemars::schema_for!(Command))
            .unwrap()
            .contains("duplicate_tracks")
    );
    let limited = ApplyContext::execute(
        Actor::User,
        Timestamp::new(1),
        CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 1),
    );
    let before = bus.project().clone();
    assert!(
        bus.apply_batch(Batch::new("Too much", vec![cmd.clone()]), limited)
            .is_err()
    );
    assert_eq!(bus.project(), &before);
    bus.apply_batch(
        Batch::new("Copy", vec![cmd.clone()]),
        context(PermissionLevel::ExecuteSafe),
    )
    .unwrap();
    let after = bus.project().clone();
    let revision = bus.revision();
    assert!(
        bus.apply_batch(
            Batch::new(
                "Collision",
                vec![
                    Command::RenameTrack(RenameTrack {
                        track: id(1),
                        name: "No".into()
                    }),
                    cmd
                ]
            ),
            context(PermissionLevel::ExecuteSafe)
        )
        .is_err()
    );
    assert_eq!(bus.project(), &after);
    assert_eq!(bus.revision(), revision);
}
