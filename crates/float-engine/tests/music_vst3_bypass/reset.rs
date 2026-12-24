//! Edits right after a seek or stop, with a child that resets like a native one.
//!
//! Such a child drops the block that carries the new timeline epoch, so that
//! block never gets a receipt. The test thread is the only callback driver.
use super::*;
use float_engine::{EngineServiceError, RtProcessor};
use float_plugin_sandbox::{SandboxGainChain, SandboxQuiescenceTestGate};

const FRAMES: usize = BLOCK as usize;
const TARGET: u64 = 20_480;
const RESETTING: &str = "vst3:dev.floatdaw.sandbox-reset-test";
const NEVER_RESETS: &str = "vst3:dev.floatdaw.sandbox-gain-test";
const OTHER: u128 = 900;
const CHANGES: [&str; 3] = ["seek", "stop", "stop+play"];

fn instance(id: u128) -> InstanceId {
    InstanceId::from_uuid(uid(id))
}

fn sample(position: usize) -> f32 {
    ((position * 37) % 4093 + 1) as f32 / 16_384.0
}

fn insert(track: u128, id: u128, plugin: &str) -> Command {
    Command::InsertEffect(InsertEffect {
        track: TrackId::from_uuid(uid(track)),
        instance: instance(id),
        plugin_id: plugin.into(),
        at: 0,
    })
}

fn level(value: f64) -> Command {
    Command::SetEffectParam(SetEffectParam {
        instance: instance(FIXTURE_INSTANCE),
        param_id: "vst3:0".into(),
        value,
    })
}

fn apply(service: &mut EngineService, command: Command) -> Result<(), EngineServiceError> {
    service
        .apply_batch(Batch::new("edit", vec![command]), context(1))
        .map(|_| ())
}

fn policy() -> CommandPolicy {
    CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16)
}

fn render(rt: &mut RtProcessor) -> Vec<f32> {
    let mut block = vec![0.0; FRAMES * 2];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut block));
    assert_eq!(assert_no_alloc::violation_count(), 0);
    block
}

/// One callback whose request every child answers.
fn callback(rt: &mut RtProcessor) -> Vec<f32> {
    let block = render(rt);
    let start = std::time::Instant::now();
    for id in [FIXTURE_INSTANCE, OTHER] {
        while rt.sandbox_submission_completed_for_test(instance(id)) == Some(false) {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "child did not finish"
            );
            std::thread::yield_now();
        }
    }
    block
}

// Exactly one callback. Another submission would hide the dropped final packet.
fn reset_callback(rt: &mut RtProcessor) {
    let ids = [FIXTURE_INSTANCE, OTHER];
    let before = ids.map(|id| {
        rt.sandbox_submission_sequence_for_test(instance(id))
            .unwrap()
    });
    render(rt);
    let start = std::time::Instant::now();
    for (id, sequence) in ids.into_iter().zip(before) {
        assert_eq!(
            rt.sandbox_submission_sequence_for_test(instance(id)),
            Some(sequence + 1)
        );
        while rt.sandbox_reset_completed_for_test(instance(id)) != Some(true) {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "reset did not complete: {id}"
            );
            std::thread::yield_now();
        }
    }
}

fn playing(plugin: &str) -> (EngineService, RtProcessor) {
    let mut service = service((0..65_536).map(sample).collect());
    service.set_plugin_block_frames(FRAMES).unwrap();
    apply(&mut service, insert(WET, FIXTURE_INSTANCE, plugin)).unwrap();
    apply(&mut service, insert(DRY, OTHER, plugin)).unwrap();
    assert!(service.transport().play());
    let mut rt = service.take_rt_processor().unwrap();
    for _ in 0..8 {
        callback(&mut rt);
    }
    (service, rt)
}

fn change_transport(service: &EngineService, change: &str) {
    let transport = service.transport();
    if change == "seek" {
        assert!(transport.seek(TARGET));
        return;
    }
    transport.stop();
    if change == "stop+play" {
        assert!(transport.play());
    }
}

/// Every published graph is adopted, and both tracks play in place at `gain`.
fn assert_in_place(name: &str, service: &EngineService, rt: &mut RtProcessor, gain: f32) {
    if !service.transport().is_playing() {
        assert!(service.transport().play());
        // Play after the acknowledged stop can also return a normal response.
        render(rt);
    }
    for _ in 0..8 {
        callback(rt);
    }
    let status = service.activation_status();
    assert_eq!(
        status.callback_active_generation,
        Some(status.published_generation),
        "{name} {status:?}"
    );
    for _ in 0..4 {
        let at = service.transport().position() as usize;
        for (offset, frame) in callback(rt).chunks_exact(2).enumerate() {
            let expected = sample(at + offset - FRAMES);
            assert!(
                (frame[0] - expected).abs() < 1e-4 && (frame[1] - expected * gain).abs() < 1e-4,
                "{name} offset={offset} {frame:?} != {expected} gain={gain}"
            );
        }
    }
}

/// The dropped block never gets a receipt. Once the child has finished its reset
/// nothing is pending, so the first attempt of every edit must pass.
#[test]
fn edits_pass_right_after_a_reset() {
    for change in CHANGES {
        for edit in ["other track", "insert before", "undo", "recreate"] {
            let name = format!("{change} {edit}");
            let (mut service, mut rt) = playing(RESETTING);
            if edit == "undo" {
                apply(&mut service, insert(WET, 777, "builtin:float.eq")).unwrap();
                callback(&mut rt);
            }
            change_transport(&service, change);
            reset_callback(&mut rt);
            let result = match edit {
                "other track" => apply(&mut service, insert(DRY, 777, "builtin:float.eq")),
                "insert before" => apply(&mut service, insert(WET, 777, "builtin:float.eq")),
                "undo" => service.undo(&policy(), true).map(|_| ()),
                _ => service
                    .reinstantiate_plugin(Some(instance(OTHER)))
                    .map(|_| ()),
            };
            assert!(result.is_ok(), "{name} {result:?}");
            assert_in_place(&name, &service, &mut rt, 1.0);
        }
    }
}

/// The sequence ADR-0143 recorded as failing: two edits of one key, stop, one
/// callback, Undo, Redo. Model, child value and sound must agree after each move.
#[test]
fn repeated_parameter_edit_can_be_undone_right_after_a_stop() {
    let (mut service, mut rt) = playing(RESETTING);
    for value in [0.25, 0.5] {
        apply(&mut service, level(value)).unwrap();
        callback(&mut rt);
    }
    let model = |service: &EngineService| {
        service
            .project()
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .find(|effect| effect.id() == instance(FIXTURE_INSTANCE))
            .unwrap()
            .params()
            .values()
            .copied()
            .collect::<Vec<_>>()
    };
    for (name, redo, value) in [("undo", false, 0.25), ("redo", true, 0.5)] {
        service.transport().stop();
        reset_callback(&mut rt);
        let moved = if redo {
            service.redo(&policy(), true)
        } else {
            service.undo(&policy(), true)
        };
        assert!(moved.is_ok(), "{name} {:?}", moved.err());
        assert_eq!(model(&service), [value], "{name}");
        // The level of the wet track is the child's own value.
        assert_in_place(name, &service, &mut rt, value as f32);
    }
}

/// A child that never resets reports the new epoch as an input gap. Nothing
/// proves that its last output is complete, so edits stay refused.
#[test]
fn child_that_never_resets_keeps_refusing_edits_after_a_stop() {
    let (mut service, mut rt) = playing(NEVER_RESETS);
    service.transport().stop();
    for callbacks in 1..=4 {
        callback(&mut rt);
        let published = service.activation_status().published_generation;
        let result = apply(&mut service, insert(DRY, 777, "builtin:float.eq"));
        assert!(
            matches!(
                result,
                Err(EngineServiceError::GraphActivationRecoveryRequired)
            ),
            "callbacks={callbacks} {result:?}"
        );
        assert_eq!(service.activation_status().published_generation, published);
    }
}

/// No callback between the observations: only admission can consume the answer.
#[test]
fn admitted_edit_discards_only_the_replaced_streams_output() {
    let (mut service, rt) = playing(NEVER_RESETS);
    let ready = |id| rt.sandbox_output_ready_for_test(instance(id)).unwrap();
    assert!(ready(FIXTURE_INSTANCE) && ready(OTHER));
    apply(&mut service, insert(WET, 777, "builtin:float.eq")).unwrap();
    assert!(!ready(FIXTURE_INSTANCE));
    assert!(ready(OTHER));
}

/// A refused edit must not use up the answer another child already gave: the
/// next attempt, without a callback in between, still has to find it.
#[test]
fn refused_edit_leaves_other_children_ready_for_a_retry() {
    let _serial = GATE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let gate = SandboxQuiescenceTestGate::new().unwrap();
    SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(gate.path()));
    let mut service = service((0..65_536).map(sample).collect());
    service.set_plugin_block_frames(FRAMES).unwrap();
    apply(&mut service, insert(WET, FIXTURE_INSTANCE, NEVER_RESETS)).unwrap();
    // A lost answer falls back to the dry signal, so the child must change the level.
    apply(&mut service, level(0.5)).unwrap();
    apply(
        &mut service,
        insert(DRY, OTHER, "vst3:dev.floatdaw.sandbox-quiescence-test"),
    )
    .unwrap();
    SandboxGainChain::set_quiescence_test_gate_path_for_test(None);
    assert!(service.transport().play());
    let mut rt = service.take_rt_processor().unwrap();
    render(&mut rt);
    let start = std::time::Instant::now();
    while !gate.entered()
        || rt.sandbox_submission_completed_for_test(instance(FIXTURE_INSTANCE)) != Some(true)
    {
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::yield_now();
    }
    // Inserting before the finished child gives it a new FIFO.
    for attempt in 0..3 {
        let result = apply(&mut service, insert(WET, 777, "builtin:float.eq"));
        assert!(
            matches!(
                result,
                Err(EngineServiceError::GraphActivationNotAdmissible)
            ),
            "attempt={attempt} {result:?}"
        );
    }
    // The old graph keeps playing after a refusal. The finished child answered
    // the previous block, so this block must carry exactly that sound.
    let at = service.transport().position() as usize;
    for (offset, frame) in render(&mut rt).chunks_exact(2).enumerate() {
        let expected = 0.5 * sample(at + offset - FRAMES);
        assert!(
            (frame[1] - expected).abs() < 1e-4,
            "offset={offset} {frame:?} != {expected}"
        );
    }
    gate.release();
    apply(&mut service, insert(WET, 777, "builtin:float.eq")).unwrap();
    assert_in_place("retry", &service, &mut rt, 0.5);
}
