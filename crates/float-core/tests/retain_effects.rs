//! Frontend-generated command batches must preserve every surviving effect field.
use float_core::*;
use serde_json::Value;
use uuid::Uuid;

fn track_id(n: u128) -> TrackId {
    TrackId::from_uuid(Uuid::from_u128(n))
}
fn instance(n: u128) -> InstanceId {
    InstanceId::from_uuid(Uuid::from_u128(n))
}
fn frontend() -> Value {
    serde_json::from_str(include_str!("fixtures/retain_frontend_commands.json")).unwrap()
}
#[path = "support/retain_fixture.rs"]
mod support;
use support::fixture;

fn policy() -> CommandPolicy {
    CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64)
}
fn context() -> ApplyContext {
    ApplyContext::execute(Actor::User, Timestamp::new(1), policy())
}
fn replay(key: &str, removed: InstanceId) {
    let before = fixture();
    let batch: Batch = serde_json::from_value(frontend()[key].clone()).unwrap();
    let mut bus = CommandBus::new(before.clone());
    bus.apply_batch(batch, context()).unwrap();
    let after = bus.project().clone();
    let original = before.track(track_id(1)).unwrap();
    let edited = after.track(track_id(1)).unwrap();
    let survivors: Vec<_> = original
        .chain()
        .iter()
        .filter(|e| e.id() != removed)
        .cloned()
        .collect();
    let actual: Vec<_> = edited
        .chain()
        .iter()
        .filter(|e| key != "replacement" || e.id() != instance(20))
        .cloned()
        .collect();
    assert_eq!(
        actual, survivors,
        "UI {key} must retain complete instances, including duplicate plugin kinds"
    );
    assert_eq!(original.automation().len(), edited.automation().len());
    if key == "replacement" {
        let fresh = edited
            .chain()
            .iter()
            .find(|e| e.id() == instance(20))
            .unwrap();
        assert_eq!(edited.chain()[0].id(), instance(20));
        assert!(fresh.params().is_empty());
        assert!(fresh.state_ref().is_none());
        assert!(fresh.media_slots().is_empty());
        assert!(fresh.enabled());
        assert_eq!(fresh.latency_samples(), 0);
        assert_ne!(fresh.stable_slot_id(), original.chain()[0].stable_slot_id());
    }
    for (old, new) in original.automation().iter().zip(edited.automation()) {
        if matches!(old.target(),AutomationTarget::Plugin{instance_id,..} if *instance_id==removed)
        {
            assert_eq!(new.state(), &AutomationLaneState::OrphanedMissingTarget);
            let mut expected = serde_json::to_value(old).unwrap();
            expected["state"] = serde_json::json!({"state":"orphaned_missing_target"});
            assert_eq!(serde_json::to_value(new).unwrap(), expected);
        } else {
            assert_eq!(new, old, "unremoved automation must be verbatim");
        }
    }
    bus.undo(&policy(), false).unwrap();
    assert_eq!(bus.project(), &before);
    bus.redo(&policy(), false).unwrap();
    assert_eq!(bus.project(), &after);
}
#[test]
fn frontend_single_fx_deletion_preserves_survivors() {
    replay("deletion", instance(11));
}
#[test]
fn frontend_instrument_replacement_preserves_survivors() {
    replay("replacement", instance(10));
}

fn remove(track: TrackId, effect: InstanceId) -> Command {
    serde_json::from_value(
        serde_json::json!({"kind":"remove_effect","payload":{"track":track,"instance":effect}}),
    )
    .unwrap()
}
fn with_sends(project: &Project, sends: Vec<SendRoute>) -> Project {
    Project::new(
        project.meta().clone(),
        project.tracks().to_vec(),
        MixerState::with_sends(None, sends),
        project.pool().to_vec(),
    )
    .unwrap()
}
fn send(incoming: bool, effect: InstanceId) -> SendRoute {
    SendRoute {
        source: track_id(if incoming { 2 } else { 1 }),
        destination: track_id(if incoming { 1 } else { 2 }),
        gain: Db::new(-7.0).unwrap(),
        enabled: false,
        pre_fader: true,
        source_output: (!incoming).then_some(PluginBusPort {
            instance: effect,
            bus: 1,
        }),
        destination_input: incoming.then_some(PluginBusPort {
            instance: effect,
            bus: 2,
        }),
    }
}
#[test]
fn reversible_edits_apply_without_confirmation_and_restore_the_entire_project() {
    let base = fixture();
    let clip_id = ClipId::from_uuid(Uuid::from_u128(51));
    let clip = Clip::new(
        clip_id,
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(480).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(
                base.pool()[0].id(),
                SampleTime::ZERO,
                480,
                StretchMode::None,
            )
            .unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let mut tracks = base.tracks().to_vec();
    tracks.push(Track::with_clips(
        track_id(3),
        TrackKind::Audio,
        "Audio",
        vec![clip],
        TrackMixState::default(),
    ));
    let before = Project::new(
        base.meta().clone(),
        tracks,
        MixerState::with_sends(
            None,
            vec![SendRoute {
                source_output: None,
                ..send(false, instance(11))
            }],
        ),
        base.pool().to_vec(),
    )
    .unwrap();
    let commands = [
        Command::ReplacePluginChain(ReplacePluginChain {
            track: track_id(1),
            plugin_ids: vec!["builtin:float.synth".to_owned()],
        }),
        remove(track_id(1), instance(11)),
        Command::DeleteTrack(DeleteTrack { track: track_id(1) }),
        Command::DeleteClip(DeleteClip { clip: clip_id }),
    ];
    for level in [
        PermissionLevel::ExecuteSafe,
        PermissionLevel::ExecuteDestructiveRequiresConfirm,
    ] {
        let policy = CommandPolicy::for_level(level, 64);
        for command in &commands {
            let mut bus = CommandBus::new(before.clone());
            bus.apply_batch(
                Batch::new("Reversible edit", vec![command.clone()]),
                ApplyContext::execute(Actor::User, Timestamp::new(1), policy.clone()),
            )
            .unwrap_or_else(|error| panic!("{level:?} {:?}: {error:?}", command.kind()));
            let after = bus.project().clone();
            assert_ne!(after, before);
            assert_eq!(after.pool(), before.pool(), "edits do not delete media");
            bus.undo(&policy, false).unwrap();
            assert_eq!(
                bus.project(),
                &before,
                "Undo must restore the entire snapshot"
            );
            bus.redo(&policy, false).unwrap();
            assert_eq!(
                bus.project(),
                &after,
                "Redo must reapply the exact snapshot"
            );
        }
    }
}

#[test]
fn remove_effect_publishes_safe_structural_action_and_precise_diff() {
    let before = fixture();
    let command = remove(track_id(1), instance(11));
    assert_eq!(
        command,
        serde_json::from_str::<Command>(&serde_json::to_string(&command).unwrap()).unwrap()
    );
    assert_eq!(command.kind(), CommandKind::RemoveEffect);
    assert!(command.kind().is_structural());
    assert!(COMMAND_KINDS.contains(&command.kind()));
    assert_eq!(
        command_capability(command.kind()).permission_class(),
        PermissionClass::Safe
    );
    let action = action_definition(command.kind());
    assert_eq!(action.risk, ActionRisk::Safe);
    assert_eq!(action.scope, ActionScope::Device);
    assert!(action_registry().contains(&action));
    let diff = command.describe(&before);
    assert_eq!(diff.impact().destructive_effects(), 1);
    assert_eq!(diff.changes()[0].target, DiffTarget::Effect(instance(11)));
    assert_eq!(diff.changes()[0].operation, DiffOperation::Delete);
    assert_eq!(
        diff.changes()[0].before,
        Some(DiffValue::Effect(before.tracks()[0].chain()[1].clone()))
    );
    assert_eq!(diff.changes()[0].after, None);
    let mut bus = CommandBus::new(before.clone());
    let ApplyBatchResult::Proposed(draft) = bus
        .apply_batch(
            Batch::new("Remove", vec![command]),
            ApplyContext::propose(Actor::User, Timestamp::new(1), policy()),
        )
        .unwrap()
    else {
        panic!("must propose")
    };
    assert_eq!(bus.project(), &before);
    assert_eq!(bus.revision(), ProjectRevision::ZERO);
    assert!(bus.history().is_empty());
    assert_eq!(
        draft.project().tracks()[0].chain(),
        [
            before.tracks()[0].chain()[0].clone(),
            before.tracks()[0].chain()[2].clone()
        ]
    );
}
#[test]
fn invalid_owner_instance_and_late_failure_leave_entire_batch_unapplied() {
    for commands in [
        vec![remove(track_id(2), instance(11))],
        vec![remove(track_id(99), instance(11))],
        vec![remove(track_id(1), instance(99))],
        vec![
            remove(track_id(1), instance(11)),
            remove(track_id(1), instance(11)),
        ],
        vec![
            remove(track_id(1), instance(11)),
            Command::InsertEffect(InsertEffect {
                track: track_id(1),
                instance: instance(20),
                plugin_id: "builtin:float.synth".into(),
                at: 0,
            }),
        ],
    ] {
        let before = fixture();
        let mut bus = CommandBus::new(before.clone());
        let mut edits = vec![Command::RenameTrack(RenameTrack {
            track: track_id(1),
            name: "Must roll back".into(),
        })];
        edits.extend(commands);
        assert!(
            bus.apply_batch(Batch::new("Invalid", edits), context())
                .is_err()
        );
        assert_eq!(bus.project(), &before);
        assert_eq!(bus.revision(), ProjectRevision::ZERO);
        assert!(bus.history().is_empty());
        assert!(bus.redo(&policy(), false).is_err());
    }
    assert!(matches!(
        remove(track_id(2), instance(11)).validate(&fixture()),
        Err(CommandError::EffectNotFound(_))
    ));
    assert!(matches!(
        remove(track_id(99), instance(11)).validate(&fixture()),
        Err(CommandError::TrackNotFound(_))
    ));
}
#[test]
fn send_endpoints_block_removal_until_explicit_preceding_remove_send() {
    for incoming in [false, true] {
        let route = send(incoming, instance(11));
        let before = with_sends(&fixture(), vec![route.clone()]);
        let remove_send = Command::RemoveSend(RemoveSend {
            source: route.source,
            destination: route.destination,
        });
        for edits in [
            vec![remove(track_id(1), instance(11))],
            vec![remove(track_id(1), instance(11)), remove_send.clone()],
        ] {
            let mut bus = CommandBus::new(before.clone());
            assert!(matches!(
                bus.apply_batch(Batch::new("Unsafe", edits), context()),
                Err(CommandError::RoutingViolation(_))
            ));
            assert_eq!(bus.project(), &before);
            assert!(bus.history().is_empty());
        }
        let mut bus = CommandBus::new(before.clone());
        bus.apply_batch(
            Batch::new(
                "Disconnect and remove",
                vec![remove_send, remove(track_id(1), instance(11))],
            ),
            context(),
        )
        .unwrap();
        assert!(bus.project().mixer().sends().is_empty());
        assert_eq!(
            bus.project().tracks()[0].chain(),
            [
                before.tracks()[0].chain()[0].clone(),
                before.tracks()[0].chain()[2].clone()
            ]
        );
        bus.undo(&policy(), false).unwrap();
        assert_eq!(bus.project(), &before);
        let retained = with_sends(&fixture(), vec![send(incoming, instance(12))]);
        let mut bus = CommandBus::new(retained.clone());
        bus.apply_batch(
            Batch::new("Remove unrelated", vec![remove(track_id(1), instance(11))]),
            context(),
        )
        .unwrap();
        assert_eq!(bus.project().mixer().sends(), retained.mixer().sends());
    }
}
#[test]
fn removal_and_redo_require_execution_privilege_but_no_confirmation() {
    for level in [PermissionLevel::ReadOnly, PermissionLevel::ProposeOnly] {
        let before = fixture();
        let mut bus = CommandBus::new(before.clone());
        assert!(
            bus.apply_batch(
                Batch::new("Denied", vec![remove(track_id(1), instance(11))]),
                ApplyContext::execute(
                    Actor::AI {
                        session_id: "untrusted".into()
                    },
                    Timestamp::new(1),
                    CommandPolicy::for_level(level, 64)
                )
                .with_confirmation(true)
            )
            .is_err()
        );
        assert_eq!(bus.project(), &before);
        assert!(bus.history().is_empty());
    }
    let before = fixture();
    let mut bus = CommandBus::new(before.clone());
    bus.apply_batch(
        Batch::new("Allowed", vec![remove(track_id(1), instance(11))]),
        context(),
    )
    .unwrap();
    let after = bus.project().clone();
    assert!(matches!(
        bus.history()[0].undo_strategy(),
        UndoStrategy::Snapshot { .. }
    ));
    let safe = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64);
    bus.undo(&safe, false).unwrap();
    assert_eq!(bus.project(), &before);
    bus.redo(&safe, false).unwrap();
    assert_eq!(bus.project(), &after);
}
#[test]
fn full_replace_keeps_its_existing_reset_contract() {
    let before = fixture();
    let mut bus = CommandBus::new(before.clone());
    bus.apply_batch(
        Batch::new(
            "Explicit full replacement",
            vec![Command::ReplacePluginChain(ReplacePluginChain {
                track: track_id(1),
                plugin_ids: vec!["builtin:float.eq".into(), "builtin:float.eq".into()],
            })],
        ),
        context(),
    )
    .unwrap();
    for effect in bus.project().tracks()[0].chain() {
        assert!(effect.params().is_empty());
        assert!(effect.state_ref().is_none());
        assert!(effect.enabled());
        assert_eq!(effect.latency_samples(), 0);
    }
    assert!(
        bus.project().tracks()[0].automation()[..3]
            .iter()
            .all(|lane| lane.state() == &AutomationLaneState::OrphanedMissingTarget)
    );
}

#[test]
fn only_automation_targeting_removed_instance_is_orphaned_across_tracks() {
    let base = fixture();
    let mut other_lanes = base.tracks()[0].automation()[1..3].to_vec();
    for (i, lane) in other_lanes.iter_mut().enumerate() {
        let mut value = serde_json::to_value(&*lane).unwrap();
        value["id"] =
            serde_json::to_value(AutomationLaneId::from_uuid(Uuid::from_u128(80 + i as u128)))
                .unwrap();
        *lane = serde_json::from_value(value).unwrap();
    }
    let other = Track::from_parts(
        track_id(2),
        TrackKind::Bus,
        "Cross-track automation",
        vec![],
        vec![],
        other_lanes.clone(),
        TrackMixState::default(),
    );
    let before = Project::new(
        base.meta().clone(),
        vec![base.tracks()[0].clone(), other],
        base.mixer().clone(),
        base.pool().to_vec(),
    )
    .unwrap();
    let mut bus = CommandBus::new(before.clone());
    bus.apply_batch(
        Batch::new("Remove", vec![remove(track_id(1), instance(11))]),
        context(),
    )
    .unwrap();
    let lanes = bus.project().tracks()[1].automation();
    assert_eq!(
        lanes[0].state(),
        &AutomationLaneState::OrphanedMissingTarget
    );
    assert_eq!(lanes[0].target(), other_lanes[0].target());
    assert_eq!(lanes[0].points(), other_lanes[0].points());
    assert_eq!(lanes[1], other_lanes[1]);
    bus.undo(&policy(), false).unwrap();
    assert_eq!(bus.project(), &before);
}
