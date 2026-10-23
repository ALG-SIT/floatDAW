// Capture may update incidental snapshots, but never an explicit plug-in edit.
fn capture_boundary(bus: &mut CommandBus, instance: InstanceId, hash: &str, clear: bool) {
    bus.apply_plugin_state_maintenance(
        Batch::new(
            "Capture",
            vec![Command::LoadPluginPreset(crate::LoadPluginPreset {
                instance,
                preset_ref: hash.into(),
                clear_parameter_overrides: clear,
            })],
        ),
        user_context(10),
    )
    .unwrap();
}

fn snapshot_effect(
    entry: &HistoryEntry,
    instance: InstanceId,
    before_side: bool,
) -> crate::EffectInstance {
    let UndoStrategy::Snapshot { before, after } = entry.undo_strategy() else {
        panic!("snapshot required")
    };
    let snapshot = if before_side { before } else { after };
    snapshot
        .project()
        .tracks()
        .iter()
        .flat_map(|track| track.chain())
        .find(|effect| effect.id() == instance)
        .unwrap()
        .clone()
}

#[test]
fn capture_preserves_exact_plugin_command_snapshots_in_batches_and_redo_tail() {
    let (project, track, instance) = fixture();
    let commands = [
        Command::SetEffectParam(crate::SetEffectParam {
            instance,
            param_id: "gain".into(),
            value: 9.0,
        }),
        Command::SetEffectEnabled(crate::SetEffectEnabled {
            instance,
            enabled: false,
        }),
        Command::SetPluginMedia(crate::SetPluginMedia {
            instance,
            slot: 0,
            media: None,
        }),
        // No-op commands still define exact, intentional boundaries.
        Command::SetEffectEnabled(crate::SetEffectEnabled {
            instance,
            enabled: true,
        }),
    ];
    for command in commands {
        for clear in [false, true] {
            for redo_tail in [false, true] {
                let mut bus = CommandBus::new(project.clone());
                bus.apply_batch(
                    Batch::new(
                        "Before",
                        vec![Command::RenameTrack(crate::RenameTrack {
                            track,
                            name: "Before".into(),
                        })],
                    ),
                    user_context(1),
                )
                .unwrap();
                bus.apply_batch(
                    Batch::new(
                        "Plugin and mix",
                        vec![
                            command.clone(),
                            Command::SetTrackParam(crate::SetTrackParam {
                                track,
                                value: TrackParam::Volume(Db::new(-6.0).unwrap()),
                            }),
                        ],
                    ),
                    user_context(2),
                )
                .unwrap();
                bus.apply_batch(
                    Batch::new(
                        "After",
                        vec![Command::RenameTrack(crate::RenameTrack {
                            track,
                            name: "After".into(),
                        })],
                    ),
                    user_context(3),
                )
                .unwrap();
                let exact = bus.history()[1].clone();
                let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8);
                if redo_tail {
                    bus.undo(&policy, false).unwrap();
                    bus.undo(&policy, false).unwrap();
                }
                let cursor = bus.history_cursor();
                capture_boundary(&mut bus, instance, "captured", clear);
                assert_eq!(bus.history_cursor(), cursor);
                assert_eq!(bus.history().len(), 3);
                for side in [true, false] {
                    assert_eq!(
                        snapshot_effect(&bus.history()[1], instance, side),
                        snapshot_effect(&exact, instance, side),
                        "command boundary overwritten: {command:?}, redo={redo_tail}, clear={clear}"
                    );
                }
                if redo_tail {
                    bus.redo(&policy, false).unwrap();
                    assert_eq!(
                        bus.project().tracks()[0].chain()[0],
                        snapshot_effect(&exact, instance, false)
                    );
                } else {
                    bus.undo(&policy, false).unwrap();
                    assert_eq!(
                        bus.project().tracks()[0].chain()[0]
                            .state_ref()
                            .unwrap()
                            .hash,
                        "captured"
                    );
                    bus.undo(&policy, false).unwrap();
                    assert_eq!(
                        bus.project().tracks()[0].chain()[0],
                        snapshot_effect(&exact, instance, true)
                    );
                }
            }
        }
    }
}

#[test]
fn capture_on_other_instance_rebases_through_plugin_command_boundary() {
    let (project, track, instance) = fixture();
    let other = InstanceId::from_uuid(Uuid::from_u128(0x9704));
    let mut chain = project.tracks()[0].chain().to_vec();
    let mut effect = crate::EffectInstance::new(other, chain[0].plugin_id().clone(), "other", 0);
    effect.set_param("stale".into(), -3.0);
    chain.push(effect);
    let project = Project::new(
        project.meta().clone(),
        vec![crate::Track::from_parts(
            track,
            TrackKind::Audio,
            "Track",
            vec![],
            chain,
            vec![],
            TrackMixState::default(),
        )],
        crate::MixerState::default(),
        vec![],
    )
    .unwrap();
    let mut bus = CommandBus::new(project);
    bus.apply_batch(
        Batch::new(
            "Knob",
            vec![Command::SetEffectParam(crate::SetEffectParam {
                instance,
                param_id: "gain".into(),
                value: 9.0,
            })],
        ),
        user_context(1),
    )
    .unwrap();
    capture_boundary(&mut bus, other, "other-vendor", true);
    for side in [true, false] {
        let other = snapshot_effect(&bus.history()[0], other, side);
        assert_eq!(other.state_ref().unwrap().hash, "other-vendor");
        assert!(other.params().is_empty());
    }
    let exact = bus.clone();
    let denied = bus.apply_plugin_state_maintenance(
        Batch::new(
            "Denied capture",
            vec![Command::LoadPluginPreset(crate::LoadPluginPreset {
                instance,
                preset_ref: "denied".into(),
                clear_parameter_overrides: true,
            })],
        ),
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(20),
            CommandPolicy::for_level(PermissionLevel::ReadOnly, 8),
        ),
    );
    assert!(denied.is_err());
    assert_eq!(bus, exact);
}

#[test]
fn capture_matches_snapshot_parameters_and_enabled_before_rebasing() {
    let (project, track, instance) = fixture();
    let mut bus = CommandBus::new(project);
    bus.apply_batch(
        Batch::new(
            "Rename",
            vec![Command::RenameTrack(crate::RenameTrack {
                track,
                name: "Renamed".into(),
            })],
        ),
        user_context(1),
    )
    .unwrap();
    let exact = bus.history()[0].clone();
    let before = snapshot_effect(&exact, instance, true);
    for change_enabled in [false, true] {
        let mut captured_effect = before.clone();
        if change_enabled {
            captured_effect.set_enabled(false);
        } else {
            captured_effect.set_param("gain".into(), 9.0);
        }
        let mut entry = exact.clone();
        entry.rebase_plugin_state_ref(
            instance,
            &PluginStateIdentity::from_effect(&captured_effect),
            None,
            "vendor-other-settings",
            true,
        );
        assert_eq!(
            entry, exact,
            "capture must match snapshot parameters and enabled"
        );
        entry.rebase_plugin_state_ref(
            instance,
            &PluginStateIdentity::from_effect(&before),
            None,
            "vendor-same-settings",
            true,
        );
        for side in [true, false] {
            let captured = snapshot_effect(&entry, instance, side);
            assert_eq!(captured.state_ref().unwrap().hash, "vendor-same-settings");
            assert!(captured.params().is_empty());
        }
    }
}
