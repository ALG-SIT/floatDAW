//! Track output group command and persistence contracts.
use float_core::*;
use uuid::Uuid;

fn id(n: u128) -> TrackId {
    TrackId::from_uuid(Uuid::from_u128(n))
}
fn project() -> Project {
    Project::new(
        ProjectMeta::new(
            10,
            ProjectId::from_uuid(Uuid::from_u128(99)),
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![
            Track::new(id(1), TrackKind::Audio, "one"),
            Track::new(id(2), TrackKind::Midi, "two"),
        ],
        MixerState::default(),
        vec![],
    )
    .unwrap()
}
fn context() -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(1),
        CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 32),
    )
}
#[test]
fn groups_are_atomic_and_undoable() {
    let initial = project();
    let mut bus = CommandBus::new(initial.clone());
    let create = Command::CreateTrackGroup(CreateTrackGroup {
        bus: id(3),
        name: "Group".into(),
        members: vec![id(1), id(2)],
    });
    let bad = Command::CreateTrackGroup(CreateTrackGroup {
        bus: id(4),
        name: "Bad".into(),
        members: vec![id(1), id(2)],
    });
    assert!(
        bus.apply_batch(Batch::new("atomic", vec![create.clone(), bad]), context())
            .is_err()
    );
    assert_eq!(bus.project(), &initial);
    bus.apply_batch(Batch::new("create", vec![create]), context())
        .unwrap();
    assert_eq!(bus.project().track(id(3)).unwrap().kind(), TrackKind::Bus);
    bus.apply_batch(
        Batch::new(
            "collapse",
            vec![Command::SetTrackGroupCollapsed(SetTrackGroupCollapsed {
                bus: id(3),
                collapsed: true,
            })],
        ),
        context(),
    )
    .unwrap();
    bus.apply_batch(
        Batch::new(
            "send",
            vec![Command::UpsertSend(UpsertSend {
                source: id(1),
                destination: id(3),
                gain: Db::new(-6.0).unwrap(),
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            })],
        ),
        context(),
    )
    .unwrap();
    let collapsed = bus.project().clone();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 32);
    bus.undo(&policy, true).unwrap();
    assert!(bus.project().mixer().sends().is_empty());
    bus.redo(&policy, true).unwrap();
    assert_eq!(bus.project(), &collapsed);
    let ungroup = Batch::new(
        "ungroup",
        vec![Command::UngroupTracks(UngroupTracks { bus: id(3) })],
    );
    assert!(bus.apply_batch(ungroup, context()).is_err());
    assert_eq!(bus.project(), &collapsed);
    assert!(
        bus.apply_batch(
            Batch::new(
                "delete member",
                vec![Command::DeleteTrack(DeleteTrack { track: id(1) })]
            ),
            context().with_confirmation(true)
        )
        .is_err()
    );
    bus.apply_batch(
        Batch::new(
            "ungroup",
            vec![Command::UngroupTracks(UngroupTracks { bus: id(3) })],
        ),
        context().with_confirmation(true),
    )
    .unwrap();
    assert!(bus.project().track_groups().is_empty());
    assert!(bus.project().track(id(3)).is_none());
    assert!(bus.project().mixer().sends().is_empty());
    bus.undo(&policy, true).unwrap();
    assert_eq!(bus.project(), &collapsed);
    bus.undo(&policy, true).unwrap();
    bus.undo(&policy, true).unwrap();
    bus.undo(&policy, true).unwrap();
    assert_eq!(bus.project(), &initial);
    bus.redo(&policy, true).unwrap();
    assert_eq!(bus.project().track_groups().len(), 1);
}

#[test]
fn group_output_participates_in_send_cycle_validation() {
    let mut bus = CommandBus::new(project());
    let instance = InstanceId::from_uuid(Uuid::from_u128(20));
    bus.apply_batch(
        Batch::new(
            "setup",
            vec![
                Command::InsertEffect(InsertEffect {
                    track: id(1),
                    instance,
                    plugin_id: "builtin:float.comp".into(),
                    at: 0,
                }),
                Command::CreateTrackGroup(CreateTrackGroup {
                    bus: id(3),
                    name: "Group".into(),
                    members: vec![id(1), id(2)],
                }),
            ],
        ),
        context(),
    )
    .unwrap();
    let before = bus.project().clone();
    let result = bus.apply_batch(
        Batch::new(
            "feedback",
            vec![Command::UpsertSend(UpsertSend {
                source: id(3),
                destination: id(1),
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: Some(PluginBusPort { instance, bus: 1 }),
            })],
        ),
        context(),
    );
    assert!(matches!(result, Err(CommandError::RoutingViolation(_))));
    assert_eq!(bus.project(), &before);
}
