use super::*;

#[cfg(unix)]
#[test]
#[ignore = "requires protocol child; active native automation and owned PID pause"]
fn music_joint_native_automation_paused_child_adoption_recovery() {
    let _host = use_fixture_host();
    let bundle = FixtureBundle::new("257");
    let source: Vec<f32> = (0..16384).map(|i| (i % 197 + 1) as f32 / 1024.0).collect();
    let mut service = service(source.clone());
    service
        .apply_batch(
            Batch::new("insert", vec![insert_fixture(&bundle), gain(0.5)]),
            context(1),
        )
        .unwrap();
    let backend = std::env::var("FLOAT_TEST_FIXTURE_BACKEND").unwrap_or_else(|_| "vst3".into());
    let target = format!("{}:{backend}:0", uid(FIXTURE_INSTANCE));
    let point = |at, value| {
        Command::AddAutomationPoint(float_core::AddAutomationPoint {
            target: target.clone(),
            at: ClipPlacement::Absolute {
                start: SampleTime::new(at).unwrap(),
            },
            value,
            curve: Some(float_core::CurveShape::Hold),
        })
    };
    service
        .apply_batch(
            Batch::new(
                "active native lane",
                vec![point(0, 0.25), point(37, 0.5), point(1700, 0.75)],
            ),
            context(2),
        )
        .unwrap();
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = [0.0; 256];
    for _ in 0..12 {
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        std::thread::sleep(Duration::from_millis(20));
    }
    let paused = PausedChild::new(&bundle);
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
    assert_eq!(
        rt.sandbox_submission_completed_for_test(InstanceId::from_uuid(uid(FIXTURE_INSTANCE))),
        Some(false)
    );
    service
        .apply_batch(
            Batch::new("lane edit while owned child paused", vec![point(2000, 0.6)]),
            context(3),
        )
        .unwrap();
    let before = service.project().clone();
    let frozen = service.transport().position();
    for _ in 0..3 {
        let start = std::time::Instant::now();
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        assert!(start.elapsed() < Duration::from_millis(100));
        assert_eq!(assert_no_alloc::violation_count(), 0);
    }
    drop(paused);
    for block in 0..24 {
        std::thread::sleep(Duration::from_millis(20));
        let position = service.transport().position() as usize;
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        if block >= 16 {
            let status = service.activation_status();
            assert_eq!(
                status.callback_active_generation,
                Some(status.published_generation),
                "{status:?}"
            );
            for (offset, frame) in output.chunks_exact(2).enumerate() {
                let content = position + offset - 257 - BLOCK as usize;
                let gain = if content < 37 {
                    0.25
                } else if content < 1700 {
                    0.5
                } else if content < 2000 {
                    0.75
                } else {
                    0.6
                };
                assert!(
                    (frame[0] - source[content]).abs() < 1e-6,
                    "source must advance after recovery"
                );
                assert!(
                    (frame[1] - source[content] * gain).abs() < 1e-6,
                    "native lane state must recover, not stale PCM"
                );
            }
        }
    }
    assert!(service.transport().position() > frozen);
    assert_eq!(
        service.project(),
        &before,
        "recovery must not mutate document/history"
    );
    service.transport().stop();
    for _ in 0..8 {
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        std::thread::sleep(Duration::from_millis(25));
    }
    drop(rt);
    let dir = tempfile::tempdir().unwrap();
    let saved = service
        .save_project(dir.path(), "joint-native-recovery")
        .unwrap();
    eprintln!(
        "joint saved {saved:?}; health {:?}",
        service.snapshot().plugin_health()
    );
    assert!(
        !saved.plugin_state_capture_incomplete && !saved.plugin_state_capture_deferred,
        "generated native events must not leave manual-control uncertainty"
    );
    service.shutdown().unwrap();
}

#[cfg(unix)]
struct PausedChild(String);
#[cfg(unix)]
impl PausedChild {
    fn new(bundle: &FixtureBundle) -> Self {
        let pid = std::fs::read_to_string(bundle.0.join("child.pid")).unwrap();
        assert!(pid.trim().parse::<u32>().unwrap() > 1);
        assert!(
            std::process::Command::new("/bin/kill")
                .args(["-STOP", pid.trim()])
                .status()
                .unwrap()
                .success()
        );
        Self(pid)
    }
}
#[cfg(unix)]
impl Drop for PausedChild {
    fn drop(&mut self) {
        let _ = std::process::Command::new("/bin/kill")
            .args(["-CONT", self.0.trim()])
            .status();
    }
}

#[cfg(unix)]
#[test]
#[ignore = "requires protocol child; pauses only its recorded PID"]
fn music_vst3_paused_child_resume_has_no_stale_pcm() {
    let _host = use_fixture_host();
    let bundle = FixtureBundle::new("257");
    let source: Vec<f32> = (0..16384).map(|i| (i % 197 + 1) as f32 / 1024.0).collect();
    let mut service = service(source.clone());
    service
        .apply_batch(
            Batch::new("insert", vec![insert_fixture(&bundle), gain(0.5)]),
            context(1),
        )
        .unwrap();
    service
        .apply_batch(Batch::new("bypass", vec![enable(false)]), context(2))
        .unwrap();
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    for _ in 0..12 {
        rt.process(&mut [0.0; BLOCK as usize * 2]);
        std::thread::sleep(Duration::from_millis(20));
    }
    let paused = PausedChild::new(&bundle);
    // An actual request is now owned by the paused child, not a fake counter.
    let mut output = [0.0; BLOCK as usize * 2];
    rt.process(&mut output);
    assert!(
        output.iter().any(|sample| *sample != 0.0),
        "bypass still supplies warmed dry"
    );
    assert_eq!(
        rt.sandbox_submission_completed_for_test(InstanceId::from_uuid(uid(FIXTURE_INSTANCE))),
        Some(false)
    );
    service
        .apply_batch(Batch::new("resume", vec![enable(true)]), context(3))
        .unwrap();
    let frozen = service.transport().position();
    for _ in 0..3 {
        assert_no_alloc::reset_violation_count();
        let start = std::time::Instant::now();
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "callback must not wait for the stopped owned child"
        );
        assert_eq!(assert_no_alloc::violation_count(), 0);
        assert!(output.iter().all(|sample| *sample == 0.0));
        assert_eq!(service.transport().position(), frozen);
    }
    assert!(service.activation_status().deferred_reason.is_some());
    drop(paused);
    for block in 0..16 {
        std::thread::sleep(Duration::from_millis(20));
        let position = service.transport().position() as usize;
        rt.process(&mut output);
        if block >= 12 {
            let status = service.activation_status();
            assert_eq!(
                status.callback_active_generation,
                Some(status.published_generation),
                "{status:?}"
            );
            for (offset, frame) in output.chunks_exact(2).enumerate() {
                let expected = source[position + offset - 257 - BLOCK as usize];
                assert!((frame[0] - expected).abs() < 1e-6);
                assert!(
                    (frame[1] - expected * 0.5).abs() < 1e-6,
                    "stale wet {frame:?}"
                );
            }
        }
    }
}
