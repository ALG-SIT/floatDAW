use super::*;

const INSTANCE: u128 = 0xf1_ca_01;
fn id() -> InstanceId {
    InstanceId::from_uuid(uuid::Uuid::from_u128(INSTANCE))
}

fn fixture(
    path: &Path,
) -> (
    EngineService,
    Arc<float_plugin_sandbox::SandboxGainChain>,
    String,
) {
    let effect = float_core::EffectInstance::new(
        id(),
        float_core::PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-gain-test".into(),
        },
        "Control capture child",
        0,
    );
    let project = Project::new(
        float_core::ProjectMeta::new(
            1,
            float_core::ProjectId::from_uuid(uuid::Uuid::from_u128(INSTANCE + 1)),
            48_000,
            float_core::TempoMap::constant(48_000, 120.0).unwrap(),
            float_core::TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(INSTANCE + 2)),
            float_core::TrackKind::Audio,
            "Capture",
            Vec::new(),
            vec![effect],
            Vec::new(),
            float_core::TrackMixState::default(),
        )],
        float_core::MixerState::default(),
        Vec::new(),
    )
    .unwrap();
    let mut engine =
        EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
    let chain = engine.runtime.native_plugin_editor(id()).unwrap().chain;
    assert!(
        chain.has_child_process(),
        "real same-worktree deterministic helper required"
    );
    let seed = engine.save_project(path, "control-capture-seed").unwrap();
    assert!(!seed.plugin_state_capture_incomplete);
    let old = effect_of(engine.bus.project())
        .state_ref()
        .unwrap()
        .hash
        .clone();
    chain.attach_editor_consumer();
    assert!(chain.acknowledge_editor_external_state_change(0));
    assert!(
        chain
            .editor_capture_token()
            .unwrap()
            .requires_authoritative_commit()
    );
    (engine, chain, old)
}
fn effect_of(project: &Project) -> &float_core::EffectInstance {
    project
        .tracks()
        .iter()
        .flat_map(|t| t.chain())
        .find(|e| e.id() == id())
        .unwrap()
}
fn edit(engine: &EngineServiceThread, value: f64) {
    engine
        .apply_batch(
            Batch::new(
                "committed before DSP callback",
                vec![Command::SetEffectParam(float_core::SetEffectParam {
                    instance: id(),
                    param_id: "vst3:0".into(),
                    value,
                })],
            ),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(20),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
            ),
        )
        .unwrap();
}
fn assert_retained(project: &Project, old: &str, value: f64) {
    let effect = effect_of(project);
    assert_eq!(
        effect.state_ref().unwrap().hash,
        old,
        "old valid blob must remain"
    );
    assert_eq!(
        effect.params().get("vst3:0"),
        Some(&value),
        "committed override must survive unapplied capture"
    );
}
fn no_callback(autosave: bool) {
    let dir = capture_test_watchdog::fixture();
    let path = dir.path().join("project");
    let (engine, chain, old) = fixture(&path);
    let (service, rt) = EngineServiceThread::spawn(engine).unwrap();
    edit(&service, 0.75);
    let before = service.snapshot().unwrap();
    if autosave {
        let saved = service
            .autosave_project_status(&path, "control-capture", 1, 2)
            .unwrap();
        assert!(
            saved.plugin_state_capture_incomplete,
            "Autosave must mark queued pre-callback control incomplete"
        );
        let loaded = float_persist::latest_valid_autosave(&path).unwrap();
        assert_retained(loaded.loaded.project(), &old, 0.75);
    } else {
        let saved = service.save_project(&path, "control-capture").unwrap();
        assert!(
            saved.plugin_state_capture_incomplete,
            "Manual Save must mark queued pre-callback control incomplete"
        );
        let loaded = float_persist::load_project(&path).into_loaded().unwrap();
        assert_retained(loaded.project(), &old, 0.75);
    }
    let after = service.snapshot().unwrap();
    assert_eq!(before.revision(), after.revision());
    if let Some(token) = chain.editor_capture_token() {
        assert!(
            token.requires_authoritative_commit(),
            "incomplete save must not acknowledge editor boundary"
        );
    }
    drop(rt);
    drop(chain);
    service.shutdown().unwrap();
}
#[test]
fn manual_save_before_callback_retains_old_blob_and_committed_override() {
    if capture_test_watchdog::run(
        "service::capture_control_acceptance_tests::manual_save_before_callback_retains_old_blob_and_committed_override",
        false,
    ) {
        return;
    }
    no_callback(false);
}
#[test]
fn autosave_before_callback_retains_old_blob_and_committed_override() {
    if capture_test_watchdog::run(
        "service::capture_control_acceptance_tests::autosave_before_callback_retains_old_blob_and_committed_override",
        false,
    ) {
        return;
    }
    no_callback(true);
}

fn drive_callback(rt: &mut RtProcessor, chain: &float_plugin_sandbox::SandboxGainChain) {
    let mut output = [0.0; 128 * 2];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
    assert_eq!(assert_no_alloc::violation_count(), 0);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !chain.input_submission_completed_for_test() {
        assert!(
            std::time::Instant::now() < deadline,
            "real callback child completion"
        );
        std::thread::yield_now();
    }
}

fn completed_cleanup(autosave: bool, staging_only: bool) {
    let dir = capture_test_watchdog::fixture();
    let path = dir.path().join("project");
    let (engine, chain, old) = fixture(&path);
    let (service, mut rt) = EngineServiceThread::spawn(engine).unwrap();
    edit(&service, 0.75);
    drive_callback(&mut rt, &chain);
    if staging_only {
        // Actual backend acceptance after the FIFO has drained, without any
        // input publication. Queue emptiness alone cannot certify this cut.
        assert!(
            chain.push_parameter_event(float_plugin_sandbox::SandboxParameterEvent {
                sample_offset: 63,
                parameter_id: 0,
                value: 0.75
            })
        );
        let saved = service.save_project(&path, "staged-not-published").unwrap();
        assert!(
            saved.plugin_state_capture_incomplete,
            "backend-staged controls are still unapplied"
        );
        let loaded = float_persist::load_project(&path).into_loaded().unwrap();
        assert_retained(loaded.project(), &old, 0.75);
        drive_callback(&mut rt, &chain);
    }
    assert!(
        chain.editor_capture_token().is_some(),
        "real child completed successful control packet"
    );
    if autosave {
        let saved = service
            .autosave_project_status(&path, "applied-control", 1, 2)
            .unwrap();
        assert!(
            !saved.plugin_state_capture_incomplete,
            "true applied control permits authoritative capture"
        );
        let loaded = float_persist::latest_valid_autosave(&path).unwrap();
        let effect = effect_of(loaded.loaded.project());
        assert_eq!(effect.params().get("vst3:0"), Some(&0.75));
        let bytes = float_persist::load_plugin_state(&path, effect.state_ref().unwrap()).unwrap();
        assert_eq!(&bytes[..4], b"FDGS");
        assert_eq!(f64::from_le_bytes(bytes[4..12].try_into().unwrap()), 0.75);
        assert_ne!(effect.state_ref().unwrap().hash, old);
    } else {
        let saved = service.save_project(&path, "applied-control").unwrap();
        assert!(
            !saved.plugin_state_capture_incomplete,
            "true applied control permits authoritative cleanup"
        );
        let loaded = float_persist::load_project(&path).into_loaded().unwrap();
        let effect = effect_of(loaded.project());
        assert_eq!(effect.params().get("vst3:0"), Some(&0.75));
        let bytes = float_persist::load_plugin_state(&path, effect.state_ref().unwrap()).unwrap();
        assert_eq!(&bytes[..4], b"FDGS");
        assert_eq!(f64::from_le_bytes(bytes[4..12].try_into().unwrap()), 0.75);
        assert_ne!(effect.state_ref().unwrap().hash, old);
    }
    drop(rt);
    drop(chain);
    service.shutdown().unwrap();
}

#[test]
fn actual_callback_applied_control_allows_manual_authoritative_cleanup() {
    if capture_test_watchdog::run(
        "service::capture_control_acceptance_tests::actual_callback_applied_control_allows_manual_authoritative_cleanup",
        false,
    ) {
        return;
    }
    completed_cleanup(false, false);
}
#[test]
fn actual_callback_applied_control_allows_autosave_authoritative_projection() {
    if capture_test_watchdog::run(
        "service::capture_control_acceptance_tests::actual_callback_applied_control_allows_autosave_authoritative_projection",
        false,
    ) {
        return;
    }
    completed_cleanup(true, false);
}
#[test]
fn backend_staged_unpublished_control_keeps_save_incomplete_until_actual_callback() {
    if capture_test_watchdog::run(
        "service::capture_control_acceptance_tests::backend_staged_unpublished_control_keeps_save_incomplete_until_actual_callback",
        false,
    ) {
        return;
    }
    completed_cleanup(false, true);
}

#[test]
fn real_capture_worker_result_rejects_edit_during_manual_and_coalesced_autosave() {
    if capture_test_watchdog::run(
        "service::capture_control_acceptance_tests::real_capture_worker_result_rejects_edit_during_manual_and_coalesced_autosave",
        false,
    ) {
        return;
    }
    let dir = capture_test_watchdog::fixture();
    let path = dir.path().join("project");
    let (mut engine, chain, old) = fixture(&path);
    let targets = engine.runtime.sandbox_capture_targets(engine.bus.project());
    let (entered, started) = mpsc::sync_channel(1);
    let (release, blocked) = mpsc::sync_channel(1);
    engine.capture_job_override = Some(Box::new(move || {
        let real = crate::plugin_capture::capture_sandbox_targets(
            &targets,
            &std::sync::atomic::AtomicBool::new(false),
        );
        assert_eq!(
            real.states.len(),
            1,
            "actual child state, not fabricated result"
        );
        entered.send(()).unwrap();
        blocked.recv_timeout(Duration::from_secs(15)).unwrap();
        real
    }));
    let (service, mut rt) = EngineServiceThread::spawn(engine).unwrap();
    let (reply, manual) = mpsc::sync_channel(1);
    service
        .requests
        .send(ServiceRequest::Save {
            project_dir: path.clone(),
            app_version: "during-real-capture".into(),
            context: None,
            expected_revision: None,
            response: reply,
        })
        .unwrap();
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    let (reply, autosave) = mpsc::sync_channel(1);
    service
        .requests
        .send(ServiceRequest::Autosave {
            project_dir: path.clone(),
            base_manifest_hash: None,
            app_version: "during-real-capture".into(),
            sequence: 1,
            max_generations: 2,
            response: reply,
        })
        .unwrap();
    // Query orders both requests before the edit and confirms live Service progress.
    service.snapshot().unwrap();
    edit(&service, 0.875);
    let before = chain.input_submission_sequence_for_test();
    drive_callback(&mut rt, &chain);
    assert_eq!(
        chain.input_submission_sequence_for_test(),
        before,
        "capture admission fence must keep queued control pending, not fake consumption"
    );
    release.send(()).unwrap();
    assert!(
        manual
            .recv_timeout(Duration::from_secs(15))
            .unwrap()
            .unwrap()
            .plugin_state_capture_incomplete
    );
    assert!(
        autosave
            .recv_timeout(Duration::from_secs(15))
            .unwrap()
            .unwrap()
            .plugin_state_capture_incomplete
    );
    let loaded = float_persist::load_project(&path).into_loaded().unwrap();
    assert_retained(loaded.project(), &old, 0.875);
    let loaded = float_persist::latest_valid_autosave(&path).unwrap();
    assert_retained(loaded.loaded.project(), &old, 0.875);
    drive_callback(&mut rt, &chain);
    let saved = service.save_project(&path, "post-capture-applied").unwrap();
    assert!(!saved.plugin_state_capture_incomplete);
    let loaded = float_persist::load_project(&path).into_loaded().unwrap();
    assert_eq!(
        effect_of(loaded.project()).params().get("vst3:0"),
        Some(&0.875)
    );
    drop(rt);
    drop(chain);
    service.shutdown().unwrap();
}

#[test]
fn incomplete_old_blob_coalesces_two_manual_saves_and_autosave_without_callback() {
    if capture_test_watchdog::run(
        "service::capture_control_acceptance_tests::incomplete_old_blob_coalesces_two_manual_saves_and_autosave_without_callback",
        false,
    ) {
        return;
    }
    let dir = capture_test_watchdog::fixture();
    let path = dir.path().join("project");
    let (mut engine, chain, old) = fixture(&path);
    let targets = engine.runtime.sandbox_capture_targets(engine.bus.project());
    let (entered, started) = mpsc::sync_channel(1);
    let (release, blocked) = mpsc::sync_channel(1);
    engine.capture_job_override = Some(Box::new(move || {
        entered.send(()).unwrap();
        blocked.recv_timeout(Duration::from_secs(15)).unwrap();
        crate::plugin_capture::capture_sandbox_targets(&targets, &AtomicBool::new(false))
    }));
    let (service, rt) = EngineServiceThread::spawn(engine).unwrap();
    edit(&service, 0.75);
    let sequence = chain.input_submission_sequence_for_test();
    let save = || {
        let (response, receiver) = mpsc::sync_channel(1);
        service
            .requests
            .send(ServiceRequest::Save {
                project_dir: path.clone(),
                app_version: "old-blob-coalesce".into(),
                context: None,
                expected_revision: None,
                response,
            })
            .unwrap();
        receiver
    };
    let first = save();
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    let second = save();
    let (response, autosave) = mpsc::sync_channel(1);
    service
        .requests
        .send(ServiceRequest::Autosave {
            project_dir: path.clone(),
            base_manifest_hash: None,
            app_version: "old-blob-coalesce".into(),
            sequence: 1,
            max_generations: 2,
            response,
        })
        .unwrap();
    service.snapshot().unwrap();
    let early_second = second.try_recv();
    let early_autosave = autosave.try_recv();
    release.send(()).unwrap();
    let first = first
        .recv_timeout(Duration::from_secs(15))
        .unwrap()
        .unwrap();
    let second = match early_second {
        Ok(result) => result,
        Err(mpsc::TryRecvError::Empty) => second.recv_timeout(Duration::from_secs(15)).unwrap(),
        Err(error) => panic!("{error:?}"),
    }
    .unwrap();
    let autosave = match early_autosave {
        Ok(result) => result,
        Err(mpsc::TryRecvError::Empty) => autosave.recv_timeout(Duration::from_secs(15)).unwrap(),
        Err(error) => panic!("{error:?}"),
    }
    .unwrap();
    assert!(
        first.plugin_state_capture_incomplete
            && second.plugin_state_capture_incomplete
            && autosave.plugin_state_capture_incomplete
    );
    assert_eq!(chain.input_submission_sequence_for_test(), sequence);
    let loaded = float_persist::load_project(&path).into_loaded().unwrap();
    assert_retained(loaded.project(), &old, 0.75);
    let recovered = float_persist::latest_valid_autosave(&path).unwrap();
    assert_retained(recovered.loaded.project(), &old, 0.75);
    let bytes =
        float_persist::load_plugin_state(&path, effect_of(loaded.project()).state_ref().unwrap())
            .unwrap();
    assert_eq!(&bytes[..4], b"FDGS");
    assert_eq!(f64::from_le_bytes(bytes[4..12].try_into().unwrap()), 1.0);
    drop(rt);
    drop(chain);
    service.shutdown().unwrap();
}
