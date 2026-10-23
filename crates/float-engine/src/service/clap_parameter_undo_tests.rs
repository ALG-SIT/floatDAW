// Real dynamic-library regressions for command-authored CLAP Undo boundaries.
fn vendor_param(service: &EngineService, instance: InstanceId, name: &str) -> f64 {
    let captured = states(service);
    let state: serde_json::Value = serde_json::from_slice(&captured[&instance]).unwrap();
    state[name].as_f64().unwrap()
}

fn drain_callback(service: &EngineService, rt: &mut RtProcessor) {
    service.transport().play();
    rt.process(&mut [0.0; 128]);
    service.transport().stop();
    rt.process(&mut [0.0; 128]);
}

#[test]
#[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
fn clap_parameter_undo_restores_actual_vendor_before_and_after() {
    let (mut service, _dir, mut rt) = fixture_with_vendor_value(-3.0);
    assert_eq!(vendor_param(&service, iid(10), "low_gain_db"), -3.0);
    service.transport().play();
    service
        .apply_batch(
            Batch::new("EQ knob", vec![param(iid(10), "low_gain_db", 9.0)]),
            context(),
        )
        .unwrap();
    rt.process(&mut [0.0; 128]);
    service.transport().stop();
    rt.process(&mut [0.0; 128]);
    assert_eq!(vendor_param(&service, iid(10), "low_gain_db"), 9.0);
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    service.undo(&policy, true).unwrap();
    assert_eq!(
        vendor_param(&service, iid(10), "low_gain_db"),
        -3.0,
        "Undo must restore the actual vendor value before SetEffectParam"
    );
    service.redo(&policy, true).unwrap();
    assert_eq!(vendor_param(&service, iid(10), "low_gain_db"), 9.0);
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
#[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
fn clap_parameter_undo_multiple_knobs_mixed_batch_structure_and_other_vendor_state() {
    let (mut service, _dir, mut rt) = fixture_with_vendor_value(-3.0);
    service
        .apply_batch(
            Batch::new("First knob", vec![param(iid(10), "low_gain_db", 9.0)]),
            context(),
        )
        .unwrap();
    drain_callback(&service, &mut rt);
    service
        .apply_batch(
            Batch::new(
                "Second knob and mix",
                vec![
                    param(iid(10), "low_gain_db", 12.0),
                    param(iid(10), "mid_gain_db", 4.0),
                    Command::SetTrackParam(float_core::SetTrackParam {
                        track: tid(2),
                        value: float_core::TrackParam::Volume(float_core::Db::new(-6.0).unwrap()),
                    }),
                ],
            ),
            context(),
        )
        .unwrap();
    drain_callback(&service, &mut rt);
    service
        .apply_batch(
            Batch::new(
                "Unrelated structure",
                vec![Command::AddTrack(float_core::AddTrack {
                    id: tid(3),
                    kind: TrackKind::Audio,
                    name: "Unrelated".into(),
                })],
            ),
            context(),
        )
        .unwrap();
    // Opaque vendor/automation change on a different plug-in after all commands.
    service
        .runtime
        .event_sender()
        .send(
            1,
            BlockEvent {
                sample_offset: 0,
                event: RtEvent::SetPluginParam {
                    instance: iid(11),
                    parameter: RtPluginParameter::ClapParamId(0),
                    value: -27.0,
                    write: AutomationWrite::Commit,
                },
            },
        )
        .unwrap();
    drain_callback(&service, &mut rt);
    let other = states(&service)[&iid(11)].clone();
    assert_eq!(vendor_param(&service, iid(11), "threshold_db"), -27.0);
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    for (low, mid, volume) in [(12.0, 4.0, -6.0), (9.0, -2.0, 0.0), (-3.0, -2.0, 0.0)] {
        service.undo(&policy, true).unwrap();
        assert_eq!(vendor_param(&service, iid(10), "low_gain_db"), low);
        assert_eq!(vendor_param(&service, iid(10), "mid_gain_db"), mid);
        assert_eq!(
            service.project().tracks()[1].volume(),
            float_core::Db::new(volume).unwrap()
        );
        assert_eq!(states(&service)[&iid(11)], other);
    }
    for (low, mid) in [(9.0, -2.0), (12.0, 4.0), (12.0, 4.0)] {
        service.redo(&policy, true).unwrap();
        assert_eq!(vendor_param(&service, iid(10), "low_gain_db"), low);
        assert_eq!(vendor_param(&service, iid(10), "mid_gain_db"), mid);
        assert_eq!(states(&service)[&iid(11)], other);
    }
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
#[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
fn clap_parameter_undo_save_load_capture_and_redo_tail() {
    let (mut service, dir, mut rt) = fixture_with_vendor_value(-3.0);
    for value in [9.0, 12.0] {
        service
            .apply_batch(
                Batch::new("Knob", vec![param(iid(10), "low_gain_db", value)]),
                context(),
            )
            .unwrap();
        drain_callback(&service, &mut rt);
        service.save_project(dir.path(), "knob-save").unwrap();
        assert!(
            service.project().tracks()[0].chain()[0].params().is_empty(),
            "capture still clears superseded overrides"
        );
    }
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    let graph = GraphCompiler::with_project_dir(dir.path())
        .compile(loaded.project(), &PlaybackMedia::new(), 100)
        .unwrap();
    let restored: HashMap<_, _> = graph
        .capture_external_plugin_states()
        .states
        .into_iter()
        .collect();
    let state: serde_json::Value = serde_json::from_slice(&restored[&iid(10)]).unwrap();
    assert_eq!(state["low_gain_db"], 12.0);
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    service.undo(&policy, true).unwrap();
    assert_eq!(vendor_param(&service, iid(10), "low_gain_db"), 9.0);
    service
        .save_project(dir.path(), "save-with-redo-tail")
        .unwrap();
    assert_eq!(service.bus.history_cursor(), 1);
    assert_eq!(service.bus.history().len(), 2);
    service.undo(&policy, true).unwrap();
    assert_eq!(vendor_param(&service, iid(10), "low_gain_db"), -3.0);
    service
        .save_project(dir.path(), "save-before-redo")
        .unwrap();
    for value in [9.0, 12.0] {
        service.redo(&policy, true).unwrap();
        assert_eq!(vendor_param(&service, iid(10), "low_gain_db"), value);
    }
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
#[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
fn clap_parameter_undo_failed_batch_keeps_history_and_actual_vendor_state() {
    let (mut service, _dir, mut rt) = fixture_with_vendor_value(-3.0);
    service
        .apply_batch(
            Batch::new("Knob", vec![param(iid(10), "low_gain_db", 9.0)]),
            context(),
        )
        .unwrap();
    drain_callback(&service, &mut rt);
    let before = service.bus.clone();
    let live = states(&service);
    // Structural failure must not publish a staged capture or a partial knob edit.
    assert!(
        service
            .apply_batch(
                Batch::new(
                    "Invalid mixed edit",
                    vec![
                        param(iid(10), "low_gain_db", 12.0),
                        Command::AddTrack(float_core::AddTrack {
                            id: tid(1),
                            kind: TrackKind::Audio,
                            name: "Duplicate id".into()
                        }),
                    ]
                ),
                context()
            )
            .is_err()
    );
    assert_eq!(service.bus, before);
    assert_eq!(states(&service), live);
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    service.undo(&policy, true).unwrap();
    assert_eq!(vendor_param(&service, iid(10), "low_gain_db"), -3.0);
    service.redo(&policy, true).unwrap();
    assert_eq!(vendor_param(&service, iid(10), "low_gain_db"), 9.0);
    drop(rt);
    service.shutdown().unwrap();
}
