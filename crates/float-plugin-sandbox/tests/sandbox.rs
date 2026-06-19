//! Sandbox supervisor and RT bridge regression tests.

use std::path::Path;
use std::time::Duration;

use float_plugin_sandbox::{
    PluginHealth, SandboxGainChain, SandboxParameterEvent, SandboxSupervisor,
};

fn host_binary() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_float-plugin-host"))
}

#[test]
fn supervisor_spawns_and_tears_down_one_tenant() {
    let mut supervisor = SandboxSupervisor::spawn(
        host_binary(),
        "builtin-test:dev.floatdaw.sandbox-gain",
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(supervisor.poll_health(), PluginHealth::Available);
    supervisor.shutdown().unwrap();
}

#[test]
fn sandbox_bridge_bypasses_when_unhealthy() {
    let chain = SandboxGainChain::local_fallback(0);
    assert!(chain.push_parameter_event(SandboxParameterEvent {
        sample_offset: 63,
        parameter_id: 0,
        value: 0.5,
    }));
    assert_eq!(chain.last_event_offset(), Some(63));
    let input = [1.0, -1.0, 0.25, -0.25];
    let mut output = [0.0; 4];
    let _ = chain.process_interleaved_block_rt(&input, &mut output);
    assert_eq!(output, [0.0; 4]);
    let _ = chain.process_interleaved_block_rt(&input, &mut output);
    assert_eq!(output, [0.5, -0.5, 0.125, -0.125]);
    chain.mark_unhealthy();
    let _ = chain.process_interleaved_block_rt(&input, &mut output);
    assert_eq!(output, input);
    assert_eq!(chain.health(), PluginHealth::Unavailable);
}

#[test]
fn cross_process_shared_memory_gain_returns_fixed_latency_output() {
    let chain = SandboxGainChain::spawn(host_binary(), 0).unwrap();
    assert!(chain.is_cross_process());
    assert!(chain.push_parameter_event(SandboxParameterEvent {
        sample_offset: 0,
        parameter_id: 0,
        value: 0.25,
    }));
    let first = [1.0, -1.0, 0.5, -0.5];
    let second = [0.125, -0.125, 0.25, -0.25];
    let mut output = [0.0; 4];
    assert!(!chain.process_interleaved_block_rt(&first, &mut output));
    assert_eq!(output, [0.0; 4]);
    std::thread::sleep(Duration::from_millis(20));
    assert!(chain.process_interleaved_block_rt(&second, &mut output));
    assert_eq!(output, [0.25, -0.25, 0.125, -0.125]);
    assert_eq!(chain.underrun_count(), 0);
}

#[test]
fn sigkill_child_falls_back_without_blocking_host() {
    let mut chain = SandboxGainChain::spawn(host_binary(), 0).unwrap();
    assert!(chain.is_cross_process());
    let input = [0.25, -0.25, 0.5, -0.5];
    let mut output = [0.0; 4];
    assert!(!chain.process_interleaved_block_rt(&input, &mut output));
    std::thread::sleep(Duration::from_millis(20));
    let _ = chain.process_interleaved_block_rt(&input, &mut output);
    chain.kill_child_for_test();
    let before = chain.underrun_count();
    let _ = chain.process_interleaved_block_rt(&input, &mut output);
    assert!(!chain.process_interleaved_block_rt(&input, &mut output));
    assert_eq!(output, input);
    assert!(chain.underrun_count() > before);
    assert_eq!(chain.poll_health(), PluginHealth::Crashed);
}

#[test]
fn heartbeat_deadline_detects_hung_child_as_crashed() {
    let chain =
        SandboxGainChain::spawn_tenant(host_binary(), "builtin-test:dev.floatdaw.sandbox-hang", 0)
            .unwrap();
    std::thread::sleep(float_plugin_sandbox::SANDBOX_HEARTBEAT_DEADLINE * 2);
    assert_eq!(chain.poll_health(), PluginHealth::Crashed);
}

#[test]
fn intentional_shutdown_is_not_reported_as_crash() {
    let chain = SandboxGainChain::spawn(host_binary(), 0).unwrap();
    chain.shutdown_child();
    assert_eq!(chain.poll_health(), PluginHealth::IntentionallyClosed);
}
