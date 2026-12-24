//! Service admission and the callback's independent activation barrier.
use super::*;
use float_plugin_sandbox::{SandboxGainChain, SandboxQuiescenceTestGate};

const FRAMES: usize = 128;
const LEN: usize = 65_536;

fn sandbox_project(plugin: &str) -> (Project, PlaybackMedia, InstanceId) {
    let (base, _, _) = m1_self_clap_fixture();
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xfa91));
    let child = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: plugin.into(),
        },
        "held",
        0,
    );
    let media_id = base.pool()[0].id();
    let clip = Clip::new(
        ClipId::from_uuid(uuid::Uuid::from_u128(0xfa92)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(LEN as i64).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media_id, SampleTime::ZERO, LEN as i64, StretchMode::None)
                .unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let project = Project::new(
        base.meta().clone(),
        vec![
            Track::from_parts(
                base.tracks()[0].id(),
                TrackKind::Audio,
                "held",
                vec![clip],
                vec![child],
                vec![],
                TrackMixState::default(),
            ),
            base.tracks()[1].clone(),
        ],
        base.mixer().clone(),
        base.pool().to_vec(),
    )
    .unwrap();
    // Positive before the seek target, negative from there on.
    let source = (0..LEN)
        .map(|i| if i < LEN / 2 { 0.25 } else { -0.25 })
        .collect::<Vec<f32>>();
    let media = PlaybackMedia::from([(
        media_id,
        float_media::MediaBuffer::new(std::sync::Arc::<[f32]>::from(source), 1, 48_000).unwrap(),
    )]);
    (project, media, instance)
}

fn sandbox_child(
    service: &EngineService,
    instance: InstanceId,
) -> std::sync::Arc<SandboxGainChain> {
    service
        .runtime
        .native_plugin_editor(instance)
        .unwrap()
        .chain
}

// The reset child uses an actual cross-process seek. Only the end of the
// barrier is controlled here: the Service must wait before excluding callbacks.
fn pending_reset() -> (EngineService, RtProcessor, InstanceId, tempfile::TempDir) {
    let (project, media, instance) = sandbox_project("dev.floatdaw.sandbox-reset-test");
    let dir = tempfile::tempdir().unwrap();
    let mut service = music(project, media, dir.path());
    service.set_plugin_block_frames(FRAMES).unwrap();
    assert!(service.transport().play());
    let mut rt = service.take_rt_processor().unwrap();
    let child = sandbox_child(&service, instance);
    let until = |ready: &dyn Fn() -> bool| {
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while !ready() {
            assert!(Instant::now() < deadline, "reset child did not settle");
            std::thread::yield_now();
        }
    };
    rt.process(&mut [0.0; FRAMES * 2]);
    until(&|| child.final_output_ready_for_test());
    assert!(service.transport().seek(LEN as u64 / 2));
    rt.process(&mut [0.0; FRAMES * 2]);
    until(&|| child.input_reset_completed_for_test());
    (service, rt, instance, dir)
}

#[test]
fn reinstantiate_waits_for_shared_reset_with_callbacks_open() {
    let (mut service, rt, instance, _dir) = pending_reset();
    let child = sandbox_child(&service, instance);
    let resume = child.hold_reset_barrier_for_test();
    assert!(child.control_thread_reset_pending());
    let transport = service.transport().clone();
    let rt = std::sync::Mutex::new(rt);
    service.runtime.reset_wait_probe = Some(Box::new(move |checkpoint| {
        if matches!(checkpoint, crate::runtime::ResetWaitCheckpoint::Pending) {
            let before = transport.position();
            let mut driver = rt.lock().unwrap();
            let callback = &mut *driver;
            std::thread::scope(|scope| {
                scope.spawn(|| callback.process(&mut [0.0; FRAMES * 2]));
            });
            assert_eq!(transport.position(), before + FRAMES as u64);
            resume();
        }
    }));
    service.reinstantiate_plugins().unwrap();
    assert!(!child.control_thread_reset_pending());
    assert!(std::sync::Arc::ptr_eq(
        &child,
        &sandbox_child(&service, instance)
    ));
}

#[test]
fn reinstantiate_does_not_wait_for_the_replaced_child() {
    let (mut service, _rt, instance, _dir) = pending_reset();
    let child = sandbox_child(&service, instance);
    let resume = child.hold_reset_barrier_for_test();
    assert!(child.control_thread_reset_pending());
    service.runtime.reset_wait_probe = Some(Box::new(|checkpoint| {
        assert!(
            !matches!(checkpoint, crate::runtime::ResetWaitCheckpoint::Pending),
            "the selected child is not shared"
        );
    }));
    let result = service.reinstantiate_plugin(Some(instance));
    resume();
    result.unwrap();
    assert!(!std::sync::Arc::ptr_eq(
        &child,
        &sandbox_child(&service, instance)
    ));
}

#[test]
fn reinstantiate_skips_prewait_during_self_clap_capture() {
    let (project, media, instance) = m1_self_clap_fixture();
    let dir = tempfile::tempdir().unwrap();
    let mut service = music(project, media, dir.path());
    assert_eq!(service.live_clap_instances(), vec![instance]);
    let _rt = service.take_rt_processor().unwrap();
    // The runtime also guards against unrelated asynchronous captures. Observe
    // entry, not elapsed time, to distinguish the Service's own guard.
    service.runtime.reset_wait_probe =
        Some(Box::new(|_| panic!("capture already excludes callbacks")));
    service.reinstantiate_plugins().unwrap();
}

/// A graph that admits a transport change still waits for a busy child.
///
/// Every Service publication now proves its children idle first, so this one is
/// made directly: the barrier must not depend on that check.
#[test]
fn transport_change_waits_for_a_child_holding_a_request() {
    let (project, media, instance) = sandbox_project("dev.floatdaw.sandbox-quiescence-test");
    for change in ["seek", "stop+play", "loop"] {
        let gate = SandboxQuiescenceTestGate::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        // The gate path is global to the process.
        let gate_config = crate::graph::QUIESCENCE_FIXTURE_COMPILATION
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(gate.path()));
        let mut service = music(project.clone(), media.clone(), dir.path());
        SandboxGainChain::set_quiescence_test_gate_path_for_test(None);
        drop(gate_config);
        service.transport().play();
        let mut rt = service.take_rt_processor().unwrap();
        let mut block = vec![0.0; FRAMES * 2];
        rt.process(&mut block);
        let wait = |ready: &dyn Fn() -> bool| {
            let start = std::time::Instant::now();
            while !ready() {
                assert!(
                    start.elapsed() < std::time::Duration::from_secs(5),
                    "{change}"
                );
                std::thread::yield_now();
            }
        };
        wait(&|| gate.entered());
        let old = service.activation_status().callback_active_generation;
        let publication = service.runtime.begin_publication(&project).unwrap();
        let pool = service.runtime.publication_pool(&publication, &project);
        let graph = service
            .compiler
            .compile_reusing(&project, &service.media, service.next_generation, &pool)
            .unwrap();
        service.runtime.publish_reserved(publication, graph);
        match change {
            "seek" => assert!(service.transport().seek(LEN as u64 / 2)),
            "stop+play" => {
                service.transport().stop();
                assert!(service.transport().play());
            }
            _ => {
                service.transport().set_loop(true, 0, 60_000);
            }
        }
        for _ in 0..4 {
            block.fill(1.0);
            assert_no_alloc::reset_violation_count();
            assert_no_alloc::assert_no_alloc(|| rt.process(&mut block));
            assert_eq!(assert_no_alloc::violation_count(), 0);
            let status = service.activation_status();
            assert_eq!(status.callback_active_generation, old, "{change}");
            assert_ne!(Some(status.published_generation), old, "{change}");
            assert_eq!(
                status.deferred_reason,
                Some(crate::ActivationDeferredReason::Busy),
                "{change}"
            );
            assert!(block.iter().all(|x| *x == 0.0), "{change}");
        }
        assert_eq!(
            rt.sandbox_submission_completed_for_test(instance),
            Some(false),
            "{change}"
        );
        gate.release();
        wait(&|| rt.sandbox_submission_completed_for_test(instance) == Some(true));
        let mut rendered = Vec::new();
        for n in 0..6 {
            rt.process(&mut block);
            rendered.extend_from_slice(&block);
            wait(&|| rt.sandbox_submission_completed_for_test(instance) == Some(true));
            // The first callback may only collect the receipt.
            if n == 1 {
                let status = service.activation_status();
                assert_eq!(
                    status.callback_active_generation,
                    Some(status.published_generation),
                    "{change}"
                );
                assert_eq!(status.deferred_reason, None, "{change}");
            }
        }
        assert!(rendered.iter().any(|x| x.abs() > 1e-3), "{change}: silent");
        if change == "seek" {
            assert!(rendered.iter().all(|x| *x <= 1e-6), "old position audio");
        }
        drop(rt);
        service.shutdown().unwrap();
    }
}
