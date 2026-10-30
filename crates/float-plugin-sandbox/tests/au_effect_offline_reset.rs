//! Explicit real-AU regression for offline reset of an audio-only effect.
#![cfg(target_os = "macos")]

use float_plugin_sandbox::{SandboxBusBuffer, SandboxGainChain, SandboxPrepareOptions};
use std::path::PathBuf;

#[test]
#[ignore = "requires licensed Native Instruments Raum AU installed on macOS"]
fn raum_audio_only_au_renders_after_offline_reset() {
    let host = std::env::var_os("FLOAT_TEST_PLUGIN_HOST")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_float-plugin-host")));
    let chain = SandboxGainChain::spawn_au_with_options(
        host,
        "aufx:Ni$Q:-NI-",
        SandboxPrepareOptions {
            max_block_frames: 128,
            offline_rendering: true,
            ..SandboxPrepareOptions::default()
        },
    )
    .expect("explicit Raum regression requires the installed AU");
    assert!(!chain.accepts_midi());
    assert!(!chain.is_instrument());
    chain.reset_for_offline_render().unwrap();
    let inputs = vec![SandboxBusBuffer::new(0, 2, 128)];
    let outputs = vec![SandboxBusBuffer::new(0, 2, 128)];
    let mut ready_blocks = 0;
    for block in 0..16 {
        let outcome = chain
            .process_bus_buffers_offline_block_checked(128, &inputs, &outputs)
            .unwrap_or_else(|error| {
                panic!("audio-only AU failed after reset at block {block}: {error:?}")
            });
        if matches!(
            outcome,
            float_plugin_sandbox::SandboxOfflineBlockOutcome::Ready(_)
        ) {
            ready_blocks += 1;
        }
        assert!(
            outputs
                .iter()
                .flat_map(|bus| bus.left().iter().chain(bus.right()))
                .all(
                    |sample| f32::from_bits(sample.load(std::sync::atomic::Ordering::Acquire))
                        .is_finite()
                )
        );
    }
    assert!(
        ready_blocks > 0,
        "must observe completed native output, not only priming"
    );
    assert_eq!(
        chain.poll_health(),
        float_plugin_sandbox::PluginHealth::Available
    );
    // Native vendor teardown may outlast the supervisor's graceful-exit budget.
    // The bounded supervisor waits/reaps even when it has to kill the child.
    let graceful = chain.shutdown_child_with_status();
    println!("Raum child cleanup graceful={graceful}");
}
