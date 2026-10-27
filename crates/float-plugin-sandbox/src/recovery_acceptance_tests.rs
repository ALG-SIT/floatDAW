use super::*;

const FRAMES: usize = 64;
const FIXED_DELAY: usize = 17;
const GAIN: f32 = 0.625;

fn wait_until(label: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < deadline, "{label}");
        std::thread::yield_now();
    }
}

fn distinct_input(block: usize) -> (Vec<f32>, Vec<f32>) {
    let left = (0..FRAMES)
        .map(|frame| 0.11 + ((block * FRAMES + frame) % 97) as f32 * 0.003)
        .collect();
    let right = (0..FRAMES)
        .map(|frame| -0.23 - ((block * FRAMES + frame) % 89) as f32 * 0.004)
        .collect();
    (left, right)
}

fn samples(buffer: &SandboxBusBuffer) -> (Vec<u32>, Vec<u32>) {
    (
        buffer.left()[..FRAMES]
            .iter()
            .map(|sample| sample.load(Ordering::Relaxed))
            .collect(),
        buffer.right()[..FRAMES]
            .iter()
            .map(|sample| sample.load(Ordering::Relaxed))
            .collect(),
    )
}

// Independent sample indexing, not a second FixedDelay implementation. The
// input list contains ONLY blocks the actual child processed: rejected render
// time is deliberately absent (freeze state, not zero-render or tail advance).
fn expected_child_block(processed: &[(Vec<f32>, Vec<f32>)], index: usize) -> (Vec<u32>, Vec<u32>) {
    let sample_at = |channel: usize, frame: usize| {
        (index * FRAMES + frame)
            .checked_sub(FIXED_DELAY)
            .map_or(0.0, |source| {
                let pair = &processed[source / FRAMES];
                if channel == 0 {
                    pair.0[source % FRAMES] * GAIN
                } else {
                    pair.1[source % FRAMES] * GAIN
                }
            })
            .to_bits()
    };
    (
        (0..FRAMES).map(|f| sample_at(0, f)).collect(),
        (0..FRAMES).map(|f| sample_at(1, f)).collect(),
    )
}

fn process_context(
    chain: &SandboxGainChain,
    input: &SandboxBusBuffer,
    output: &SandboxBusBuffer,
    pair: &(Vec<f32>, Vec<f32>),
    render_start: u64,
) -> SandboxBusBlock {
    for frame in 0..FRAMES {
        input.left()[frame].store(pair.0[frame].to_bits(), Ordering::Relaxed);
        input.right()[frame].store(pair.1[frame].to_bits(), Ordering::Relaxed);
    }
    chain.process_bus_buffers_rt_block_with_context(
        FRAMES,
        std::slice::from_ref(input),
        std::slice::from_ref(output),
        SandboxBlockContext {
            session_id: chain.ipc_session_id(),
            stream_epoch: 7,
            transport_epoch: 0,
            plan_revision: 3,
            state_epoch: 5,
            render_start,
            delivery_render_start: render_start + FRAMES as u64,
        },
    )
}

#[test]
fn spawned_fixed_delay_history_survives_refused_interval_and_ack_waits_for_receipt() {
    let host = discover_host_binary().expect("same-worktree rebuilt helper required");
    let chain = SandboxGainChain::spawn(host, FIXED_DELAY as u32).expect("spawn gain helper");
    assert!(chain.has_child_process());
    assert_eq!(
        chain
            .transport
            .child_delay_samples()
            .load(Ordering::Acquire),
        FIXED_DELAY as u32
    );
    assert!(chain.push_parameter_event(SandboxParameterEvent {
        sample_offset: 0,
        parameter_id: 0,
        value: f64::from(GAIN)
    }));
    let input = SandboxBusBuffer::new(0, 2, chain.block_frames());
    let output = SandboxBusBuffer::new(0, 2, chain.block_frames());
    let mut processed = Vec::new();
    // Child completion is awaited outside the normal process callback, so
    // logical callbacks cannot fabricate an input gap while the child is busy.
    for block in 0..5 {
        let pair = distinct_input(block);
        let result = process_context(&chain, &input, &output, &pair, (block * FRAMES) as u64);
        if block == 0 {
            assert!(!result.ready);
        } else {
            assert!(result.ready, "healthy block {block}");
            assert_eq!(
                samples(&output),
                expected_child_block(&processed, block - 1),
                "healthy block {block}"
            );
        }
        processed.push(pair);
        wait_until("healthy child completion", || {
            chain.input_submission_completed_for_test()
        });
    }
    let before_generation = chain.recovery_generation.load(Ordering::Acquire);
    assert!(
        !chain
            .reject_context_interval(FRAMES, std::slice::from_ref(&output))
            .ready
    );
    assert_eq!(
        chain.input_submission_sequence_for_test(),
        5,
        "refusal publishes no input"
    );
    wait_until("broker did not acknowledge recovery", || {
        chain.recovery_ready()
    });
    assert_eq!(
        chain.recovery_generation.load(Ordering::Acquire),
        before_generation + 1
    );
    assert_eq!(chain.recovery_watermark_for_test(), 5);
    assert!(chain.recovery_pending(), "ACK alone is not recovery");
    assert_eq!(chain.recovery_phase.load(Ordering::Acquire), RECOVERY_ARMED);

    let resumed = distinct_input(9);
    let result = process_context(&chain, &input, &output, &resumed, (FRAMES * 6) as u64);
    assert!(
        !result.ready,
        "old receipt was drained, not delivered across gap"
    );
    assert_eq!(
        chain.recovery_phase.load(Ordering::Acquire),
        RECOVERY_AWAITING_RECEIPT
    );
    processed.push(resumed);
    wait_until("first resumed real child completion", || {
        chain.input_submission_completed_for_test()
    });
    assert!(
        chain.recovery_pending(),
        "completion outside callback is not adoption"
    );
    let receipt = chain
        .transport
        .read_output_header(6 % SANDBOX_RING_BLOCKS)
        .unwrap();
    assert_eq!(receipt.request_id, 6);
    assert_eq!(receipt.status, 0);
    assert_eq!(receipt.session_id, chain.ipc_session_id());
    assert_eq!(
        (
            receipt.stream_epoch,
            receipt.transport_epoch,
            receipt.plan_revision,
            receipt.state_epoch
        ),
        (7, 0, 3, 5)
    );
    assert_eq!(receipt.input_render_start, (FRAMES * 6) as u64);
    assert_eq!(receipt.frames, FRAMES as u32);
    // First post-gap child block contains 17 samples of pre-gap history at the
    // SAME gain. A reset-history control has zeros there, not a different gain.
    let expected = expected_child_block(&processed, 5);
    let reset = expected_child_block(&[distinct_input(9)], 0);
    for channel in 0..2 {
        let (continuous, fresh) = if channel == 0 {
            (&expected.0, &reset.0)
        } else {
            (&expected.1, &reset.1)
        };
        assert!(
            continuous[..FIXED_DELAY]
                .iter()
                .all(|bits| f32::from_bits(*bits) != 0.0)
        );
        assert_ne!(&continuous[..FIXED_DELAY], &fresh[..FIXED_DELAY]);
        assert_eq!(&continuous[FIXED_DELAY..], &fresh[FIXED_DELAY..]);
    }
    for block in 7..10 {
        let next = distinct_input(block + 3);
        let result = process_context(&chain, &input, &output, &next, (block * FRAMES) as u64);
        assert!(result.ready, "post-gap receipt at block {block}");
        assert!(!chain.recovery_pending());
        assert_eq!(
            samples(&output),
            expected_child_block(&processed, processed.len() - 1),
            "every resumed stereo frame at block {block}"
        );
        if block == 7 {
            assert_eq!(samples(&output), expected);
            assert_ne!(samples(&output), reset);
            assert_eq!(
                chain
                    .strict_receipt_certificate
                    .sequence
                    .load(Ordering::Acquire),
                6
            );
        }
        processed.push(next);
        wait_until("resumed child completion", || {
            chain.input_submission_completed_for_test()
        });
    }
}

#[cfg(unix)]
#[path = "recovery_broker_acceptance_tests.rs"]
mod broker_tests;
