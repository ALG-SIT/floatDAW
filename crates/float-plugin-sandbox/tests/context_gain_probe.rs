//! Cross-process context-gain probe contract tests.

use std::path::Path;
use std::sync::atomic::Ordering;

use float_plugin_sandbox::{
    SandboxBlockContext, SandboxBusBuffer, SandboxGainChain, SandboxOfflineBlockOutcome,
    SandboxParameterEvent, SandboxPrepareOptions, TRANSPORT_FLAG_PLAYING, TRANSPORT_FLAG_VALID,
    protocol_v2::SubspanRecord,
};

fn host_binary() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_float-plugin-host"))
}

fn render(spans: &[SubspanRecord]) -> Vec<(f32, f32)> {
    let options = SandboxPrepareOptions {
        max_block_frames: float_plugin_sandbox::DEFAULT_SANDBOX_BLOCK_FRAMES,
        ..SandboxPrepareOptions::default()
    };
    let chain = SandboxGainChain::spawn_tenant_with_options(
        host_binary(),
        "builtin-test:dev.floatdaw.sandbox-context-gain",
        0,
        options,
    )
    .unwrap();
    let input = [SandboxBusBuffer::new(0, 2, chain.block_frames())];
    let output = [SandboxBusBuffer::new(0, 2, chain.block_frames())];
    for (offset, value) in [(0, 0.25), (24, 0.75), (63, 0.5)] {
        assert!(chain.push_parameter_event(SandboxParameterEvent {
            sample_offset: offset,
            parameter_id: 0,
            value,
        }));
    }
    let start = chain.input_submission_sequence_for_test();
    for frame in 0..64 {
        input[0].left()[frame].store((frame as f32 + 1.0).to_bits(), Ordering::Relaxed);
        input[0].right()[frame].store((0.5 - frame as f32 * 0.25).to_bits(), Ordering::Relaxed);
    }
    let context = SandboxBlockContext {
        session_id: chain.ipc_session_id(),
        stream_epoch: 7,
        transport_epoch: 1,
        plan_revision: 2,
        state_epoch: 3,
        render_start: 0,
        delivery_render_start: 64,
    };
    chain.push_transport_info(float_plugin_sandbox::SandboxTransportInfo {
        timeline_epoch: 1,
        ..float_plugin_sandbox::SandboxTransportInfo::default()
    });
    let first = chain
        .process_bus_buffers_offline_block_checked_with_context_and_subspans(
            64, &input, &output, context, spans,
        )
        .expect("first offline publication");
    assert!(matches!(first, SandboxOfflineBlockOutcome::Priming(_)));
    assert_eq!(chain.input_submission_sequence_for_test(), start + 1);
    chain.push_transport_info(float_plugin_sandbox::SandboxTransportInfo {
        timeline_epoch: 1,
        ..float_plugin_sandbox::SandboxTransportInfo::default()
    });
    let next = SandboxBlockContext {
        render_start: 64,
        delivery_render_start: 128,
        ..context
    };
    let second = chain
        .process_bus_buffers_offline_block_checked_with_context_and_subspans(
            64, &input, &output, next, spans,
        )
        .expect("second offline publication");
    assert!(matches!(second, SandboxOfflineBlockOutcome::Ready(_)));
    assert_eq!(chain.input_submission_sequence_for_test(), start + 2);
    (0..64)
        .map(|frame| {
            (
                f32::from_bits(output[0].left()[frame].load(Ordering::Relaxed)),
                f32::from_bits(output[0].right()[frame].load(Ordering::Relaxed)),
            )
        })
        .collect()
}

fn span(offset: u32, frames: u32) -> SubspanRecord {
    SubspanRecord {
        frame_offset: offset,
        frames,
        content_start: offset as i64,
        loop_iteration: 0,
        beat_f64_bits: 0.0_f64.to_bits(),
        tempo_f64_bits: 60.0_f64.to_bits(),
        signature_numerator: 4,
        signature_denominator: 4,
        transport_flags: TRANSPORT_FLAG_VALID | TRANSPORT_FLAG_PLAYING,
        context_validity: 1,
    }
}

#[test]
fn context_gain_probe_is_span_partition_independent_and_applies_events_per_sample() {
    let single = render(&[span(0, 64)]);
    let partitioned = render(&[span(0, 24), span(24, 40)]);
    assert_eq!(single, partitioned);
    for (frame, &(left, right)) in single.iter().take(64).enumerate() {
        let parameter = match frame {
            0..=23 => 0.25,
            24..=62 => 0.75,
            _ => 0.5,
        };
        let context_gain = 0.5_f32;
        let expected_left = (frame as f32 + 1.0) * parameter * context_gain;
        let expected_right = (0.5 - frame as f32 * 0.25) * parameter * context_gain;
        assert_eq!(left, expected_left, "left frame {frame}");
        assert_eq!(right, expected_right, "right frame {frame}");
    }
}
