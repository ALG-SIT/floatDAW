use super::*;
use float_engine::{PluginHealth, RtProcessor};
use float_plugin_sandbox::{SandboxGainChain, SandboxQuiescenceTestGate};
use std::time::Instant;

const GAIN: &str = "vst3:dev.floatdaw.sandbox-gain-test";

fn id() -> InstanceId {
    InstanceId::from_uuid(uid(FIXTURE_INSTANCE))
}

fn insert(track: u128, instance: u128, plugin: &str, at: usize) -> Batch {
    Batch::new(
        "insert",
        vec![Command::InsertEffect(InsertEffect {
            track: TrackId::from_uuid(uid(track)),
            instance: InstanceId::from_uuid(uid(instance)),
            plugin_id: plugin.into(),
            at,
        })],
    )
}

fn playing(plugin: &str) -> (EngineService, RtProcessor) {
    let mut s = service(
        (0..65536)
            .map(|i| {
                if i == 8192 {
                    0.5
                } else if i % 4096 == 2048 {
                    0.25
                } else {
                    0.0
                }
            })
            .collect(),
    );
    s.set_plugin_block_frames(128).unwrap();
    s.apply_batch(insert(WET, FIXTURE_INSTANCE, plugin, 0), context(1))
        .unwrap();
    assert_eq!(
        s.snapshot().plugin_health()[0].health,
        PluginHealth::Available
    );
    s.transport().play();
    let rt = s.take_rt_processor().unwrap();
    (s, rt)
}

fn wait(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
}

fn callback(rt: &mut RtProcessor, block: &mut [f32]) {
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| rt.process(block));
    assert_eq!(assert_no_alloc::violation_count(), 0);
}

fn arrivals(rt: &mut RtProcessor, frames: usize) -> [Vec<(usize, f32)>; 2] {
    let mut data = vec![0.; 8192 * 2];
    for block in data.chunks_exact_mut(frames * 2) {
        callback(rt, block);
        wait(|| rt.sandbox_submission_completed_for_test(id()) == Some(true));
    }
    assert!(data.iter().all(|x| x.is_finite()));
    std::array::from_fn(|ch| {
        data.chunks_exact(2)
            .enumerate()
            .filter(|(_, x)| x[ch].abs() > 1e-6)
            .map(|(i, x)| (i, x[ch]))
            .collect()
    })
}

fn check(frames: usize, edit: impl FnOnce(&mut EngineService)) {
    let (mut s, mut rt) = playing(GAIN);
    let before = arrivals(&mut rt, 128);
    edit(&mut s);
    let after = arrivals(&mut rt, frames);
    let later = arrivals(&mut rt, frames);
    eprintln!("before={before:?} after={after:?} later={later:?}");
    for (pair, delay, boundary) in [
        (before, 128, false),
        (after, frames, true),
        (later, frames, false),
    ] {
        let mut expected = vec![(2048 + delay, 0.25), (6144 + delay, 0.25)];
        if boundary {
            // Graph activation fades in the impulse at the edit sample.
            // Use its dry amplitude, not the unfaded input, as the reference.
            let amplitude = pair[0][0].1;
            assert!(amplitude > 0.0 && amplitude <= 0.5);
            expected.insert(0, (delay, amplitude));
        }
        for channel in pair {
            assert_eq!(channel, expected);
        }
    }
}

#[test]
fn requantum() {
    check(64, |s| {
        assert!(s.set_plugin_block_frames(64).unwrap());
    });
}
#[test]
fn insert_before() {
    check(128, |s| {
        s.apply_batch(insert(WET, 777, "builtin:float.eq", 0), context(2))
            .unwrap();
    });
}
#[test]
fn insert_after() {
    check(128, |s| {
        s.apply_batch(insert(WET, 777, "builtin:float.eq", 1), context(2))
            .unwrap();
    });
}
#[test]
fn other_track() {
    check(128, |s| {
        s.apply_batch(insert(DRY, 777, "builtin:float.eq", 0), context(2))
            .unwrap();
    });
}
#[test]
fn bypass() {
    check(128, |s| {
        s.apply_batch(Batch::new("off", vec![enable(false)]), context(2))
            .unwrap();
    });
}
#[test]
fn buffer_growth() {
    check(256, |s| {
        assert!(s.set_plugin_block_frames(256).unwrap());
    });
}

#[test]
fn crashed_child_does_not_block_another_track() {
    let _serial = GATE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let gate = SandboxQuiescenceTestGate::new().unwrap();
    SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(gate.path()));
    let (mut s, mut rt) = playing("vst3:dev.floatdaw.sandbox-quiescence-test");
    let mut block = [0.; 256];
    callback(&mut rt, &mut block);
    wait(|| gate.entered());
    wait(|| {
        callback(&mut rt, &mut block);
        s.snapshot().plugin_health()[0].health == PluginHealth::BypassedUnhealthy
    });
    let edit = || insert(DRY, 777, "builtin:float.eq", 0);
    let start = Instant::now();
    let err = s.apply_batch(edit(), context(2)).unwrap_err();
    eprintln!("unhealthy: {err} {:?}", start.elapsed());
    assert!(matches!(
        err,
        float_engine::EngineServiceError::GraphActivationNotAdmissible
    ));
    assert!(s.kill_sandbox_child_for_test(id()));
    wait(|| s.snapshot().plugin_health()[0].health == PluginHealth::Crashed);
    let start = Instant::now();
    let result = s.apply_batch(edit(), context(3));
    eprintln!("crashed: {:?} {:?}", result.as_ref().err(), start.elapsed());
    result.unwrap();
    assert_both_tracks_continue(&s, &mut rt);
}

/// A helper that must be recreated, because it never acknowledged the epoch of
/// the last seek, stops holding other tracks once its process is gone.
#[test]
fn crashed_child_awaiting_recreation_does_not_block_another_track() {
    let (mut s, mut rt) = playing(GAIN);
    arrivals(&mut rt, 128);
    assert!(s.transport().seek(1024));
    arrivals(&mut rt, 128);
    let edit = || insert(DRY, 777, "builtin:float.eq", 0);
    assert!(matches!(
        s.apply_batch(edit(), context(2)).unwrap_err(),
        float_engine::EngineServiceError::GraphActivationRecoveryRequired
    ));
    assert!(s.kill_sandbox_child_for_test(id()));
    wait(|| s.snapshot().plugin_health()[0].health == PluginHealth::Crashed);
    s.apply_batch(edit(), context(3)).unwrap();
    assert_both_tracks_continue(&s, &mut rt);
}

/// The dead child's track continues as dry audio at the unchanged PDC position.
fn assert_both_tracks_continue(s: &EngineService, rt: &mut RtProcessor) {
    let mut block = [0.; 256];
    // The first block holds the activation fade. The seek returns to the source
    // region however long the health change took.
    callback(rt, &mut block);
    assert!(s.transport().seek(1024));
    callback(rt, &mut block);
    let start = s.transport().position() as usize;
    let mut data = vec![0.; 8192 * 2];
    for block in data.chunks_exact_mut(256) {
        callback(rt, block);
    }
    let expected: Vec<_> = (0..8192)
        .filter_map(|i| match (start + i).checked_sub(128)? {
            8192 => Some((i, 0.5)),
            source if source % 4096 == 2048 => Some((i, 0.25)),
            _ => None,
        })
        .collect();
    assert!(expected.len() >= 2);
    for ch in 0..2 {
        let heard: Vec<_> = data
            .chunks_exact(2)
            .enumerate()
            .filter(|(_, x)| x[ch].abs() > 1e-6)
            .map(|(i, x)| (i, x[ch]))
            .collect();
        assert_eq!(heard, expected, "channel {ch} from {start}");
    }
    assert_eq!(
        s.snapshot().plugin_health()[0].health,
        PluginHealth::Crashed
    );
}
