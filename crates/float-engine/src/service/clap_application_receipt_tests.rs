// G4: real Service -> FIFO -> retained self-CLAP application -> durable save.
fn g4_capacity_service() -> (EngineServiceThread, tempfile::TempDir, RtProcessor) {
    let dir = tempfile::tempdir().unwrap();
    let meta = ProjectMeta::new(
        float_persist::SCHEMA_VERSION,
        ProjectId::from_uuid(uuid::Uuid::new_v4()),
        48_000,
        float_core::TempoMap::constant(48_000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let effects = [(10, "dev.floatdaw.self-eq"), (11, "dev.floatdaw.self-comp")]
        .into_iter()
        .map(|(n, id)| {
            let mut effect = EffectInstance::new(
                iid(n),
                PluginId {
                    backend: PluginBackendKind::Clap,
                    id: id.into(),
                },
                format!("slot-{n}"),
                0,
            );
            if n == 10 {
                effect.set_param("low_gain_db".into(), -3.0);
                effect.set_param("mid_gain_db".into(), -2.0);
            }
            effect
        })
        .collect();
    let project = Project::new(
        meta,
        vec![
            Track::from_parts(
                tid(1),
                TrackKind::Audio,
                "CLAP",
                vec![],
                effects,
                vec![],
                TrackMixState::default(),
            ),
            Track::new(tid(2), TrackKind::Audio, "Other"),
        ],
        MixerState::default(),
        vec![],
    )
    .unwrap();
    let engine = EngineService::new_with_project_dir(
        CommandBus::new(project),
        PlaybackMedia::new(),
        8192,
        dir.path(),
    )
    .unwrap();
    let (service, mut rt) = EngineServiceThread::spawn(engine).unwrap();
    for (instance, value) in [(iid(10), -3.0), (iid(11), -27.0)] {
        service
            .send_event(
                64,
                BlockEvent {
                    sample_offset: 0,
                    event: RtEvent::SetPluginParam {
                        instance,
                        parameter: RtPluginParameter::ClapParamId(0),
                        value,
                        write: AutomationWrite::Commit,
                    },
                },
            )
            .unwrap();
    }
    service.transport().play();
    rt.process(&mut [0.0; 128]);
    service.transport().stop();
    rt.process(&mut [0.0; 128]);
    let live: HashMap<_, _> = rt.g4_hosted_vendor_states_for_test().into_iter().collect();
    assert_eq!(
        live.len(),
        2,
        "real same-WT self-CLAP required; no degraded pass"
    );
    let a: serde_json::Value = serde_json::from_slice(&live[&iid(10)]).unwrap();
    let b: serde_json::Value = serde_json::from_slice(&live[&iid(11)]).unwrap();
    assert_eq!(a["low_gain_db"], -3.0);
    assert_eq!(b["threshold_db"], -27.0);
    (service, dir, rt)
}

fn g4_capacity_application_receipt(autosave: bool) {
    let (service, dir, mut rt) = g4_capacity_service();
    let base = service.save_project(dir.path(), "g4-base").unwrap();
    assert!(!base.plugin_state_capture_incomplete);
    let base_project = service.snapshot().unwrap().project().clone();
    let old_a = base_project.tracks()[0].chain()[0].clone();
    let old_b = base_project.tracks()[0].chain()[1].clone();
    let old_a_blob =
        float_persist::load_plugin_state(dir.path(), old_a.state_ref().unwrap()).unwrap();
    let old_b_blob =
        float_persist::load_plugin_state(dir.path(), old_b.state_ref().unwrap()).unwrap();
    for _ in 0..4096 {
        service
            .send_event(
                64,
                BlockEvent {
                    sample_offset: 0,
                    event: RtEvent::SetPluginParam {
                        instance: iid(10),
                        parameter: RtPluginParameter::ClapParamId(0),
                        value: 0.0,
                        write: AutomationWrite::Commit,
                    },
                },
            )
            .unwrap();
    }
    service
        .apply_batch(
            Batch::new(
                "G4 final committed knob",
                vec![param(iid(10), "low_gain_db", 6.0)],
            ),
            context(),
        )
        .unwrap();

    let save_pending = |sequence| -> (bool, Project) {
        if autosave {
            let saved = service
                .autosave_project_status(dir.path(), "g4-pending", sequence, 3)
                .unwrap();
            let recovered = float_persist::latest_valid_autosave(dir.path()).unwrap();
            (
                saved.plugin_state_capture_incomplete,
                recovered.loaded.project().clone(),
            )
        } else {
            let saved = service.save_project(dir.path(), "g4-pending").unwrap();
            let loaded = float_persist::load_project(dir.path())
                .into_loaded()
                .unwrap();
            (
                saved.plugin_state_capture_incomplete,
                loaded.project().clone(),
            )
        }
    };
    let assert_pending = |incomplete: bool, saved: &Project, phase: &str| {
        // This is the first post-callback regression assertion. FIFO consumption
        // alone must not authorize replacing the old blob or clearing +6.
        assert!(
            incomplete,
            "{phase}: rejected last CLAP commit still needs application"
        );
        let a = &saved.tracks()[0].chain()[0];
        assert_eq!(
            a.state_ref(),
            old_a.state_ref(),
            "{phase}: retain old A blob"
        );
        assert_eq!(
            a.params().get("low_gain_db"),
            Some(&6.0),
            "{phase}: retain +6 override"
        );
        assert_eq!(
            float_persist::load_plugin_state(dir.path(), a.state_ref().unwrap(),).unwrap(),
            old_a_blob
        );
        let b = &saved.tracks()[0].chain()[1];
        assert_eq!(b, &old_b, "{phase}: preserve all B state and overrides");
        assert_eq!(
            float_persist::load_plugin_state(dir.path(), b.state_ref().unwrap(),).unwrap(),
            old_b_blob
        );
    };
    let (incomplete, saved) = save_pending(1);
    assert_pending(incomplete, &saved, "before callback");
    // Exactly one actual 64-frame callback overfills the 4096-event CLAP
    // staging capacity. Vendor A reaches 0, so +6 is not required yet.
    service.transport().play();
    rt.process(&mut [0.0; 128]);
    service.transport().stop();
    let (incomplete, saved) = save_pending(2);
    // Do not use a pending-filtered capture to observe the rejected member.
    assert!(
        incomplete,
        "after first callback: FIFO empty is not a CLAP application receipt"
    );
    assert_pending(incomplete, &saved, "after first callback");
    let live: HashMap<_, _> = rt.g4_hosted_vendor_states_for_test().into_iter().collect();
    let a: serde_json::Value = serde_json::from_slice(&live[&iid(10)]).unwrap();
    assert_eq!(
        a["low_gain_db"], 0.0,
        "only the accepted first 4096 members applied"
    );

    // A later real callback must retry the retained final commit, without a new
    // UI command or a replacement graph. Only actual application permits Save.
    service.transport().play();
    rt.process(&mut [0.0; 128]);
    service.transport().stop();
    let live: HashMap<_, _> = rt.g4_hosted_vendor_states_for_test().into_iter().collect();
    let a: serde_json::Value = serde_json::from_slice(&live[&iid(10)]).unwrap();
    assert_eq!(
        a["low_gain_db"], 6.0,
        "retry callback must apply final commit"
    );
    assert_eq!(live[&iid(11)], old_b_blob);
    let saved = service
        .save_project(dir.path(), "g4-authoritative")
        .unwrap();
    assert!(!saved.plugin_state_capture_incomplete);
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert!(loaded.project().tracks()[0].chain()[0].params().is_empty());
    assert_eq!(&loaded.project().tracks()[0].chain()[1], &old_b);
    drop(rt);
    service.shutdown().unwrap();
    assert_restored_low_gain(loaded.project(), dir.path(), 6.0);
    let graph = GraphCompiler::with_project_dir(dir.path())
        .compile(loaded.project(), &PlaybackMedia::new(), 100)
        .unwrap();
    let restored: HashMap<_, _> = graph
        .capture_external_plugin_states()
        .states
        .into_iter()
        .collect();
    assert_eq!(restored[&iid(11)], old_b_blob, "durable reload retains B");
}

#[test]
#[ignore = "requires real same-WT float-self-clap; coordinator runs --ignored"]
fn g4_clap_capacity_manual_save_requires_actual_application_receipt() {
    g4_capacity_application_receipt(false);
}

#[test]
#[ignore = "requires real same-WT float-self-clap; coordinator runs --ignored"]
fn g4_clap_capacity_autosave_requires_actual_application_receipt() {
    g4_capacity_application_receipt(true);
}

// Service cases: real CommandBus edits and real callback member failures.
#[cfg(feature = "test-clap-lifecycle")]
fn g4_three_member_service() -> (EngineService, tempfile::TempDir, RtProcessor) {
    let path = std::env::var_os("FLOAT_SELF_CLAP_PATH")
        .expect("requires explicit same-WT FLOAT_SELF_CLAP_PATH");
    assert!(Path::new(&path).is_file());
    let dir = tempfile::tempdir().unwrap();
    let meta = ProjectMeta::new(
        float_persist::SCHEMA_VERSION,
        ProjectId::from_uuid(uuid::Uuid::new_v4()),
        48_000,
        float_core::TempoMap::constant(48_000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let effects = [
        "dev.floatdaw.self-eq",
        "dev.floatdaw.self-comp",
        "dev.floatdaw.self-eq",
    ]
    .into_iter()
    .enumerate()
    .map(|(index, id)| {
        EffectInstance::new(
            iid(10 + index as u128),
            PluginId {
                backend: PluginBackendKind::Clap,
                id: id.into(),
            },
            format!("G4 member {index}"),
            0,
        )
    })
    .collect::<Vec<_>>();
    let project = Project::new(
        meta,
        vec![Track::from_parts(
            tid(1),
            TrackKind::Audio,
            "G4 real chain",
            vec![],
            effects,
            vec![],
            TrackMixState::default(),
        )],
        MixerState::default(),
        vec![],
    )
    .unwrap();
    let mut service = EngineService::new_with_project_dir(
        CommandBus::new(project),
        PlaybackMedia::new(),
        64,
        dir.path(),
    )
    .unwrap();
    let mut rt = service.take_rt_processor().unwrap();
    service
        .apply_batch(
            Batch::new(
                "G4 seed all members",
                vec![
                    param(iid(10), "low_gain_db", -3.0),
                    param(iid(11), "threshold_db", -18.0),
                    param(iid(12), "low_gain_db", -9.0),
                ],
            ),
            context(),
        )
        .unwrap();
    service.transport().play();
    rt.process(&mut [0.0; 128]);
    service.transport().stop();
    let live = rt.g4_hosted_vendor_states_for_test();
    assert_eq!(live.len(), 3, "requires three real self-CLAP members");
    for ((id, bytes), expected) in live.iter().zip([-3.0, -18.0, -9.0]) {
        let state: serde_json::Value = serde_json::from_slice(bytes).unwrap();
        let key = if *id == iid(11) {
            "threshold_db"
        } else {
            "low_gain_db"
        };
        assert_eq!(state[key], expected);
    }
    assert!(
        !service
            .save_project(dir.path(), "g4-three-base")
            .unwrap()
            .plugin_state_capture_incomplete
    );
    assert!(
        service.project().tracks()[0]
            .chain()
            .iter()
            .all(|e| e.params().is_empty())
    );
    (service, dir, rt)
}

#[cfg(feature = "test-clap-lifecycle")]
fn g4_service_member_receipts(failed_member: usize) {
    let (mut service, dir, mut rt) = g4_three_member_service();
    let base = service.project().tracks()[0].chain().to_vec();
    let blobs = base
        .iter()
        .map(|effect| {
            float_persist::load_plugin_state(dir.path(), effect.state_ref().unwrap()).unwrap()
        })
        .collect::<Vec<_>>();
    assert!(rt.g4_set_hosted_member_started_for_test(iid(10 + failed_member as u128), false));
    let commands = if failed_member == 0 {
        vec![param(iid(11), "threshold_db", -9.0)]
    } else {
        vec![
            param(iid(10), "low_gain_db", 6.0),
            param(iid(11), "threshold_db", -9.0),
            param(iid(12), "low_gain_db", 3.0),
        ]
    };
    service
        .apply_batch(
            Batch::new("G4 accepted but not processed", commands),
            context(),
        )
        .unwrap();
    service.transport().play();
    rt.process(&mut [0.0; 128]);
    service.transport().stop();
    // No synthetic rejection or receipt: a stopped real member causes process failure.
    let saved = service
        .save_project(dir.path(), "g4-three-pending")
        .unwrap();
    let pending = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    let chain = pending.project().tracks()[0].chain();
    assert_eq!(
        chain[1].state_ref(),
        base[1].state_ref(),
        "uncalled/failed B keeps old blob"
    );
    assert_eq!(
        chain[1].params().get("threshold_db"),
        Some(&-9.0),
        "accepted B event has no real member process success yet"
    );
    assert!(saved.plugin_state_capture_incomplete);
    assert!(
        saved
            .plugin_state_capture_failed_instances
            .contains(&iid(11))
    );
    assert_eq!(
        float_persist::load_plugin_state(dir.path(), chain[1].state_ref().unwrap()).unwrap(),
        blobs[1]
    );
    if failed_member == 0 {
        assert_eq!(chain[2], base[2], "untouched C remains complete");
        assert!(
            !saved
                .plugin_state_capture_failed_instances
                .contains(&iid(12))
        );
        assert_eq!(
            float_persist::load_plugin_state(dir.path(), chain[2].state_ref().unwrap()).unwrap(),
            blobs[2]
        );
    } else {
        assert!(
            !saved
                .plugin_state_capture_failed_instances
                .contains(&iid(10)),
            "A really succeeded before B failed"
        );
        assert!(
            chain[0].params().is_empty(),
            "A's successful receipt permits cleanup"
        );
        let a =
            float_persist::load_plugin_state(dir.path(), chain[0].state_ref().unwrap()).unwrap();
        let a: serde_json::Value = serde_json::from_slice(&a).unwrap();
        assert_eq!(a["low_gain_db"], 6.0);
        assert_eq!(chain[2].state_ref(), base[2].state_ref());
        assert_eq!(chain[2].params().get("low_gain_db"), Some(&3.0));
        assert!(
            saved
                .plugin_state_capture_failed_instances
                .contains(&iid(12))
        );
        assert_eq!(
            float_persist::load_plugin_state(dir.path(), chain[2].state_ref().unwrap()).unwrap(),
            blobs[2]
        );
    }
    assert!(rt.g4_set_hosted_member_started_for_test(iid(10 + failed_member as u128), true));
    service.transport().play();
    rt.process(&mut [0.0; 128]);
    service.transport().stop();
    let expected = if failed_member == 0 {
        [-3.0, -9.0, -9.0]
    } else {
        [6.0, -9.0, 3.0]
    };
    let live: HashMap<_, _> = rt.g4_hosted_vendor_states_for_test().into_iter().collect();
    for (index, value) in expected.into_iter().enumerate() {
        let state: serde_json::Value =
            serde_json::from_slice(&live[&iid(10 + index as u128)]).unwrap();
        assert_eq!(
            state[if index == 1 {
                "threshold_db"
            } else {
                "low_gain_db"
            }],
            value
        );
    }
    let saved = service
        .save_project(dir.path(), "g4-three-recovered")
        .unwrap();
    assert!(
        !saved.plugin_state_capture_incomplete,
        "healthy retry clears incompleteness"
    );
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert!(
        loaded.project().tracks()[0]
            .chain()
            .iter()
            .all(|e| e.params().is_empty())
    );
    drop(rt);
    service.shutdown().unwrap();
    let graph = GraphCompiler::with_project_dir(dir.path())
        .compile(loaded.project(), &PlaybackMedia::new(), 100)
        .unwrap();
    let restored: HashMap<_, _> = graph
        .capture_external_plugin_states()
        .states
        .into_iter()
        .collect();
    for index in 0..3 {
        assert_eq!(
            restored[&iid(10 + index)],
            live[&iid(10 + index)],
            "durable vendor reload"
        );
    }
}

#[cfg(feature = "test-clap-lifecycle")]
#[test]
#[ignore = "requires real same-WT FLOAT_SELF_CLAP_PATH and test-clap-lifecycle"]
fn g4_service_first_member_failure_keeps_uncalled_b_pending_and_c_complete() {
    g4_service_member_receipts(0);
}

#[cfg(feature = "test-clap-lifecycle")]
#[test]
#[ignore = "requires real same-WT FLOAT_SELF_CLAP_PATH and test-clap-lifecycle"]
fn g4_service_middle_member_failure_retires_only_successful_a() {
    g4_service_member_receipts(1);
}

// Direct adapter cases, separate from the Service acceptance cases above.
fn g4_direct_chain() -> float_clap_host_adapter::RetainedClapChain {
    use float_clap_host_adapter::{RetainedClapChain, RetainedClapSpec};
    let path = std::env::var_os("FLOAT_SELF_CLAP_PATH")
        .expect("requires explicit same-WT FLOAT_SELF_CLAP_PATH");
    assert!(Path::new(&path).is_file());
    let chain = RetainedClapChain::load(
        path,
        48_000,
        64,
        16,
        &[RetainedClapSpec {
            plugin_id: "dev.floatdaw.self-eq".into(),
            state: None,
            initial_parameters: vec![(0, -3.0)],
        }],
    )
    .unwrap();
    assert!(chain.start_processing());
    let seed: serde_json::Value = serde_json::from_slice(&chain.save_state(0).unwrap()).unwrap();
    assert_eq!(
        seed["low_gain_db"], -3.0,
        "requires real seeded self-EQ state"
    );
    chain
}

fn g4_direct_enqueue(chain: &float_clap_host_adapter::RetainedClapChain, offset: u32) {
    assert!(
        chain.push_parameter_event(
            0,
            float_clap_host_adapter::RetainedParameterEvent {
                sample_offset: offset,
                parameter_id: 0,
                value: 6.0,
            }
        ),
        "known self-EQ parameter 0 must be accepted"
    );
}

fn g4_direct_assert_six(chain: &float_clap_host_adapter::RetainedClapChain) {
    let state: serde_json::Value = serde_json::from_slice(&chain.save_state(0).unwrap()).unwrap();
    assert_eq!(state["low_gain_db"], 6.0);
    chain.stop_processing();
}

#[cfg(feature = "test-clap-lifecycle")]
#[test]
#[ignore = "requires real same-WT FLOAT_SELF_CLAP_PATH and test-clap-lifecycle"]
fn g4_direct_failed_process_denies_save_before_retry() {
    let chain = g4_direct_chain();
    assert!(chain.begin_block(64));
    g4_direct_enqueue(&chain, 63);
    assert!(chain.test_set_member_started(0, false));
    assert!(chain.process_checked().is_err());
    assert!(
        chain.save_state(0).is_err(),
        "accepted but unapplied parameter fences vendor Save"
    );
    assert!(chain.begin_block(32));
    assert!(chain.test_set_member_started(0, true));
    assert!(chain.process_checked().is_ok());
    g4_direct_assert_six(&chain);
}

#[cfg(feature = "test-clap-lifecycle")]
#[test]
#[ignore = "requires real same-WT FLOAT_SELF_CLAP_PATH and test-clap-lifecycle"]
fn g4_direct_failed_parameter_survives_shorter_begin() {
    let chain = g4_direct_chain();
    assert!(chain.begin_block(64));
    g4_direct_enqueue(&chain, 63);
    assert!(chain.test_set_member_started(0, false));
    assert!(chain.process_checked().is_err());
    assert!(chain.begin_block(32));
    assert!(chain.test_set_member_started(0, true));
    assert!(chain.process_checked().is_ok());
    // Retried offset63 is expired and must apply at offset0 of this 32-frame block.
    g4_direct_assert_six(&chain);
}

#[cfg(feature = "test-clap-lifecycle")]
#[test]
#[ignore = "requires real same-WT FLOAT_SELF_CLAP_PATH and test-clap-lifecycle"]
fn g4_direct_zero_frame_process_cannot_discharge_pending_parameter() {
    let chain = g4_direct_chain();
    assert!(chain.begin_block(64));
    g4_direct_enqueue(&chain, 63);
    assert!(chain.test_set_member_started(0, false));
    assert!(chain.process_checked().is_err());
    assert!(chain.test_set_member_started(0, true));
    assert!(chain.begin_block(0));
    assert!(
        chain.process_checked().is_err(),
        "zero frames cannot produce an application receipt"
    );
    assert!(
        chain.save_state(0).is_err(),
        "zero-frame begin/process keeps pending Save fenced"
    );
    assert!(chain.begin_block(32));
    assert!(chain.process_checked().is_ok());
    g4_direct_assert_six(&chain);
}

#[test]
#[ignore = "requires real same-WT FLOAT_SELF_CLAP_PATH"]
fn g4_direct_invalid_begin_cannot_process_previous_block() {
    let chain = g4_direct_chain();
    assert!(chain.begin_block(64));
    g4_direct_enqueue(&chain, 63);
    for frame in 0..64 {
        assert!(chain.set_input_frame(frame, 0.125, -0.25));
    }
    assert!(!chain.begin_block(65));
    assert!(
        chain.process_checked().is_err(),
        "failed begin must invalidate stale previous audio/events"
    );
    assert!(
        chain.save_state(0).is_err(),
        "invalid begin does not retire pending parameter"
    );
    assert!(chain.begin_block(32));
    assert!(chain.process_checked().is_ok());
    g4_direct_assert_six(&chain);
}

#[test]
#[ignore = "requires real same-WT FLOAT_SELF_CLAP_PATH"]
fn g4_direct_known_control_before_first_begin_is_retained() {
    let chain = g4_direct_chain();
    g4_direct_enqueue(&chain, 0);
    assert!(
        chain.save_state(0).is_err(),
        "pre-begin accepted control remains pending"
    );
    assert!(chain.begin_block(32));
    assert!(chain.process_checked().is_ok());
    g4_direct_assert_six(&chain);
}

// Runtime cases use the actual PlaybackRuntime owner and its physical callbacks.
#[cfg(feature = "test-clap-lifecycle")]
fn g4_busy_callback_retry_case(overflow: bool, newer_offset: Option<u32>) -> [f32; 64] {
    let mut points = vec![(0, "low_gain_db", 6.0)];
    if let Some(offset) = newer_offset {
        points.push((offset as usize, "low_gain_db", -9.0));
    }
    let mut reference = g5_independent_eq_seed();
    let mut expected_warm = [0.0; 128];
    let mut expected_retry = [0.0; 64];
    g5_independent_eq_direct(&mut reference, 0, &[], &mut expected_warm);
    // Busy never enters the native DSP: source[64,128) must not advance it.
    g5_independent_eq_direct(&mut reference, 128, &points, &mut expected_retry);

    let mut fresh = g5_independent_eq_seed();
    let mut negative = [0.0; 64];
    g5_independent_eq_direct(&mut fresh, 128, &points, &mut negative);
    g5_independent_eq_assert_negative(&expected_retry, &negative, "Busy fresh state");
    let mut wrong_source = g5_independent_eq_seed();
    let mut scratch = [0.0; 128];
    g5_independent_eq_direct(&mut wrong_source, 0, &[], &mut scratch);
    g5_independent_eq_direct(&mut wrong_source, 64, &points, &mut negative);
    g5_independent_eq_assert_negative(&expected_retry, &negative, "Busy wrong source");
    g5_independent_eq_assert_negative(
        &expected_retry,
        &expected_warm[64..],
        "Busy repeated old successful block tail",
    );
    let mut advanced_busy = g5_independent_eq_seed();
    g5_independent_eq_direct(&mut advanced_busy, 0, &[], &mut scratch);
    g5_independent_eq_direct(&mut advanced_busy, 64, &[], &mut scratch);
    g5_independent_eq_direct(&mut advanced_busy, 128, &points, &mut negative);
    g5_independent_eq_assert_negative(&expected_retry, &negative, "Busy incorrectly advanced DSP");

    // Exactly one actual runtime; it supplies no expected audio or DSP state.
    let (mut runtime, mut rt) = g5_independent_eq_runtime_with_capacity(1);
    let control = runtime.transport();
    assert!(!control.loop_enabled());
    assert!(!control.is_metronome_enabled());
    let generation = runtime.graph_generation();
    let instance = iid(10);
    control.play();
    let mut warm = [0.0; 128];
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut warm));
    g5_independent_eq_assert_bits(&warm, &expected_warm, "Busy warm source[0,64)");
    control.stop();
    let seed: HashMap<_, _> = rt.g4_hosted_vendor_states_for_test().into_iter().collect();
    assert_eq!(seed.len(), 1, "one real seeded self-EQ");
    let state: serde_json::Value = serde_json::from_slice(&seed[&instance]).unwrap();
    for (name, value) in G5_INDEPENDENT_EQ_SEED {
        assert_eq!(state[name], value, "requires real seeded self-EQ {name}");
    }
    if overflow {
        runtime
            .event_sender()
            .send(
                64,
                BlockEvent {
                    sample_offset: 0,
                    event: RtEvent::SetParam {
                        track: tid(1),
                        parameter: crate::RtTrackParameter::Pan,
                        value: 0.0,
                        write: None,
                    },
                },
            )
            .unwrap();
        assert_eq!(runtime.event_sender().available_slots(), 0);
    }
    runtime
        .event_sender()
        .send(
            64,
            BlockEvent {
                sample_offset: 63,
                event: RtEvent::SetPluginParam {
                    instance,
                    parameter: RtPluginParameter::ClapParamId(0),
                    value: 6.0,
                    write: AutomationWrite::Commit,
                },
            },
        )
        .unwrap();
    assert!(rt.g4_set_hosted_chain_busy_for_test(instance, true));
    control.play();
    let mut busy = [f32::NAN; 128];
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut busy));
    g5_independent_eq_assert_bits(&busy, &[0.0; 128], "Busy both channels zero");
    control.stop();
    assert!(rt.g4_set_hosted_chain_busy_for_test(instance, false));
    let live: HashMap<_, _> = rt.g4_hosted_vendor_states_for_test().into_iter().collect();
    let state: serde_json::Value = serde_json::from_slice(&live[&instance]).unwrap();
    assert_eq!(
        state["low_gain_db"], -3.0,
        "Busy must not apply retained control"
    );
    assert_eq!(
        runtime.event_sender().available_slots(),
        usize::from(overflow)
    );
    if let Some(offset) = newer_offset {
        // finish_callback snapshots expired ownership. In particular the expired
        // overflow +6 must precede refilled FIFO -9 even when both are local0.
        runtime
            .event_sender()
            .send(
                32,
                BlockEvent {
                    sample_offset: offset,
                    event: RtEvent::SetPluginParam {
                        instance,
                        parameter: RtPluginParameter::ClapParamId(0),
                        value: -9.0,
                        write: AutomationWrite::Commit,
                    },
                },
            )
            .unwrap();
    }
    control.play();
    let mut output = [0.0; 64];
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
    g5_independent_eq_assert_bits(&output, &expected_retry, "Busy retry source[128,160)");
    control.stop();
    assert_eq!(
        runtime.graph_generation(),
        generation,
        "no graph publication"
    );
    assert_eq!(rt.active_generation_for_test(), Some(generation));
    let live: HashMap<_, _> = rt.g4_hosted_vendor_states_for_test().into_iter().collect();
    let state: serde_json::Value = serde_json::from_slice(&live[&instance]).unwrap();
    assert_eq!(
        state["low_gain_db"],
        if newer_offset.is_some() { -9.0 } else { 6.0 },
        "overflow={overflow}, newer_offset={newer_offset:?}: physical64 Busy then physical32 retry"
    );
    drop(rt);
    runtime.shutdown().unwrap();
    output
}

#[cfg(feature = "test-clap-lifecycle")]
fn g4_assert_busy_retry_audio(overflow: bool) {
    for newer_offset in [None, Some(31), Some(0)] {
        g4_busy_callback_retry_case(overflow, newer_offset);
    }
}

#[cfg(feature = "test-clap-lifecycle")]
#[test]
#[ignore = "requires real same-WT FLOAT_SELF_CLAP_PATH and test-clap-lifecycle"]
fn g4_runtime_busy_fifo_retries_expired_control_before_newer_control() {
    g4_assert_busy_retry_audio(false);
}

#[cfg(feature = "test-clap-lifecycle")]
#[test]
#[ignore = "requires real same-WT FLOAT_SELF_CLAP_PATH and test-clap-lifecycle"]
fn g4_runtime_busy_overflow_retries_expired_control_before_newer_control() {
    g4_assert_busy_retry_audio(true);
}

// G4 qualification additions. These strengthen the executed RED -> minfix
// cases above; they are not retroactive pristine-G3 behavioral RED evidence.
#[cfg(feature = "test-clap-lifecycle")]
fn g4_push_point(chain: &float_clap_host_adapter::RetainedClapChain, id: u32, value: f64) -> bool {
    chain.push_parameter_event(
        0,
        float_clap_host_adapter::RetainedParameterEvent {
            sample_offset: 0,
            parameter_id: id,
            value,
        },
    )
}

#[cfg(feature = "test-clap-lifecycle")]
type G4AbiEvent = (u64, u16, u32, Option<(u32, f64)>);

#[cfg(feature = "test-clap-lifecycle")]
fn g4_decode_native_abi(chain: &float_clap_host_adapter::RetainedClapChain) -> Vec<G4AbiEvent> {
    assert_eq!(
        std::mem::size_of::<usize>(),
        8,
        "this real-ABI fixture is 64-bit"
    );
    assert!(
        chain.test_abi_trace_complete(0),
        "bounded observer must not truncate evidence"
    );
    chain
        .test_abi_events(0)
        .into_iter()
        .map(|(call, bytes)| {
            // CLAP 1.x core header: size u32,time u32,space u16,type u16,flags u32.
            let time = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
            assert_eq!(u16::from_le_bytes(bytes[8..10].try_into().unwrap()), 0);
            let kind = u16::from_le_bytes(bytes[10..12].try_into().unwrap());
            let point = if kind == 5 {
                assert_eq!(bytes.len(), 56, "native clap_event_param_value on 64-bit");
                Some((
                    u32::from_le_bytes(bytes[16..20].try_into().unwrap()),
                    f64::from_le_bytes(bytes[48..56].try_into().unwrap()),
                ))
            } else {
                None
            };
            (call, kind, time, point)
        })
        .collect()
}

#[cfg(feature = "test-clap-lifecycle")]
#[test]
#[ignore = "requires actual same-WT selfCLAP; host-fault seam is not native plugin fault qualification"]
fn g4_host_fault_after_real_native_prefix_keeps_receipt_and_does_not_replay_midi() {
    use float_clap_host_adapter::{RetainedNoteEvent, RetainedParameterEvent};
    let chain = g4_direct_chain();
    assert!(chain.begin_block(64));
    for (offset, value) in [(0, 6.0), (63, -9.0)] {
        assert!(chain.push_parameter_event(
            0,
            RetainedParameterEvent {
                sample_offset: offset,
                parameter_id: 0,
                value
            }
        ));
    }
    for (offset, on) in [(0, true), (63, false)] {
        assert!(chain.push_note_event(
            0,
            RetainedNoteEvent {
                sample_offset: offset,
                channel: 0,
                key: 60,
                velocity: 100,
                note_on: on
            }
        ));
    }
    assert!(chain.test_reject_after_parameter_prefix(0, 1));
    assert!(chain.process_checked().is_err());
    assert_eq!(
        chain.test_native_process_calls(0),
        1,
        "actual native process ran before host rejection"
    );
    assert!(
        chain.save_state(0).is_err(),
        "partial native write is not a successful-member receipt"
    );
    assert!(chain.test_set_member_started(0, false));
    let partial: serde_json::Value =
        serde_json::from_slice(&chain.test_stopped_vendor_state(0).unwrap()).unwrap();
    assert_eq!(
        partial["low_gain_db"], 6.0,
        "real selfCLAP state partially changed; no rollback was fabricated"
    );
    assert!(chain.test_set_member_started(0, true));
    assert!(chain.begin_block(32));
    assert!(chain.process_checked().is_ok());
    let final_state: serde_json::Value =
        serde_json::from_slice(&chain.save_state(0).unwrap()).unwrap();
    assert_eq!(final_state["low_gain_db"], -9.0);
    assert_eq!(
        g4_decode_native_abi(&chain),
        vec![
            (0, 5, 0, Some((0, 6.0))),
            (0, 0, 0, None),
            (0, 1, 63, None),
            (1, 5, 0, Some((0, 6.0))),
            (1, 5, 0, Some((0, -9.0))),
        ],
        "old parameters retry in order at0; actual note-on/off ABI records are not replayed"
    );
    chain.stop_processing();
}

#[cfg(feature = "test-clap-lifecycle")]
#[test]
#[ignore = "requires actual same-WT selfCLAP and lifecycle ABI observer"]
fn g4_generated_full_loss_needs_later_same_parameter_successful_batch() {
    let chain = g4_direct_chain();
    assert!(chain.begin_block(64));
    for _ in 0..16 {
        assert!(g4_push_point(&chain, 0, 0.0));
    }
    assert!(
        !g4_push_point(&chain, 0, 6.0),
        "real native staging capacity is16 in this fixture"
    );
    assert!(chain.process_checked().is_ok());
    assert!(
        chain.save_state(0).is_err(),
        "older accepted batch cannot cover a later rejected generated point"
    );
    assert!(chain.begin_block(32));
    assert!(g4_push_point(&chain, 1, 3.0));
    assert!(chain.process_checked().is_ok());
    assert!(
        chain.save_state(0).is_err(),
        "another parameter is not this target's loss resolution"
    );
    assert!(chain.begin_block(32));
    assert!(g4_push_point(&chain, 0, 6.0));
    assert!(
        chain.save_state(0).is_err(),
        "later enqueue alone cannot clear loss"
    );
    assert!(chain.process_checked().is_ok());
    g4_direct_assert_six(&chain);
}

#[cfg(feature = "test-clap-lifecycle")]
#[test]
#[ignore = "requires actual same-WT selfCLAP"]
fn g4_known_invalid_value_is_param_local_and_has_healthy_recovery() {
    for bad in [f64::NAN, f64::INFINITY, 1_000_000.0] {
        let chain = g4_direct_chain();
        assert!(chain.begin_block(64));
        assert!(!g4_push_point(&chain, 0, bad));
        assert!(chain.process_checked().is_ok());
        assert!(chain.save_state(0).is_err());
        assert!(chain.begin_block(32));
        assert!(g4_push_point(&chain, 1, 3.0));
        assert!(chain.process_checked().is_ok());
        assert!(
            chain.save_state(0).is_err(),
            "different parameter success must not hide invalid target"
        );
        assert!(chain.begin_block(32));
        assert!(g4_push_point(&chain, 0, 6.0));
        assert!(chain.process_checked().is_ok());
        g4_direct_assert_six(&chain);
    }
}

// G5: uncertainty from a real, accepted unknown CLAP parameter must be
// recoverable by selecting that instance for public Service re-instantiation.
#[test]
#[ignore = "requires actual same-worktree selfCLAP; set FLOAT_SELF_CLAP_PATH to target/debug/float_self_clap and run --ignored"]
fn g5_selected_unknown_clap_recovers_from_durable_state() {
    let path = std::env::var_os("FLOAT_SELF_CLAP_PATH")
        .expect("set FLOAT_SELF_CLAP_PATH to this worktree's built float_self_clap");
    assert!(Path::new(&path).is_file(), "selfCLAP fixture must exist");

    let (service, dir, mut rt) = g4_capacity_service();
    // The fixture queues controls at sample 64; its first 64-frame playing
    // callback ends before those controls. Apply them before the base Save.
    assert!(service.transport().play());
    rt.process(&mut [0.0; 128]);
    service.transport().stop();
    rt.process(&mut [0.0; 128]);
    let base = service.save_project(dir.path(), "g5-base").unwrap();
    assert!(!base.plugin_state_capture_incomplete);
    let base_project = service.snapshot().unwrap().project().clone();
    let old_a = base_project.tracks()[0].chain()[0].clone();
    let old_b = base_project.tracks()[0].chain()[1].clone();
    let old_a_blob =
        float_persist::load_plugin_state(dir.path(), old_a.state_ref().unwrap()).unwrap();
    let old_b_blob =
        float_persist::load_plugin_state(dir.path(), old_b.state_ref().unwrap()).unwrap();

    service
        .apply_batch(
            Batch::new(
                "G5 committed display override",
                vec![param(iid(10), "low_gain_db", 6.0)],
            ),
            context(),
        )
        .unwrap();
    service
        .send_event(
            64,
            BlockEvent {
                sample_offset: 0,
                event: RtEvent::SetPluginParam {
                    instance: iid(10),
                    parameter: RtPluginParameter::ClapParamId(999),
                    value: 2.5,
                    write: AutomationWrite::Commit,
                },
            },
        )
        .unwrap();
    service.transport().play();
    rt.process(&mut [0.0; 128]);
    service.transport().stop();
    rt.process(&mut [0.0; 128]);

    let assert_incomplete_durable = |project: &Project, incomplete: bool, phase: &str| {
        assert!(incomplete, "{phase}: unknown ID keeps selected A uncertain");
        let a = &project.tracks()[0].chain()[0];
        assert_eq!(
            a.state_ref(),
            old_a.state_ref(),
            "{phase}: retain A's prior blob"
        );
        assert_eq!(
            a.params().get("low_gain_db"),
            Some(&6.0),
            "{phase}: retain committed +6"
        );
        assert_eq!(
            float_persist::load_plugin_state(dir.path(), a.state_ref().unwrap()).unwrap(),
            old_a_blob
        );
        let b = &project.tracks()[0].chain()[1];
        assert_eq!(
            b, &old_b,
            "{phase}: preserve healthy B identity and override state"
        );
        assert_eq!(
            float_persist::load_plugin_state(dir.path(), b.state_ref().unwrap()).unwrap(),
            old_b_blob
        );
    };
    let manual = service
        .save_project(dir.path(), "g5-unknown-manual")
        .unwrap();
    let manual_loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert_incomplete_durable(
        manual_loaded.project(),
        manual.plugin_state_capture_incomplete,
        "manual save",
    );
    let autosave = service
        .autosave_project_status(dir.path(), "g5-unknown-auto", 1, 3)
        .unwrap();
    let autosaved = float_persist::latest_valid_autosave(dir.path()).unwrap();
    assert_incomplete_durable(
        autosaved.loaded.project(),
        autosave.plugin_state_capture_incomplete,
        "autosave",
    );

    // A successful callback for a known member cannot account for the rejected unknown ID.
    service
        .send_event(
            64,
            BlockEvent {
                sample_offset: 0,
                event: RtEvent::SetPluginParam {
                    instance: iid(10),
                    parameter: RtPluginParameter::ClapParamId(0),
                    value: 6.0,
                    write: AutomationWrite::Commit,
                },
            },
        )
        .unwrap();
    service.transport().play();
    rt.process(&mut [0.0; 128]);
    service.transport().stop();
    rt.process(&mut [0.0; 128]);
    let still_uncertain = service
        .save_project(dir.path(), "g5-known-id-still-uncertain")
        .unwrap();
    let still_uncertain_project = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert_incomplete_durable(
        still_uncertain_project.project(),
        still_uncertain.plugin_state_capture_incomplete,
        "known-ID callback",
    );

    let generation = service.snapshot().unwrap().graph_generation();
    service
        .reinstantiate_plugin(Some(iid(10)))
        .expect("selected reinstantiate must recover from the durable old blob and +6 override");
    let replacement_generation = service.snapshot().unwrap().graph_generation();
    assert!(
        replacement_generation > generation,
        "selected instance graph must be republished"
    );
    service.transport().play();
    rt.process(&mut [0.0; 128]);
    service.transport().stop();
    rt.process(&mut [0.0; 128]);

    let complete = service.save_project(dir.path(), "g5-recovered").unwrap();
    assert!(
        !complete.plugin_state_capture_incomplete,
        "post-rebuild callback establishes capture receipt"
    );
    let recovered = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    let recovered_chain = recovered.project().tracks()[0].chain();
    assert!(
        recovered_chain[0].params().is_empty(),
        "successful capture retires the display override"
    );
    assert_eq!(
        recovered_chain[1], old_b,
        "recovery leaves sibling B unchanged"
    );
    let a_state: serde_json::Value = serde_json::from_slice(
        &float_persist::load_plugin_state(dir.path(), recovered_chain[0].state_ref().unwrap())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        a_state["low_gain_db"], 6.0,
        "durable selected recovery persists +6 vendor state"
    );
    assert_eq!(
        float_persist::load_plugin_state(dir.path(), recovered_chain[1].state_ref().unwrap())
            .unwrap(),
        old_b_blob
    );

    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
    service.undo(policy, false).unwrap();
    assert_eq!(
        service.snapshot().unwrap().project().tracks()[0].chain()[0]
            .params()
            .get("low_gain_db"),
        None,
        "Undo crosses the committed +6 edit to the captured base state"
    );
    service
        .redo(
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
            false,
        )
        .unwrap();
    assert_eq!(
        service.snapshot().unwrap().project().tracks()[0].chain()[0]
            .params()
            .get("low_gain_db"),
        Some(&6.0),
        "Redo restores the committed +6 edit"
    );
    drop(rt);
    service.shutdown().unwrap();
}

// G5 strengthening uses public Service operations and private durable fixtures.
fn g5_callback(service: &EngineServiceThread, rt: &mut RtProcessor) {
    assert!(service.transport().play());
    // Two callbacks also cover the fixture's initial sample-64 receiver events.
    rt.process(&mut [0.0; 128]);
    rt.process(&mut [0.0; 128]);
    service.transport().stop();
    rt.process(&mut [0.0; 128]);
}

fn g5_raw(service: &EngineServiceThread, instance: InstanceId, parameter_id: u32, value: f64) {
    service
        .send_event(
            64,
            BlockEvent {
                sample_offset: 0,
                event: RtEvent::SetPluginParam {
                    instance,
                    parameter: RtPluginParameter::ClapParamId(parameter_id),
                    value,
                    write: AutomationWrite::Commit,
                },
            },
        )
        .unwrap();
}

fn g5_vendor(project_dir: &Path, effect: &EffectInstance) -> serde_json::Value {
    serde_json::from_slice(
        &float_persist::load_plugin_state(project_dir, effect.state_ref().unwrap()).unwrap(),
    )
    .unwrap()
}

fn g5_identity_except_blob(effect: &EffectInstance) -> serde_json::Value {
    let mut value = serde_json::to_value(effect).unwrap();
    assert!(value.as_object_mut().unwrap().remove("state_ref").is_some());
    value
}

fn g5_assert_pair(project_dir: &Path, project: &Project, a_value: f64, b: &EffectInstance) {
    let chain = project.tracks()[0].chain();
    assert_eq!(g5_vendor(project_dir, &chain[0])["low_gain_db"], a_value);
    assert_eq!(
        &chain[1], b,
        "B identity, params, media and latest state ref survive"
    );
    assert_eq!(g5_vendor(project_dir, &chain[1])["threshold_db"], -15.0);
}

fn g5_assert_user_history(actual: &EngineSnapshot, expected: &EngineSnapshot) {
    assert_eq!(actual.history().len(), expected.history().len());
    for (actual, expected) in actual.history().iter().zip(expected.history()) {
        assert_eq!(
            actual.forward_commands(),
            expected.forward_commands(),
            "maintenance may rebase sibling snapshots but cannot add or alter user commands"
        );
    }
}

fn g5_assert_refused_unchanged(service: &EngineServiceThread, selected: Option<InstanceId>) {
    let before = service.snapshot().unwrap();
    assert!(
        matches!(
            service.reinstantiate_plugin(selected),
            Err(EngineServiceThreadError::Service(
                EngineServiceError::PluginStateCaptureRequired
            ))
        ),
        "recovery must refuse without replacing the graph"
    );
    assert_eq!(
        service.snapshot().unwrap(),
        before,
        "refusal preserves project, user history, revision, graph and health"
    );
}

#[test]
#[ignore = "requires actual same-worktree FLOAT_SELF_CLAP_PATH; run g5_ --ignored"]
fn g5_latest_sibling_rollback_reload_and_vendor_undo_redo() {
    let path =
        std::env::var_os("FLOAT_SELF_CLAP_PATH").expect("explicit same-WT selfCLAP required");
    assert!(Path::new(&path).is_file());
    let (service, dir, mut rt) = g4_capacity_service();
    g5_callback(&service, &mut rt);
    assert!(
        !service
            .save_project(dir.path(), "g5-strength-seed")
            .unwrap()
            .plugin_state_capture_incomplete
    );
    let seed = service.snapshot().unwrap();
    let old_a = seed.project().tracks()[0].chain()[0].clone();
    let old_b = seed.project().tracks()[0].chain()[1].clone();
    // Read the legitimate old bytes before any fault injection.
    let old_a_blob =
        float_persist::load_plugin_state(dir.path(), old_a.state_ref().unwrap()).unwrap();
    let old_b_blob =
        float_persist::load_plugin_state(dir.path(), old_b.state_ref().unwrap()).unwrap();
    assert_eq!(g5_vendor(dir.path(), &old_a)["low_gain_db"], -3.0);
    assert_eq!(g5_vendor(dir.path(), &old_b)["threshold_db"], -27.0);
    service
        .apply_batch(
            Batch::new("G5 strength +6", vec![param(iid(10), "low_gain_db", 6.0)]),
            context(),
        )
        .unwrap();
    let user_edit = service.snapshot().unwrap();
    assert_eq!(user_edit.history().len(), seed.history().len() + 1);
    g5_raw(&service, iid(10), 999, 2.5);
    g5_callback(&service, &mut rt);
    // COMPRESSOR_PARAMETERS permits -60..=0; self-comp maps threshold_db to ID 0.
    // This raw latest state is deliberately absent from the project model.
    assert!(
        !service.snapshot().unwrap().project().tracks()[0].chain()[1]
            .params()
            .contains_key("threshold_db")
    );
    g5_raw(&service, iid(11), 0, -15.0);
    g5_callback(&service, &mut rt);
    let before_save = service.snapshot().unwrap();
    assert_eq!(before_save.project().tracks()[0].chain()[1], old_b);
    let incomplete = service
        .save_project(dir.path(), "g5-strength-incomplete")
        .unwrap();
    assert!(incomplete.plugin_state_capture_incomplete);
    assert!(
        incomplete
            .plugin_state_capture_failed_instances
            .contains(&iid(10))
    );
    assert!(
        !incomplete
            .plugin_state_capture_failed_instances
            .contains(&iid(11))
    );
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    let latest_b = loaded.project().tracks()[0].chain()[1].clone();
    assert_eq!(
        g5_identity_except_blob(&latest_b),
        g5_identity_except_blob(&old_b)
    );
    assert_ne!(
        latest_b.state_ref(),
        old_b.state_ref(),
        "B must capture a genuinely newer blob"
    );
    let latest_b_blob =
        float_persist::load_plugin_state(dir.path(), latest_b.state_ref().unwrap()).unwrap();
    assert_ne!(latest_b_blob, old_b_blob);
    assert_eq!(g5_vendor(dir.path(), &latest_b)["threshold_db"], -15.0);
    let assert_incomplete = |project: &Project| {
        let a = &project.tracks()[0].chain()[0];
        assert_eq!(a.state_ref(), old_a.state_ref());
        assert_eq!(a.params().get("low_gain_db"), Some(&6.0));
        assert_eq!(
            float_persist::load_plugin_state(dir.path(), a.state_ref().unwrap()).unwrap(),
            old_a_blob
        );
        assert_eq!(&project.tracks()[0].chain()[1], &latest_b);
        assert_eq!(
            float_persist::load_plugin_state(dir.path(), latest_b.state_ref().unwrap()).unwrap(),
            latest_b_blob
        );
    };
    assert_incomplete(loaded.project());
    let maintained = service.snapshot().unwrap();
    g5_assert_user_history(&maintained, &user_edit);
    let audit = float_persist::read_history_log(dir.path());
    assert!(!audit.truncated);
    assert!(
        audit
            .records
            .iter()
            .any(|entry| entry.label == "Capture live plug-in state"
                && entry.revision > user_edit.revision().get()),
        "B capture has a maintenance audit record beyond the user edit"
    );
    assert!(
        maintained.revision().get() > user_edit.revision().get(),
        "new B blob advances the maintenance revision"
    );
    let auto = service
        .autosave_project_status(dir.path(), "g5-strength-incomplete-auto", 1, 3)
        .unwrap();
    assert!(auto.plugin_state_capture_incomplete);
    assert_incomplete(
        float_persist::latest_valid_autosave(dir.path())
            .unwrap()
            .loaded
            .project(),
    );

    // Neither unselected nor another selected member accounts for unknown A.
    g5_assert_refused_unchanged(&service, None);
    g5_assert_refused_unchanged(&service, Some(iid(11)));
    g5_assert_refused_unchanged(&service, Some(iid(999)));
    assert!(service.transport().play());
    g5_assert_refused_unchanged(&service, Some(iid(10)));
    service.transport().stop();
    rt.process(&mut [0.0; 128]);
    // A receiver event must survive a refused recovery and reach real native state.
    g5_raw(&service, iid(11), 0, -12.0);
    g5_assert_refused_unchanged(&service, Some(iid(10)));
    g5_callback(&service, &mut rt);
    let pending_saved = service
        .save_project(dir.path(), "g5-pending-survived")
        .unwrap();
    assert!(pending_saved.plugin_state_capture_incomplete);
    let pending_project = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert_eq!(
        g5_vendor(
            dir.path(),
            &pending_project.project().tracks()[0].chain()[1]
        )["threshold_db"],
        -12.0,
        "refusal did not discard the queued receiver control"
    );
    g5_raw(&service, iid(11), 0, -15.0);
    g5_callback(&service, &mut rt);
    g5_raw(&service, iid(10), 0, 6.0);
    g5_callback(&service, &mut rt);
    let known = service
        .save_project(dir.path(), "g5-strength-known-still-unknown")
        .unwrap();
    assert!(
        known.plugin_state_capture_incomplete,
        "known A and healthy B callbacks do not clear unknown A"
    );
    assert_incomplete(
        float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap()
            .project(),
    );

    // Actual graph compilation degrades on a hash-invalid private selected blob.
    // Do not replace the ref/hash or bypass persist's verification contract.
    let selected_path = dir
        .path()
        .join(float_persist::PLUGIN_STATE_DIR)
        .join(&old_a.state_ref().unwrap().hash);
    assert_eq!(std::fs::read(&selected_path).unwrap(), old_a_blob);
    std::fs::write(&selected_path, b"g5 private corrupt selected blob").unwrap();
    assert!(float_persist::load_plugin_state(dir.path(), old_a.state_ref().unwrap()).is_err());
    let before_failure = service.snapshot().unwrap();
    let audit_before_failure = std::fs::read(dir.path().join(float_persist::HISTORY_LOG)).unwrap();
    let degraded = crate::graph::GraphCompiler::with_project_dir(dir.path())
        .compile(
            before_failure.project(),
            &PlaybackMedia::new(),
            before_failure.graph_generation() + 1,
        )
        .unwrap();
    assert!(
        degraded
            .warnings()
            .iter()
            .any(|w| w.instance_id == iid(10) && w.code == "plugin_state_load_failed"),
        "fixture reaches degraded Ok, not a fixture setup/compile error"
    );
    drop(degraded);
    g5_assert_refused_unchanged(&service, Some(iid(10)));
    assert_eq!(
        std::fs::read(dir.path().join(float_persist::HISTORY_LOG)).unwrap(),
        audit_before_failure,
        "failed candidate cannot append a maintenance audit commit"
    );
    let failed_save = service
        .save_project(dir.path(), "g5-failed-rebuild-still-incomplete")
        .unwrap();
    assert!(failed_save.plugin_state_capture_incomplete);
    let failed_project = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert_eq!(
        failed_project.project().tracks()[0].chain()[0].state_ref(),
        old_a.state_ref()
    );
    assert_eq!(
        failed_project.project().tracks()[0].chain()[0]
            .params()
            .get("low_gain_db"),
        Some(&6.0)
    );
    assert_eq!(
        service.snapshot().unwrap().graph_generation(),
        before_failure.graph_generation()
    );
    assert_eq!(
        service.snapshot().unwrap().history(),
        before_failure.history()
    );
    assert_eq!(
        std::fs::read(&selected_path).unwrap(),
        b"g5 private corrupt selected blob",
        "failed capture cannot fabricate a replacement for old A"
    );
    std::fs::write(&selected_path, &old_a_blob).unwrap();
    assert_eq!(
        float_persist::load_plugin_state(dir.path(), old_a.state_ref().unwrap()).unwrap(),
        old_a_blob
    );
    assert_incomplete(failed_project.project());

    service
        .reinstantiate_plugin(Some(iid(10)))
        .expect("exact blob restoration permits public recovery retry");
    let replacement = service.snapshot().unwrap();
    assert!(replacement.graph_generation() > before_failure.graph_generation());
    g5_assert_user_history(&replacement, &user_edit);
    g5_callback(&service, &mut rt);
    let complete = service
        .save_project(dir.path(), "g5-strength-recovered")
        .unwrap();
    assert!(!complete.plugin_state_capture_incomplete);
    let recovered = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    g5_assert_pair(dir.path(), recovered.project(), 6.0, &latest_b);
    assert_eq!(
        g5_identity_except_blob(&recovered.project().tracks()[0].chain()[0]),
        g5_identity_except_blob(&old_a)
    );
    assert!(
        recovered.project().tracks()[0].chain()[0]
            .params()
            .is_empty()
    );
    assert!(
        !service
            .autosave_project_status(dir.path(), "g5-strength-recovered-auto", 2, 3)
            .unwrap()
            .plugin_state_capture_incomplete
    );
    g5_assert_pair(
        dir.path(),
        float_persist::latest_valid_autosave(dir.path())
            .unwrap()
            .loaded
            .project(),
        6.0,
        &latest_b,
    );

    // Maintenance cannot consume the sole user knob edit. Verify native bytes
    // after each real callback and Save, alongside the original model contract.
    service
        .undo(
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
            false,
        )
        .unwrap();
    let undone = service.snapshot().unwrap();
    assert_eq!(undone.history().len(), seed.history().len());
    assert_eq!(
        undone.project().tracks()[0].chain()[0]
            .params()
            .get("low_gain_db"),
        None
    );
    g5_callback(&service, &mut rt);
    assert!(
        !service
            .save_project(dir.path(), "g5-strength-undo")
            .unwrap()
            .plugin_state_capture_incomplete
    );
    g5_assert_pair(
        dir.path(),
        float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap()
            .project(),
        -3.0,
        &latest_b,
    );
    assert!(
        service.snapshot().unwrap().can_redo(),
        "Save maintenance preserves the user redo tail"
    );
    service
        .redo(
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
            false,
        )
        .unwrap();
    let redone = service.snapshot().unwrap();
    assert_eq!(redone.history().len(), user_edit.history().len());
    assert_eq!(
        redone.project().tracks()[0].chain()[0]
            .params()
            .get("low_gain_db"),
        Some(&6.0)
    );
    g5_callback(&service, &mut rt);
    assert!(
        !service
            .save_project(dir.path(), "g5-strength-redo")
            .unwrap()
            .plugin_state_capture_incomplete
    );
    let reload_project = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap()
        .project()
        .clone();
    g5_assert_pair(dir.path(), &reload_project, 6.0, &latest_b);
    drop(rt);
    service.shutdown().unwrap();

    // A new Service owns a new runtime/graph. Adapter-only load is not a reload.
    let engine = EngineService::new_with_project_dir(
        CommandBus::new(reload_project.clone()),
        PlaybackMedia::new(),
        8192,
        dir.path(),
    )
    .unwrap();
    let (reloaded_service, mut reloaded_rt) = EngineServiceThread::spawn(engine).unwrap();
    assert_eq!(
        reloaded_service.snapshot().unwrap().project(),
        &reload_project
    );
    g5_callback(&reloaded_service, &mut reloaded_rt);
    assert!(
        !reloaded_service
            .save_project(dir.path(), "g5-strength-new-service-reload")
            .unwrap()
            .plugin_state_capture_incomplete
    );
    let readback = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    g5_assert_pair(dir.path(), readback.project(), 6.0, &latest_b);
    assert_eq!(
        readback.project(),
        &reload_project,
        "durable reload preserves the entire project"
    );
    drop(reloaded_rt);
    reloaded_service.shutdown().unwrap();
}

#[test]
#[ignore = "requires actual same-worktree FLOAT_SELF_CLAP_PATH; run g5_ --ignored"]
fn g5_adapter_unknown_only_excludes_known_loss_and_pending_batch() {
    use float_clap_host_adapter::RetainedParameterEvent;
    let chain = g4_direct_chain();
    let push = |id, value| {
        chain.push_parameter_event(
            0,
            RetainedParameterEvent {
                sample_offset: 0,
                parameter_id: id,
                value,
            },
        )
    };
    assert!(
        !chain.can_reinstantiate_unknown_only(0),
        "healthy member needs no unknown recovery"
    );
    assert!(chain.begin_block(64));
    assert!(!push(999, 2.5));
    assert!(chain.process_checked().is_ok());
    assert!(chain.save_state(0).is_err());
    assert!(chain.can_reinstantiate_unknown_only(0));
    assert!(chain.begin_block(64));
    assert!(push(0, 6.0));
    assert!(
        !chain.can_reinstantiate_unknown_only(0),
        "accepted native batch is still pending"
    );
    #[cfg(feature = "test-clap-lifecycle")]
    {
        assert!(chain.test_set_member_started(0, false));
        assert!(chain.process_checked().is_err());
        assert!(
            !chain.can_reinstantiate_unknown_only(0),
            "backend refusal retains a pending batch alongside unknown loss"
        );
        assert!(chain.test_set_member_started(0, true));
        assert!(chain.begin_block(64));
        assert!(
            !chain.can_reinstantiate_unknown_only(0),
            "begin_block retains rather than discards the unapplied backend batch"
        );
    }
    assert!(chain.process_checked().is_ok());
    assert!(
        chain.can_reinstantiate_unknown_only(0),
        "known success does not erase unknown loss"
    );
    assert!(chain.begin_block(64));
    assert!(!push(0, 1_000_000.0));
    assert!(chain.process_checked().is_ok());
    assert!(
        !chain.can_reinstantiate_unknown_only(0),
        "known target loss requires its own resolution"
    );
    assert!(chain.begin_block(64));
    assert!(push(1, 3.0));
    assert!(chain.process_checked().is_ok());
    assert!(
        !chain.can_reinstantiate_unknown_only(0),
        "another target cannot resolve known loss"
    );
    assert!(chain.begin_block(64));
    assert!(push(0, 6.0));
    assert!(!chain.can_reinstantiate_unknown_only(0));
    assert!(chain.process_checked().is_ok());
    assert!(
        chain.can_reinstantiate_unknown_only(0),
        "retry applied pending controls and resolved only known loss"
    );
    assert!(
        chain.save_state(0).is_err(),
        "unknown loss remains latched after successful native retry"
    );
    chain.stop_processing();
    #[cfg(feature = "test-clap-lifecycle")]
    {
        let vendor: serde_json::Value =
            serde_json::from_slice(&chain.test_stopped_vendor_state(0).unwrap()).unwrap();
        assert_eq!(vendor["low_gain_db"], 6.0);
        assert_eq!(
            vendor["mid_gain_db"], 3.0,
            "accepted backend controls survived and actually ran"
        );
    }
}

#[cfg(feature = "test-clap-lifecycle")]
#[test]
#[ignore = "requires actual same-WT selfCLAP and lifecycle ABI observer"]
fn g4_retryable_full_midi_capacity_preserves_abi_order_without_poisoning_capture() {
    use float_clap_host_adapter::{
        RetainedNoteEvent, RetainedParameterAdmissionError, RetainedParameterEvent,
    };
    let chain = g4_direct_chain();
    assert!(chain.begin_block(64));
    assert!(chain.push_note_event(
        0,
        RetainedNoteEvent {
            sample_offset: 0,
            channel: 0,
            key: 60,
            velocity: 100,
            note_on: true
        }
    ));
    for i in 0..15 {
        assert!(g4_push_point(&chain, 0, f64::from(i) - 7.0));
    }
    let held = RetainedParameterEvent {
        sample_offset: 0,
        parameter_id: 0,
        value: 6.0,
    };
    assert_eq!(
        chain.try_push_parameter_event(0, held),
        Err(RetainedParameterAdmissionError::Full)
    );
    assert!(chain.process_checked().is_ok());
    assert!(
        chain.save_state(0).is_ok(),
        "typed caller still owns held point: no fabricated generated-input loss"
    );
    assert!(chain.begin_block(32));
    assert_eq!(chain.try_push_parameter_event(0, held), Ok(()));
    assert!(chain.process_checked().is_ok());
    let observed = g4_decode_native_abi(&chain);
    let mut expected: Vec<_> = (0..15)
        .map(|i| (0, 5, 0, Some((0, f64::from(i) - 7.0))))
        .collect();
    expected.push((0, 0, 0, None));
    expected.push((1, 5, 0, Some((0, 6.0))));
    assert_eq!(
        observed, expected,
        "actual ABI keeps every same-offset point and param-before-MIDI order"
    );
    g4_direct_assert_six(&chain);
}

#[cfg(feature = "test-clap-lifecycle")]
#[test]
#[ignore = "requires actual same-WT selfCLAP"]
fn g4_unknown_parameter_is_member_local_until_correct_regeneration() {
    use float_clap_host_adapter::{RetainedClapChain, RetainedClapSpec};
    let path = std::env::var_os("FLOAT_SELF_CLAP_PATH").unwrap();
    let specs: Vec<_> = [-3.0, -9.0]
        .into_iter()
        .map(|value| RetainedClapSpec {
            plugin_id: "dev.floatdaw.self-eq".into(),
            state: None,
            initial_parameters: vec![(0, value)],
        })
        .collect();
    let chain = RetainedClapChain::load(&path, 48_000, 64, 16, &specs).unwrap();
    assert!(chain.start_processing());
    let a_old = chain.save_state(0).unwrap();
    let b_old = chain.save_state(1).unwrap();
    assert!(chain.begin_block(64));
    assert!(!g4_push_point(&chain, u32::MAX, 6.0));
    assert!(chain.process_checked().is_ok());
    assert!(chain.save_state(0).is_err());
    assert_eq!(
        chain.save_state(1).unwrap(),
        b_old,
        "untouched neighboring member stays authoritative"
    );
    assert!(chain.begin_block(32));
    assert!(g4_push_point(&chain, 0, 6.0));
    assert!(chain.process_checked().is_ok());
    assert!(
        chain.save_state(0).is_err(),
        "known parameter cannot cover an unknown-ID uncertainty"
    );
    chain.stop_processing();
    let replacement = RetainedClapChain::load(
        &path,
        48_000,
        64,
        16,
        &[RetainedClapSpec {
            plugin_id: "dev.floatdaw.self-eq".into(),
            state: Some(a_old),
            initial_parameters: vec![(0, 6.0)],
        }],
    )
    .unwrap();
    assert!(replacement.start_processing());
    assert!(replacement.begin_block(32));
    assert!(replacement.process_checked().is_ok());
    g4_direct_assert_six(&replacement);
}

// G5 healthy calibration: expected audio owns its DSP state and source buffers.
#[cfg(feature = "test-clap-lifecycle")]
const G5_INDEPENDENT_EQ_SEED: [(&str, f64); 4] = [
    ("low_gain_db", -3.0),
    ("mid_gain_db", 4.0),
    ("mid_frequency_hz", 730.0),
    ("high_gain_db", -2.0),
];

#[cfg(feature = "test-clap-lifecycle")]
fn g5_independent_eq_source(n: usize) -> [f32; 2] {
    [
        0.125_f32 + (n % 257) as f32 / 2048.0_f32,
        -0.25_f32 + ((3 * n + 7) % 251) as f32 / 4096.0_f32,
    ]
}

#[cfg(feature = "test-clap-lifecycle")]
fn g5_independent_eq_seed() -> float_dsp::ThreeBandEq {
    use float_dsp::StereoProcessor;
    let mut eq = float_dsp::ThreeBandEq::new(48_000);
    for (name, value) in G5_INDEPENDENT_EQ_SEED {
        assert!(eq.set_parameter(name, value), "legal seed {name}={value}");
    }
    eq
}

// Caller supplies absolute source coordinates and ordered local setter points;
// neither runtime output nor a compiled plan supplies reference inputs/history.
#[cfg(feature = "test-clap-lifecycle")]
fn g5_independent_eq_direct(
    eq: &mut float_dsp::ThreeBandEq,
    source_start: usize,
    points: &[(usize, &str, f64)],
    output: &mut [f32],
) {
    use float_dsp::StereoProcessor;
    assert_eq!(output.len() % 2, 0);
    assert!(points.windows(2).all(|pair| pair[0].0 <= pair[1].0));
    let mut point = 0;
    for (frame, stereo) in output.chunks_exact_mut(2).enumerate() {
        while point < points.len() && points[point].0 <= frame {
            let (_, name, value) = points[point];
            assert!(eq.set_parameter(name, value), "legal point {name}={value}");
            point += 1;
        }
        let mut source = g5_independent_eq_source(source_start + frame);
        eq.process_stereo(&mut source);
        stereo.copy_from_slice(&source);
    }
    assert_eq!(point, points.len(), "all setter points must fit this block");
}

#[cfg(feature = "test-clap-lifecycle")]
fn g5_independent_eq_assert_bits(actual: &[f32], expected: &[f32], phase: &str) {
    assert_eq!(actual.len(), expected.len());
    for (sample, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert_eq!(
            actual.to_bits(),
            expected.to_bits(),
            "{phase}: frame={} channel={} actual={actual:?} expected={expected:?}; diagnose DSP family/source/presentation before proceeding",
            sample / 2,
            sample % 2,
        );
    }
}

#[cfg(feature = "test-clap-lifecycle")]
fn g5_independent_eq_assert_negative(expected: &[f32], negative: &[f32], label: &str) {
    assert_eq!(expected.len(), negative.len());
    assert_eq!(expected.len() % 2, 0);
    for channel in 0..2 {
        assert!(
            expected
                .iter()
                .skip(channel)
                .step_by(2)
                .zip(negative.iter().skip(channel).step_by(2))
                .any(|(expected, negative)| expected.to_bits() != negative.to_bits()),
            "{label}: channel={channel} must differ from the intended continuation"
        );
    }
}

#[cfg(feature = "test-clap-lifecycle")]
fn g5_independent_eq_healthy_runtime() -> (PlaybackRuntime, RtProcessor) {
    g5_independent_eq_runtime_with_capacity(4)
}

#[cfg(feature = "test-clap-lifecycle")]
fn g5_independent_eq_runtime_with_capacity(capacity: usize) -> (PlaybackRuntime, RtProcessor) {
    let path = std::env::var_os("FLOAT_SELF_CLAP_PATH")
        .expect("requires explicit same-WT FLOAT_SELF_CLAP_PATH");
    assert!(std::path::Path::new(&path).is_file());
    let meta = ProjectMeta::new(
        float_persist::SCHEMA_VERSION,
        ProjectId::from_uuid(uuid::Uuid::new_v4()),
        48_000,
        float_core::TempoMap::constant(48_000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let mut eq = EffectInstance::new(
        iid(10),
        PluginId {
            backend: PluginBackendKind::Clap,
            id: "dev.floatdaw.self-eq".into(),
        },
        "G5 independent healthy EQ",
        0,
    );
    for (name, value) in G5_INDEPENDENT_EQ_SEED {
        eq.set_param(name.into(), value);
    }
    let media_id = float_core::MediaId::from_uuid(uuid::Uuid::from_u128(0x75_201));
    // Owned fixture storage; direct DSP regenerates pairs from the immutable
    // formula instead of reading or modifying this buffer.
    let media = PlaybackMedia::from([(
        media_id,
        float_media::MediaBuffer::new(
            (0..4096)
                .flat_map(g5_independent_eq_source)
                .collect::<Vec<_>>(),
            2,
            48_000,
        )
        .unwrap(),
    )]);
    let clip = float_core::Clip::new(
        float_core::ClipId::from_uuid(uuid::Uuid::from_u128(0x75_202)),
        float_core::ClipPlacement::Absolute {
            start: float_core::SampleTime::ZERO,
        },
        float_core::ClipExtent::samples(4096).unwrap(),
        float_core::ClipContent::Audio(
            float_core::AudioClipContent::new(
                media_id,
                float_core::SampleTime::ZERO,
                4096,
                float_core::StretchMode::None,
            )
            .unwrap(),
        ),
        float_core::ClipFades::default(),
        float_core::Db::new(0.0).unwrap(),
    )
    .unwrap();
    let project = Project::new(
        meta,
        vec![Track::from_parts(
            tid(1),
            TrackKind::Audio,
            "G5 independent healthy",
            vec![clip],
            vec![eq],
            vec![],
            TrackMixState::default(),
        )],
        MixerState::default(),
        vec![float_core::MediaAsset::new(
            media_id,
            None,
            "g5-independent-audio",
            "g5-independent-hash",
            float_core::MediaStorageMode::CopiedOriginal,
        )],
    )
    .unwrap();
    // Compiler/runtime serve actual audio only. The reference owns a separate
    // ThreeBandEq with f64 coefficients/state and f32 section outputs.
    let graph = GraphCompiler::new().compile(&project, &media, 1).unwrap();
    let mut runtime = PlaybackRuntime::new(graph, capacity);
    let rt = runtime.take_rt_processor().unwrap();
    (runtime, rt)
}

#[cfg(feature = "test-clap-lifecycle")]
#[test]
#[ignore = "requires real same-WT FLOAT_SELF_CLAP_PATH and test-clap-lifecycle"]
fn g5_independent_self_clap_eq_healthy_calibration() {
    let variants: [&[(usize, &str, f64)]; 3] = [
        &[(0, "low_gain_db", 6.0)],
        &[(0, "low_gain_db", 6.0), (31, "low_gain_db", -9.0)],
        &[(0, "low_gain_db", 6.0), (0, "low_gain_db", -9.0)],
    ];
    for (variant, points) in variants.into_iter().enumerate() {
        let mut reference = g5_independent_eq_seed();
        let mut expected_warm = [0.0; 128];
        let mut expected_next = [0.0; 64];
        g5_independent_eq_direct(&mut reference, 0, &[], &mut expected_warm);
        g5_independent_eq_direct(&mut reference, 64, points, &mut expected_next);

        let mut fresh = g5_independent_eq_seed();
        let mut fresh_next = [0.0; 64];
        g5_independent_eq_direct(&mut fresh, 64, points, &mut fresh_next);
        g5_independent_eq_assert_negative(&expected_next, &fresh_next, "fresh state");
        let mut wrong_source = g5_independent_eq_seed();
        let mut wrong_warm = [0.0; 128];
        let mut wrong_next = [0.0; 64];
        g5_independent_eq_direct(&mut wrong_source, 0, &[], &mut wrong_warm);
        g5_independent_eq_direct(&mut wrong_source, 0, points, &mut wrong_next);
        g5_independent_eq_assert_negative(&expected_next, &wrong_next, "wrong source offset");
        g5_independent_eq_assert_negative(
            &expected_next,
            &expected_warm[64..],
            "repeated old successful block tail",
        );

        let (mut runtime, mut rt) = g5_independent_eq_healthy_runtime();
        let control = runtime.transport();
        assert!(!control.loop_enabled());
        assert!(!control.is_metronome_enabled());
        let mut actual_warm = [0.0; 128];
        let mut actual_next = [0.0; 64];
        control.play();
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut actual_warm));
        g5_independent_eq_assert_bits(
            &actual_warm,
            &expected_warm,
            &format!("healthy variant={variant} warm source[0,64)"),
        );
        let live: HashMap<_, _> = rt.g4_hosted_vendor_states_for_test().into_iter().collect();
        assert_eq!(live.len(), 1, "requires one real self-EQ; no degraded pass");
        let state: serde_json::Value = serde_json::from_slice(&live[&iid(10)]).unwrap();
        for (name, value) in G5_INDEPENDENT_EQ_SEED {
            assert_eq!(state[name], value, "real self-EQ seed {name}");
        }
        for &(offset, name, value) in points {
            assert_eq!(name, "low_gain_db");
            runtime
                .event_sender()
                .send(
                    32,
                    BlockEvent {
                        sample_offset: offset as u32,
                        event: RtEvent::SetPluginParam {
                            instance: iid(10),
                            parameter: RtPluginParameter::ClapParamId(0),
                            value,
                            write: AutomationWrite::Commit,
                        },
                    },
                )
                .unwrap();
        }
        // Continuous healthy callback: no Busy, graph publication, stop, seek,
        // loop fade or invented effect declick for raw CLAP commits.
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut actual_next));
        g5_independent_eq_assert_bits(
            &actual_next,
            &expected_next,
            &format!("healthy variant={variant} next source[64,96)"),
        );
        let live: HashMap<_, _> = rt.g4_hosted_vendor_states_for_test().into_iter().collect();
        let state: serde_json::Value = serde_json::from_slice(&live[&iid(10)]).unwrap();
        assert_eq!(state["low_gain_db"], points.last().unwrap().2);
        control.stop();
        drop(rt);
        runtime.shutdown().unwrap();
    }
}

// Unknown-loss recovery must not add a stopped-transport precondition when
// there are no live CLAP members to capture (the pre-existing retry contract).
#[test]
fn g5_selected_retry_without_live_clap_keeps_playing_contract() {
    let dir = tempfile::tempdir().unwrap();
    let meta = ProjectMeta::new(
        float_persist::SCHEMA_VERSION,
        ProjectId::from_uuid(uuid::Uuid::new_v4()),
        48_000,
        float_core::TempoMap::constant(48_000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let project = Project::new(
        meta,
        vec![Track::new(tid(1), TrackKind::Audio, "No live CLAP")],
        MixerState::default(),
        vec![],
    )
    .unwrap();
    let mut service = EngineService::new_with_project_dir(
        CommandBus::new(project),
        PlaybackMedia::new(),
        16,
        dir.path(),
    )
    .unwrap();
    let rt = service.take_rt_processor().unwrap();
    assert!(service.live_clap_instances().is_empty());
    let before = service.project().clone();
    assert!(service.transport().play());
    service
        .reinstantiate_plugin(Some(iid(999)))
        .expect("unrelated selected retry without live CLAP retains existing playing behavior");
    assert!(service.transport().is_playing());
    assert_eq!(service.project(), &before);
    service.transport().stop();
    drop(rt);
    service.shutdown().unwrap();
}

// B must be captured by reinstantiate itself, not merely restored from a Save
// that already made B's latest live state durable before recovery began.
#[cfg(feature = "test-clap-lifecycle")]
#[test]
#[ignore = "requires actual same-worktree selfCLAP; run g5_ --include-ignored"]
fn g5_recovery_captures_unsaved_latest_sibling_state() {
    let (service, dir, mut rt) = g4_capacity_service();
    g5_callback(&service, &mut rt);
    let seed = service
        .save_project(dir.path(), "g5-unsaved-b-seed")
        .unwrap();
    assert!(!seed.plugin_state_capture_incomplete);
    let original = service.snapshot().unwrap();
    let old_b = original.project().tracks()[0].chain()[1].clone();
    let old_b_blob =
        float_persist::load_plugin_state(dir.path(), old_b.state_ref().unwrap()).unwrap();
    assert_eq!(g5_vendor(dir.path(), &old_b)["threshold_db"], -27.0);
    service
        .apply_batch(
            Batch::new(
                "G5 unsaved-B selected edit",
                vec![param(iid(10), "low_gain_db", 6.0)],
            ),
            context(),
        )
        .unwrap();
    g5_raw(&service, iid(10), 999, 2.5);
    g5_callback(&service, &mut rt);
    g5_raw(&service, iid(11), 0, -15.0);
    g5_callback(&service, &mut rt);
    // Deliberately no Save/Autosave between this raw edit and public recovery.
    assert_eq!(
        service.snapshot().unwrap().project().tracks()[0].chain()[1],
        old_b
    );
    assert_eq!(g5_vendor(dir.path(), &old_b)["threshold_db"], -27.0);
    // The all-member vendor observer intentionally refuses uncertain A.
    // B's expected latest value comes from the accepted known control above,
    // not from a pre-recovery Save that would mask the capture requirement.
    service.reinstantiate_plugin(Some(iid(10))).unwrap();
    g5_callback(&service, &mut rt);
    let saved = service
        .save_project(dir.path(), "g5-unsaved-b-recovered")
        .unwrap();
    assert!(!saved.plugin_state_capture_incomplete);
    let readback = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    let b = &readback.project().tracks()[0].chain()[1];
    assert_eq!(g5_identity_except_blob(b), g5_identity_except_blob(&old_b));
    assert_ne!(
        b.state_ref(),
        old_b.state_ref(),
        "recovery itself captured fresh B rather than replaying its old durable blob"
    );
    assert_eq!(g5_vendor(dir.path(), b)["threshold_db"], -15.0);
    assert_eq!(
        float_persist::load_plugin_state(dir.path(), old_b.state_ref().unwrap()).unwrap(),
        old_b_blob
    );
    g5_assert_pair(dir.path(), readback.project(), 6.0, b);
    drop(rt);
    service.shutdown().unwrap();
}
