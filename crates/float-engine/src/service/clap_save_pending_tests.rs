fn assert_restored_low_gain(project: &Project, directory: &Path, expected: f64) {
    let graph = GraphCompiler::with_project_dir(directory)
        .compile(project, &PlaybackMedia::new(), 100)
        .unwrap();
    let captured = graph.capture_external_plugin_states();
    let bytes = &captured
        .states
        .iter()
        .find(|(id, _)| *id == iid(10))
        .unwrap()
        .1;
    let state: serde_json::Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(
        state["low_gain_db"].as_f64().unwrap(),
        expected,
        "save/load must restore the committed knob even before its first callback"
    );
}

#[test]
#[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
fn clap_save_before_callback_restores_committed_parameter() {
    let (mut service, dir, rt) = fixture_with_vendor_value(-3.0);
    assert_eq!(vendor_param(&service, iid(10), "low_gain_db"), -3.0);
    service
        .apply_batch(
            Batch::new("Stopped knob", vec![param(iid(10), "low_gain_db", 9.0)]),
            context(),
        )
        .unwrap();
    // Deliberately no callback between the committed edit and Save.
    service.save_project(dir.path(), "pending-knob").unwrap();
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert_restored_low_gain(loaded.project(), dir.path(), 9.0);
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
#[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
fn clap_autosave_before_callback_recovers_committed_parameter() {
    let (mut service, dir, rt) = fixture_with_vendor_value(-3.0);
    service.save_project(dir.path(), "base").unwrap();
    let old_ref = service.project().tracks()[0].chain()[0]
        .state_ref()
        .cloned();
    service
        .apply_batch(
            Batch::new("Stopped knob", vec![param(iid(10), "low_gain_db", 9.0)]),
            context(),
        )
        .unwrap();
    let before = service.bus.clone();
    let saved = service
        .autosave_project_status(dir.path(), "recovery", 1, 2)
        .unwrap();
    let recovered = float_persist::latest_valid_autosave(dir.path()).unwrap();
    assert_restored_low_gain(recovered.loaded.project(), dir.path(), 9.0);
    assert!(saved.plugin_state_capture_incomplete);
    assert!(!saved.plugin_state_capture_deferred);
    assert!(!saved.recovery_ahead_of_manifest);
    assert_eq!(
        recovered.loaded.project().tracks()[0].chain()[0]
            .state_ref()
            .cloned(),
        old_ref
    );
    assert_eq!(service.bus, before);
    assert_eq!(recovered.revision, service.revision());
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
#[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
fn clap_save_waits_for_overflow_after_fifo_is_consumed() {
    let (mut service, dir, mut rt) = fixture_with_vendor_value(-3.0);
    service.save_project(dir.path(), "base").unwrap();
    let old_ref = service.project().tracks()[0].chain()[0]
        .state_ref()
        .cloned();
    service
        .apply_batch(
            Batch::new("Stopped knob", vec![param(iid(10), "low_gain_db", 9.0)]),
            context(),
        )
        .unwrap();
    let capacity = service.runtime.event_sender().available_slots() + 1;
    while service.runtime.event_sender().available_slots() > 0 {
        service
            .runtime
            .event_sender()
            .send(
                1,
                BlockEvent {
                    sample_offset: 0,
                    event: RtEvent::SetParam {
                        track: tid(2),
                        parameter: crate::RtTrackParameter::GainDb,
                        value: 0.0,
                        write: None,
                    },
                },
            )
            .unwrap();
    }
    service
        .runtime
        .event_sender()
        .send(
            1024,
            BlockEvent {
                sample_offset: 512,
                event: RtEvent::SetPluginParam {
                    instance: iid(10),
                    parameter: RtPluginParameter::ClapParamId(0),
                    value: 12.0,
                    write: AutomationWrite::Commit,
                },
            },
        )
        .unwrap();
    // A real short block consumes the FIFO but cannot reach the overflow offset.
    rt.process(&mut [0.0; 128]);
    assert_eq!(service.runtime.event_sender().available_slots(), capacity);
    assert!(!service.runtime.event_sender().is_empty());
    let saved = service
        .save_project(dir.path(), "overflow-pending")
        .unwrap();
    assert!(
        saved.plugin_state_capture_incomplete,
        "an empty FIFO does not acknowledge overflow"
    );
    assert_eq!(
        service.project().tracks()[0].chain()[0]
            .state_ref()
            .cloned(),
        old_ref
    );
    assert_eq!(
        service.project().tracks()[0].chain()[0].params()["low_gain_db"],
        9.0
    );
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert_restored_low_gain(loaded.project(), dir.path(), 9.0);
    let autosaved = service
        .autosave_project_status(dir.path(), "overflow-recovery", 1, 2)
        .unwrap();
    assert!(autosaved.plugin_state_capture_incomplete);
    let recovered = float_persist::latest_valid_autosave(dir.path()).unwrap();
    assert_restored_low_gain(recovered.loaded.project(), dir.path(), 9.0);
    rt.process(&mut [0.0; 2048]);
    assert!(service.runtime.event_sender().is_empty());
    let saved = service
        .save_project(dir.path(), "overflow-consumed")
        .unwrap();
    assert!(!saved.plugin_state_capture_incomplete);
    assert!(service.project().tracks()[0].chain()[0].params().is_empty());
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert_restored_low_gain(loaded.project(), dir.path(), 12.0);
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    service.undo(&policy, true).unwrap();
    assert_eq!(vendor_param(&service, iid(10), "low_gain_db"), -3.0);
    service.redo(&policy, true).unwrap();
    assert_eq!(vendor_param(&service, iid(10), "low_gain_db"), 9.0);
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
#[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
fn clap_consumed_save_is_authoritative_and_preserves_mix_undo_redo() {
    let (mut service, dir, mut rt) = fixture_with_vendor_value(-3.0);
    service.save_project(dir.path(), "base").unwrap();
    let other_ref = service.project().tracks()[0].chain()[1]
        .state_ref()
        .cloned();
    service
        .apply_batch(
            Batch::new(
                "Knob and mix",
                vec![
                    param(iid(10), "low_gain_db", 9.0),
                    Command::SetTrackParam(float_core::SetTrackParam {
                        track: tid(2),
                        value: float_core::TrackParam::Volume(float_core::Db::new(-6.0).unwrap()),
                    }),
                ],
            ),
            context(),
        )
        .unwrap();
    rt.process(&mut [0.0; 128]);
    let saved = service.save_project(dir.path(), "consumed").unwrap();
    assert!(!saved.plugin_state_capture_incomplete);
    assert!(!saved.plugin_state_capture_deferred);
    assert!(service.project().tracks()[0].chain()[0].params().is_empty());
    assert_eq!(
        service.project().tracks()[0].chain()[1]
            .state_ref()
            .cloned(),
        other_ref
    );
    assert_eq!(service.bus.history().len(), 1);
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert_restored_low_gain(loaded.project(), dir.path(), 9.0);
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    for (redo, value, volume) in [(false, -3.0, 0.0), (true, 9.0, -6.0)] {
        if redo {
            service.redo(&policy, true).unwrap();
        } else {
            service.undo(&policy, true).unwrap();
        }
        assert_eq!(vendor_param(&service, iid(10), "low_gain_db"), value);
        assert_eq!(
            service.project().tracks()[1].volume(),
            float_core::Db::new(volume).unwrap()
        );
        assert_eq!(
            service.project().tracks()[0].chain()[1]
                .state_ref()
                .cloned(),
            other_ref
        );
    }
    drop(rt);
    service.shutdown().unwrap();
}

fn async_clap_pending_capture(autosave: bool) {
    let (mut service, dir, mut rt) = fixture_with_vendor_value(-3.0);
    service
        .apply_batch(
            Batch::new(
                "Sandbox alongside CLAP",
                vec![Command::InsertEffect(float_core::InsertEffect {
                    track: tid(2),
                    instance: iid(12),
                    plugin_id: "vst3:dev.floatdaw.sandbox-gain-test".into(),
                    at: 0,
                })],
            ),
            context(),
        )
        .unwrap();
    let targets = service.runtime.sandbox_capture_targets(service.project());
    assert_eq!(
        targets.len(),
        1,
        "requires the real sandbox host; no degraded false pass"
    );
    let (entered, started) = mpsc::sync_channel(1);
    let (release, blocked) = mpsc::sync_channel(1);
    service.capture_job_override = Some(Box::new(move || {
        entered.send(()).unwrap();
        blocked.recv().unwrap();
        // Only the barrier is test controlled: acquire actual sandbox vendor state.
        crate::plugin_capture::capture_sandbox_targets(
            &targets,
            &std::sync::atomic::AtomicBool::new(false),
        )
    }));
    let mut worker = crate::plugin_capture::PluginCaptureWorker::spawn().unwrap();
    let mut pending = None;
    let (save_tx, save_rx) = mpsc::sync_channel(1);
    let (auto_tx, auto_rx) = mpsc::sync_channel(1);
    let intent = if autosave {
        PendingSaveIntent::Autosave {
            project_dir: dir.path().to_owned(),
            base_manifest_hash: None,
            app_version: "async-pending".into(),
            sequence: 1,
            max_generations: 2,
            response: auto_tx,
        }
    } else {
        PendingSaveIntent::Save {
            project_dir: dir.path().to_owned(),
            app_version: "async-pending".into(),
            context: None,
            expected_revision: None,
            response: save_tx,
        }
    };
    dispatch_plugin_capture(&mut service, &mut worker, &mut pending, intent);
    started.recv_timeout(Duration::from_secs(2)).unwrap();
    // Commit while the real sandbox worker is blocked, with no audio callback.
    service
        .apply_batch(
            Batch::new(
                "Concurrent stopped knob",
                vec![param(iid(10), "low_gain_db", 9.0)],
            ),
            context(),
        )
        .unwrap();
    let before = service.bus.clone();
    release.send(()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let result = loop {
        if let Some(result) = worker.poll() {
            break result;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "real sandbox capture timed out"
        );
        std::thread::yield_now();
    };
    assert!(
        result
            .as_ref()
            .unwrap()
            .states
            .iter()
            .any(|(id, _)| *id == iid(12))
    );
    finish_plugin_capture(&mut service, pending.take().unwrap(), result);
    if autosave {
        let saved = auto_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        let recovered = float_persist::latest_valid_autosave(dir.path()).unwrap();
        assert_restored_low_gain(recovered.loaded.project(), dir.path(), 9.0);
        assert!(saved.plugin_state_capture_incomplete);
        assert!(
            recovered.loaded.project().tracks()[1].chain()[0]
                .state_ref()
                .is_some()
        );
        assert_eq!(service.bus, before);
    } else {
        let saved = save_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        let loaded = float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap();
        assert_restored_low_gain(loaded.project(), dir.path(), 9.0);
        assert!(saved.plugin_state_capture_incomplete);
        assert!(
            !saved
                .plugin_state_capture_failed_instances
                .contains(&iid(12))
        );
        // Successful sandbox capture may rebase its own state references in
        // snapshots, but must retain the user's commands and their Undo order.
        assert_eq!(
            service
                .bus
                .history()
                .iter()
                .map(|entry| (entry.id(), entry.forward_commands()))
                .collect::<Vec<_>>(),
            before
                .history()
                .iter()
                .map(|entry| (entry.id(), entry.forward_commands()))
                .collect::<Vec<_>>()
        );
        assert_eq!(service.bus.history_cursor(), before.history_cursor());
    }
    assert!(!service.transport().plugin_state_capture_active());
    assert!(worker.shutdown());
    rt.process(&mut [0.0; 128]);
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    service.undo(&policy, true).unwrap();
    assert_eq!(vendor_param(&service, iid(10), "low_gain_db"), -3.0);
    service.redo(&policy, true).unwrap();
    assert_eq!(vendor_param(&service, iid(10), "low_gain_db"), 9.0);
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
#[ignore = "requires real self CLAP and float-plugin-host"]
fn clap_save_async_completion_preserves_pending_parameter() {
    async_clap_pending_capture(false);
}

#[test]
#[ignore = "requires real self CLAP and float-plugin-host"]
fn clap_autosave_async_completion_preserves_pending_parameter() {
    async_clap_pending_capture(true);
}
