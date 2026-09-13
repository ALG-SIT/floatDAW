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
