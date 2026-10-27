//! Actual worker-watermark activation regression.

use std::collections::HashMap;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use float_core::{
    AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Db,
    EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode, MixerState,
    PluginBackendKind, PluginId, Project, ProjectId, ProjectMeta, SampleTime, StretchMode,
    TempoMap, TimeSignature, Track, TrackId, TrackKind, TrackMixState,
};
use float_engine::{GraphCompiler, PlaybackMedia, PlaybackRuntime, WorkerPoolConfig};
use float_media::MediaBuffer;
use float_plugin_sandbox::{SandboxBusBuffer, SandboxGainChain, SandboxQuiescenceTestGate};
use uuid::Uuid;

#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const SAMPLE_RATE: u32 = 48_000;
static SANDBOX_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn runtime_project_with_quiescence_tenant(
    gain: f64,
    quiescence_tenant: bool,
) -> (Project, PlaybackMedia) {
    let project_id = ProjectId::from_uuid(Uuid::from_u128(1));
    let track_id = TrackId::from_uuid(Uuid::from_u128(2));
    let clip_id = ClipId::from_uuid(Uuid::from_u128(3));
    let media_id = MediaId::from_uuid(Uuid::from_u128(4));
    let media = MediaAsset::new(
        media_id,
        None,
        "media/constant.wav",
        "constant-0.25",
        MediaStorageMode::CopiedOriginal,
    );
    let clip = Clip::new(
        clip_id,
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(48_000).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media_id, SampleTime::ZERO, 48_000, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let mut compressor = EffectInstance::new(
        InstanceId::from_uuid(Uuid::from_u128(5)),
        PluginId {
            backend: if quiescence_tenant {
                PluginBackendKind::Vst3
            } else {
                PluginBackendKind::BuiltIn
            },
            id: if quiescence_tenant {
                "dev.floatdaw.sandbox-quiescence-test"
            } else {
                "float.comp"
            }
            .into(),
        },
        "unity-comp",
        0,
    );
    if !quiescence_tenant {
        compressor.set_param("threshold_db".into(), 0.0);
        compressor.set_param("ratio".into(), 1.0);
        compressor.set_param("makeup_gain_db".into(), 0.0);
    }
    let mut effects = vec![compressor];
    if quiescence_tenant {
        effects.push(EffectInstance::new(
            InstanceId::from_uuid(Uuid::from_u128(6)),
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-quiescence-test".into(),
            },
            "second-test-tenant",
            0,
        ));
    }
    let track = Track::from_parts(
        track_id,
        TrackKind::Audio,
        "constant source",
        vec![clip],
        effects,
        vec![],
        TrackMixState {
            volume: Db::new(gain).unwrap(),
            ..TrackMixState::default()
        },
    );
    let project = Project::new(
        ProjectMeta::new(
            1,
            project_id,
            SAMPLE_RATE,
            TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![track],
        MixerState::default(),
        vec![media],
    )
    .unwrap();
    let source = vec![0.25_f32; 48_000];
    let playback = HashMap::from([(
        media_id,
        MediaBuffer::new(Arc::<[f32]>::from(source), 1, SAMPLE_RATE).unwrap(),
    )]);
    (project, playback)
}

struct GateRelease<'a>(&'a SandboxQuiescenceTestGate);
impl Drop for GateRelease<'_> {
    fn drop(&mut self) {
        self.0.release();
        SandboxGainChain::set_quiescence_test_gate_path_for_test(None);
    }
}
struct Release(Arc<SandboxGainChain>);
impl Drop for Release {
    fn drop(&mut self) {
        self.0.release_submission_barrier_for_test();
    }
}

#[test]
fn admitted_publisher_defers_real_callback_before_watermark() {
    let _serial = SANDBOX_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    assert!(std::path::Path::new(&std::env::var("FLOAT_PLUGIN_HOST").unwrap()).is_file());
    let gate = SandboxQuiescenceTestGate::new().unwrap();
    gate.release();
    SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(gate.path()));
    let _gate_guard = GateRelease(&gate);
    let (project, media) = runtime_project_with_quiescence_tenant(0.0, true);
    let compiler = GraphCompiler::new();
    let initial = compiler.compile(&project, &media, 1).unwrap();
    let id = InstanceId::from_uuid(Uuid::from_u128(5));
    let chain = initial.sandbox_chain_for_test(id).expect("initial sandbox");
    let second_chain = initial
        .sandbox_chain_for_test(InstanceId::from_uuid(Uuid::from_u128(6)))
        .expect("second sandbox");
    let mut runtime = PlaybackRuntime::new(initial, 16);
    runtime.set_activation_helper_timeout(Duration::ZERO);
    let mut rt = runtime
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 128, 8, 1_000_000))
        .unwrap();
    runtime.transport().play();
    let mut output = [0.0_f32; 128];
    let mut healthy = false;
    for _ in 0..32 {
        rt.process(&mut output);
        assert!(
            output.iter().all(|sample| sample.is_finite()),
            "finite stereo output"
        );
        healthy = output.chunks_exact(2).any(|frame| frame[0] != 0.0)
            && output.chunks_exact(2).any(|frame| frame[1] != 0.0);
        for current in [&chain, &second_chain] {
            let deadline = Instant::now() + Duration::from_secs(5);
            while current.input_submission_sequence_for_test() > 0
                && !current.input_submission_completed_for_test()
                && Instant::now() < deadline
            {
                thread::yield_now();
            }
            assert!(
                current.input_submission_sequence_for_test() == 0
                    || current.input_submission_completed_for_test(),
                "warmup helper completion"
            );
        }
        if healthy {
            break;
        }
    }
    assert!(
        healthy,
        "healthy callback must produce nonzero samples in both channels"
    );
    assert!(Arc::ptr_eq(
        &chain,
        &rt.adopted_sandbox_chain_for_test(id)
            .expect("initial adopted sandbox")
    ));
    let sequence = chain.input_submission_sequence_for_test();
    assert!(sequence > 0);
    let candidate = compiler
        .compile_reusing(
            &project,
            &media,
            2,
            &runtime.builtin_processor_pool(&project),
        )
        .unwrap();
    assert!(Arc::ptr_eq(
        &chain,
        &candidate.sandbox_chain_for_test(id).unwrap()
    ));
    let transport = chain.last_transport_for_test().expect("baseline transport");
    gate.rearm_for_test();
    // Calibrate both allocator operations on this thread, outside the callback.
    let allocation = assert_no_alloc::assert_no_alloc(|| Box::new(std::hint::black_box(42_u64)));
    assert!(
        assert_no_alloc::violation_count() > 0,
        "allocation audit calibration"
    );
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| drop(std::hint::black_box(allocation)));
    assert!(
        assert_no_alloc::violation_count() > 0,
        "free audit calibration"
    );
    assert_no_alloc::reset_violation_count();
    chain.arm_submission_barrier_for_test();
    thread::scope(|scope| {
        let _release = Release(Arc::clone(&chain));
        let handle = scope.spawn(|| {
            let input = SandboxBusBuffer::new(0, 2, 64);
            let output = SandboxBusBuffer::new(0, 2, 64);
            chain.process_bus_buffers_rt_block_with_transport(
                64,
                &[input],
                &[output],
                Some(&transport),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while !chain.submission_barrier_admitted_for_test() && Instant::now() < deadline {
            thread::yield_now();
        }
        assert!(chain.submission_barrier_admitted_for_test());
        assert_eq!(chain.input_submission_sequence_for_test(), sequence);
        runtime.publish(candidate);
        output.fill(1.0);
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        assert_eq!(assert_no_alloc::violation_count(), 0);
        assert_eq!(rt.active_generation_for_test(), Some(1));
        assert!(output.iter().all(|sample| *sample == 0.0));
        assert_eq!(chain.input_submission_sequence_for_test(), sequence);
        assert_eq!(chain.quiesce_watermark_for_test(), None);
        assert_eq!(
            runtime.activation_status().deferred_reason,
            Some(float_engine::ActivationDeferredReason::HelperTimeout)
        );
        chain.release_submission_barrier_for_test();
        handle.join().unwrap();
    });
    assert_eq!(chain.input_submission_sequence_for_test(), sequence + 1);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !gate.entered() && Instant::now() < deadline {
        thread::yield_now();
    }
    assert!(gate.entered(), "child must own the real slots");
    for _ in 0..3 {
        output.fill(1.0);
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        assert_eq!(assert_no_alloc::violation_count(), 0);
        assert_eq!(rt.active_generation_for_test(), Some(1));
        assert!(output.iter().all(|sample| *sample == 0.0));
        assert_eq!(chain.quiesce_watermark_for_test(), Some(sequence + 1));
        assert_eq!(chain.validated_watermark_for_test(), 0);
    }
    gate.release();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !chain.input_submission_completed_for_test() && Instant::now() < deadline {
        thread::yield_now();
    }
    assert!(
        chain.input_submission_completed_for_test(),
        "real child completion"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while rt.active_generation_for_test() != Some(2) && Instant::now() < deadline {
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        assert_eq!(assert_no_alloc::violation_count(), 0);
        thread::yield_now();
    }
    assert_eq!(rt.active_generation_for_test(), Some(2));
    assert!(Arc::ptr_eq(
        &chain,
        &rt.adopted_sandbox_chain_for_test(id)
            .expect("generation 2 adopted sandbox")
    ));
    assert_eq!(chain.validated_watermark_for_test(), sequence + 1);
    drop(rt);
    runtime.shutdown().unwrap();
}

#[cfg(unix)]
#[path = "support/activation_process_watchdog.rs"]
mod activation_process_watchdog;

#[cfg(unix)]
fn watchdog_fixture(suppress: bool, inject: bool) {
    #[cfg(target_os = "macos")]
    use activation_process_watchdog::HelperWatch;
    #[cfg(not(target_os = "macos"))]
    use activation_process_watchdog::helper_exited;
    use activation_process_watchdog::{Guard, snapshot};
    use std::io::{BufRead, BufReader, Write};
    use std::process::Command;
    use std::sync::mpsc;
    const MODE: &str = "FLOAT_GATE_PARENT_DEATH_FIXTURE";
    const SUPPRESS: &str = "FLOAT_GATE_SUPPRESS_PID_G3";
    if std::env::var_os(MODE).is_some() {
        let gate = SandboxQuiescenceTestGate::new().unwrap();
        let chain = SandboxGainChain::spawn_quiescence_test_tenant(
            std::env::var("FLOAT_PLUGIN_HOST").unwrap(),
            &gate,
        )
        .unwrap();
        let pid = chain.child_pid_for_test();
        let suppressed = std::env::var_os(SUPPRESS).is_some();
        if !suppressed {
            println!("HELPER_PID {pid} {}", gate.path().display());
            std::io::stdout().flush().unwrap();
        }
        let input = SandboxBusBuffer::new(0, 2, 64);
        let output = SandboxBusBuffer::new(0, 2, 64);
        chain.process_bus_buffers_rt_block(64, &[input], &[output]);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !gate.entered() && Instant::now() < deadline {
            thread::yield_now();
        }
        assert!(
            gate.entered(),
            "helper must own real input and output slots"
        );
        if suppressed {
            println!("SUPPRESSED_GATE {}", gate.path().display());
        } else {
            println!("GATE_READY {pid} {}", gate.path().display());
        }
        std::io::stdout().flush().unwrap();
        loop {
            thread::sleep(Duration::from_secs(1));
        }
    }
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args([
        "--exact",
        if inject {
            "watchdog_cleanup_survives_observer_error"
        } else if suppress {
            "watchdog_no_pid_message_cleanup"
        } else {
            "gated_child_exits_after_abrupt_parent_death"
        },
        "--nocapture",
    ])
    .env(MODE, "1");
    if suppress {
        cmd.env(SUPPRESS, "1");
    } else {
        cmd.env_remove(SUPPRESS);
    }
    let mut guard = Guard::spawn(cmd).unwrap();
    let stdout = guard.take_stdout().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.starts_with("HELPER_PID ")
                || line.starts_with("GATE_READY ")
                || line.starts_with("SUPPRESSED_GATE ")
            {
                let _ = tx.send(line);
            }
        }
    });
    let mut gate_path = None;
    // Keep product verdict separate so explicit cleanup always runs first.
    let verdict = (|| -> Result<(), String> {
        let rows = snapshot()?;
        let own = rows
            .iter()
            .find(|r| r.pid == std::process::id())
            .ok_or("missing test process")?;
        let parent = rows
            .iter()
            .find(|r| r.pid == guard.pgid())
            .ok_or("missing leader")?;
        if parent.pgid != guard.pgid() || own.pgid == guard.pgid() {
            return Err("group is not dedicated".into());
        }
        if suppress {
            let marker = rx
                .recv_timeout(Duration::from_secs(15))
                .map_err(|e| e.to_string())?;
            gate_path = Some(
                marker
                    .strip_prefix("SUPPRESSED_GATE ")
                    .ok_or("unexpected PID message")?
                    .to_string(),
            );
            let rows = snapshot()?;
            if rows
                .iter()
                .filter(|r| r.pgid == guard.pgid() && r.live())
                .count()
                < 2
            {
                return Err("gated helper not live in group".into());
            }
            if rx.recv_timeout(Duration::from_millis(300)).is_ok() {
                return Err("unexpected PID message".into());
            }
            return Ok(());
        }
        let message = rx
            .recv_timeout(Duration::from_secs(15))
            .map_err(|e| e.to_string())?;
        let mut f = message.split_whitespace();
        if f.next() != Some("HELPER_PID") {
            return Err("missing helper PID".into());
        }
        let pid: u32 = f
            .next()
            .ok_or("missing pid")?
            .parse()
            .map_err(|_| "bad pid")?;
        gate_path = Some(f.next().ok_or("missing gate")?.to_string());
        let ready = rx
            .recv_timeout(Duration::from_secs(10))
            .map_err(|e| e.to_string())?;
        if ready != format!("GATE_READY {pid} {}", gate_path.as_ref().unwrap()) {
            return Err("bad gate ready".into());
        }
        let rows = snapshot()?;
        let identity = rows
            .iter()
            .find(|r| r.pid == pid)
            .ok_or("missing helper")?
            .clone();
        if identity.ppid != guard.pgid() || identity.pgid != guard.pgid() || !identity.live() {
            return Err(format!("invalid helper: {identity:?}"));
        }
        if inject {
            return Ok(());
        }
        #[cfg(target_os = "macos")]
        let mut watch = HelperWatch::new(&identity)?;
        guard.kill_leader().map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut parent_zombie = false;
        let mut exited = false;
        while Instant::now() < deadline {
            let rows = snapshot()?;
            parent_zombie |= rows.iter().any(|r| r.pid == guard.pgid() && !r.live());
            #[cfg(target_os = "macos")]
            {
                exited |= watch.poll(&rows)?;
            }
            #[cfg(not(target_os = "macos"))]
            {
                exited |= helper_exited(&rows, &identity)?;
            }
            if parent_zombie && exited {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        if !parent_zombie || !exited {
            return Err(format!(
                "parent zombie={parent_zombie}, helper exited={exited}"
            ));
        }
        Ok(())
    })();
    if inject {
        let started = Instant::now();
        let cleanup =
            guard.cleanup_with_observer(|| Err("injected persistent observer failure".into()));
        let reaped = guard.is_reaped();
        let rows = snapshot().unwrap();
        let remaining = rows.iter().any(|r| r.pgid == guard.pgid() && r.live());
        // Preserve the original guard to clean up the RED case before assertions.
        if !reaped {
            let _ = guard.cleanup();
        }
        if let Some(path) = gate_path {
            let _ = std::fs::remove_file(path);
        }
        verdict.expect("live gated helper precondition");
        assert!(
            cleanup
                .unwrap_err()
                .contains("injected persistent observer failure")
        );
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(
            reaped,
            "injected observer error must not prevent leader reap; live group={remaining}"
        );
        assert!(!remaining, "independent healthy snapshot found live group");
        return;
    }
    let cleanup = guard.cleanup();
    if let Some(path) = gate_path {
        let _ = std::fs::remove_file(path);
    }
    eprintln!("watchdog cleanup: {cleanup:?}; verdict: {verdict:?}");
    let report = cleanup.expect("cleanup must be verified");
    assert!(report.no_live_members && report.reaped);
    if let Err(error) = report.signal {
        eprintln!("group kill result (not exit evidence): {error}");
    }
    verdict.expect("watchdog product verdict");
}

#[cfg(unix)]
#[test]
fn gated_child_exits_after_abrupt_parent_death() {
    watchdog_fixture(false, false);
}
#[cfg(unix)]
#[test]
fn watchdog_no_pid_message_cleanup() {
    watchdog_fixture(true, false);
}
#[cfg(unix)]
#[test]
fn watchdog_observer_fails_closed() {
    use activation_process_watchdog::{parse, run};
    use std::process::Command;
    assert!(parse(b"", std::process::id()).is_err());
    assert!(parse(b"malformed row\n", std::process::id()).is_err());
    assert!(parse(b"\xff", std::process::id()).is_err());
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "exit 9"]);
    assert!(run(command).is_err());
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "yes x | head -c 200000; printf stderr >&2"]);
    assert_eq!(run(command).unwrap().len(), 200000);
}

#[cfg(unix)]
#[test]
fn watchdog_cleanup_survives_observer_error() {
    watchdog_fixture(false, true);
}
