//! Allocation and RT-safety gate for preallocated plugin bus route buffers.

use assert_no_alloc::AllocDisabler;
use float_engine::{PluginBusChannelMode, PluginBusRouteBufferConfig, PluginBusRouteBuffers};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

#[test]
fn route_buffer_rt_operations_do_not_allocate() {
    let mut buffers = PluginBusRouteBuffers::new(&[
        PluginBusRouteBufferConfig {
            max_frames: 64,
            delay_samples: 32,
            enabled: true,
            gain: 0.5,
            channel_mode: PluginBusChannelMode::Native,
        },
        PluginBusRouteBufferConfig {
            max_frames: 64,
            delay_samples: 0,
            enabled: true,
            gain: 1.0,
            channel_mode: PluginBusChannelMode::MonoToStereo,
        },
    ])
    .unwrap();

    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| {
        buffers.clear(0, 64);
        buffers.clear(1, 64);
        for frame in 0..64 {
            buffers.write(0, frame, 1.0, -1.0);
            buffers.write(1, frame, 0.25, -0.5);
            let mut left = 0.0;
            let mut right = 0.0;
            buffers.mix_into(0, frame, &mut left, &mut right);
            buffers.mix_into(1, frame, &mut left, &mut right);
        }
        buffers.finish_block(64);
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
}

#[test]
fn route_buffer_rejects_unbounded_frame_request() {
    assert!(
        PluginBusRouteBuffers::new(&[PluginBusRouteBufferConfig {
            max_frames: usize::MAX,
            delay_samples: 0,
            enabled: true,
            gain: 1.0,
            channel_mode: PluginBusChannelMode::Native,
        }])
        .is_err()
    );
}

#[test]
fn sandbox_event_publication_and_generation_checks_do_not_allocate() {
    use float_plugin_sandbox::{
        SandboxBusBuffer, SandboxGainChain, SandboxMidiEvent, SandboxParameterEvent,
    };
    let chain = SandboxGainChain::local_fallback(0);
    let frames = chain.block_frames();
    let input = SandboxBusBuffer::new(0, 2, frames);
    let output = SandboxBusBuffer::new(0, 2, frames);
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| {
        for block in 0..32 {
            assert!(chain.push_parameter_event(SandboxParameterEvent {
                sample_offset: 0,
                parameter_id: 0,
                value: 0.5,
            }));
            assert!(chain.push_midi_event(SandboxMidiEvent {
                sample_offset: 1,
                data: [if block % 2 == 0 { 0x90 } else { 0x80 }, 60, 100],
            }));
            for frame in 0..frames {
                assert!(chain.set_input_frame(frame, 0.25, -0.25));
            }
            let _ = chain.process_block_rt(frames);
            let _ = chain.process_bus_buffers_rt_block(
                frames,
                std::slice::from_ref(&input),
                std::slice::from_ref(&output),
            );
            let _ = chain.input_event_diagnostics();
        }
    });
    assert_eq!(assert_no_alloc::violation_count(), 0);
}
