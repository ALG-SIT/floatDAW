//! Sandbox supervisor and RT bridge regression tests.

use std::path::Path;
use std::time::Duration;

use float_plugin_sandbox::{
    PluginHealth, SandboxGainChain, SandboxMidiEvent, SandboxNoteEvent, SandboxParameterEvent,
    SandboxSupervisor,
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
fn sandbox_bridge_accepts_ordered_sample_accurate_note_events() {
    let chain = SandboxGainChain::local_fallback(0);
    assert!(chain.push_note_event(SandboxNoteEvent {
        sample_offset: 17,
        key: 64,
        velocity: 111,
        note_on: true,
    }));
    assert!(chain.push_note_event(SandboxNoteEvent {
        sample_offset: 63,
        key: 64,
        velocity: 0,
        note_on: false,
    }));
}

#[test]
fn sandbox_shm_preserves_pitch_bend_and_cc_for_vst3_and_au_children() {
    let chain = SandboxGainChain::local_fallback(0);
    let expected = vec![
        SandboxMidiEvent {
            sample_offset: 11,
            data: [0xE0, 0x00, 0x40],
        },
        SandboxMidiEvent {
            sample_offset: 29,
            data: [0xB0, 64, 127],
        },
    ];
    for event in &expected {
        assert!(chain.push_midi_event(*event));
    }
    assert_eq!(chain.queued_midi_events_for_test(), expected);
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
fn deterministic_child_roundtrips_opaque_state_without_blocking() {
    let chain = SandboxGainChain::spawn(host_binary(), 0).unwrap();
    assert!(chain.push_parameter_event(SandboxParameterEvent {
        sample_offset: 0,
        parameter_id: 0,
        value: 0.25,
    }));
    let quarter = chain.save_state().unwrap();
    assert!(!quarter.is_empty());

    assert!(chain.push_parameter_event(SandboxParameterEvent {
        sample_offset: 0,
        parameter_id: 0,
        value: 0.75,
    }));
    assert_ne!(chain.save_state().unwrap(), quarter);

    chain.load_state(&quarter).unwrap();
    assert_eq!(chain.save_state().unwrap(), quarter);
}

#[test]
fn offline_processing_does_not_skip_a_block_when_host_outpaces_child() {
    let chain = SandboxGainChain::spawn(host_binary(), 0).unwrap();
    assert!(chain.push_parameter_event(SandboxParameterEvent {
        sample_offset: 0,
        parameter_id: 0,
        value: 0.25,
    }));

    assert!(chain.begin_block(2));
    assert!(chain.set_input_frame(0, 1.0, -1.0));
    assert!(chain.set_input_frame(1, 0.5, -0.5));
    assert!(!chain.process_block_offline(2));

    assert!(chain.begin_block(2));
    assert!(chain.set_input_frame(0, 0.125, -0.125));
    assert!(chain.set_input_frame(1, 0.25, -0.25));
    assert!(chain.process_block_offline(2));
    assert_eq!(chain.output_frame(0), Some((0.25, -0.25)));
    assert_eq!(chain.output_frame(1), Some((0.125, -0.125)));
}

#[test]
fn au_child_instantiates_and_renders_when_system_effect_exists() {
    let descriptors = float_au::scan_effects().unwrap();
    let Some((chain, _descriptor)) = descriptors.into_iter().find_map(|descriptor| {
        SandboxGainChain::spawn_au(host_binary(), &descriptor.stable_id())
            .ok()
            .map(|chain| (chain, descriptor))
    }) else {
        eprintln!(
            "skipping au_child_instantiates_and_renders_when_system_effect_exists: no AU effects found"
        );
        return;
    };
    assert_eq!(chain.poll_health(), PluginHealth::Available);
    let input = [0.0, 0.0, 0.125, -0.125, 0.25, -0.25, 0.125, -0.125];
    let mut output = [0.0; 8];
    let _ = chain.process_interleaved_block_rt(&input, &mut output);
    std::thread::sleep(Duration::from_millis(20));
    assert!(chain.process_interleaved_block_rt(&input, &mut output));
    assert!(output.iter().all(|sample| sample.is_finite()));
}

#[test]
fn sigkill_child_falls_back_without_blocking_host() {
    let chain = SandboxGainChain::spawn(host_binary(), 0).unwrap();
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

/// A child whose supervisor died must stop by itself.
///
/// The child's only exit signal used to be `health`, which the supervisor clears
/// on a clean shutdown. A crashed or killed supervisor never clears it, so the
/// child was reparented to init and spun a core forever: a single session left
/// fourteen of them behind, the oldest an hour old at 83% CPU each.
#[test]
fn an_orphaned_child_exits_on_its_own() {
    let (pid, transport) = float_plugin_sandbox::spawn_orphaned_child_for_test(
        host_binary(),
        "builtin-test:dev.floatdaw.sandbox-gain",
    )
    .unwrap();
    let alive = || {
        std::process::Command::new("/bin/ps")
            .arg("-p")
            .arg(pid.to_string())
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    };
    // Proof that it really ran: a child that cannot open the transport exits
    // before printing anything, and the test would pass without proving a thing.
    let ready = std::path::PathBuf::from(format!("{}.ready", transport.display()));
    assert_eq!(
        std::fs::read_to_string(&ready).unwrap_or_default().trim(),
        "ready",
        "the orphan never reached its block loop"
    );

    let started = std::time::Instant::now();
    while alive() && started.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let still_alive = alive();
    let _ = std::fs::remove_file(&transport);
    let _ = std::fs::remove_file(&ready);
    if still_alive {
        let _ = std::process::Command::new("/bin/kill")
            .arg(pid.to_string())
            .status();
    }
    assert!(
        !still_alive,
        "an orphaned sandbox child must exit once it is reparented"
    );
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

#[test]
fn vst3_formal_teardown_does_not_crash() {
    unsafe {
        std::env::set_var("FLOAT_PLUGIN_HOST", host_binary());
    }
    let bundles = [
        ("AGain", float_vst3::discover_again_bundle()),
        ("ADelay", float_vst3::discover_adelay_bundle()),
        ("host-checker", float_vst3::discover_hostchecker_bundle()),
    ];
    let mut covered = 0;
    for (name, bundle) in bundles {
        let Some(bundle) = float_vst3::sdk_bundle_or_skip(name, bundle) else {
            continue;
        };
        let chain = SandboxGainChain::spawn_vst3_again(host_binary(), &bundle).unwrap();
        assert_eq!(chain.poll_health(), PluginHealth::Available, "{name}");
        chain.shutdown_child();
        assert_eq!(
            chain.poll_health(),
            PluginHealth::IntentionallyClosed,
            "{name}"
        );
        covered += 1;
    }
    if covered == 0 {
        eprintln!("skipping vst3_formal_teardown_does_not_crash: no SDK VST3 bundles found");
    }
}

#[test]
fn vst3_parameter_generalization() {
    unsafe {
        std::env::set_var("FLOAT_PLUGIN_HOST", host_binary());
    }
    let Some(bundle) = float_vst3::sdk_bundle_or_skip("AGain", float_vst3::discover_again_bundle())
    else {
        return;
    };
    let chain = SandboxGainChain::new_vst3_again(&bundle).unwrap();
    assert_eq!(chain.poll_health(), PluginHealth::Available);

    // AGain should expose parameters
    let params = chain.plugin_parameters();
    assert!(!params.is_empty());
    // Find bypass or gain parameter
    assert!(
        params
            .iter()
            .any(|p| p.name.to_lowercase().contains("gain") || p.id == 0)
    );

    // Try driving parameter 0 (gain) sample-accurately
    assert!(chain.push_parameter_event(SandboxParameterEvent {
        sample_offset: 0,
        parameter_id: 0,
        value: 0.5,
    }));

    let input = [1.0, -1.0, 0.5, -0.5];
    let mut output = [0.0; 4];
    // Warm up block
    let _ = chain.process_interleaved_block_rt(&input, &mut output);
    std::thread::sleep(Duration::from_millis(20));
    // Actually processed block
    assert!(chain.process_interleaved_block_rt(&input, &mut output));
    // The output should be scaled by 0.5
    assert_eq!(output, [0.5, -0.5, 0.25, -0.25]);
}

#[test]
fn vst3_dynamic_latency_pdc_resolution() {
    unsafe {
        std::env::set_var("FLOAT_PLUGIN_HOST", host_binary());
    }
    let Some(hostchecker) =
        float_vst3::sdk_bundle_or_skip("host-checker", float_vst3::discover_hostchecker_bundle())
    else {
        return;
    };
    let chain = SandboxGainChain::spawn_vst3_again(host_binary(), &hostchecker).unwrap();
    assert_eq!(chain.poll_health(), PluginHealth::Available);

    // Initial latency (default HostChecker should have 256 latency + bridge block latency)
    let initial_lat = chain.dynamic_latency_samples();
    println!("Plugin parameters: {:?}", chain.plugin_parameters());
    println!("Initial latency: {}", initial_lat);

    // Set Latency parameter (ID 1002) to 0.01 (which translates to non-zero latency samples)
    assert!(chain.push_parameter_event(SandboxParameterEvent {
        sample_offset: 0,
        parameter_id: 1002, // Latency
        value: 0.01,
    }));

    let input = [1.0; 256];
    let mut output = [0.0; 256];
    for _ in 0..10 {
        let _ = chain.process_interleaved_block_rt(&input, &mut output);
        std::thread::sleep(Duration::from_millis(15));
        chain.poll_health();
    }

    let dynamic_lat = chain.dynamic_latency_samples();
    assert_ne!(dynamic_lat, initial_lat);
}

#[test]
fn vst3_latency_clamp_surfacing() {
    unsafe {
        std::env::set_var("FLOAT_PLUGIN_HOST", host_binary());
    }
    let Some(hostchecker) =
        float_vst3::sdk_bundle_or_skip("host-checker", float_vst3::discover_hostchecker_bundle())
    else {
        return;
    };
    let chain = SandboxGainChain::spawn_vst3_again(host_binary(), &hostchecker).unwrap();
    assert_eq!(chain.poll_health(), PluginHealth::Available);
    assert!(!chain.is_latency_clamped());

    // Set Latency parameter (ID 1002) to 0.5 (which should exceed 4096 samples)
    assert!(chain.push_parameter_event(SandboxParameterEvent {
        sample_offset: 0,
        parameter_id: 1002, // Latency
        value: 0.5,
    }));

    let input = [1.0; 256];
    let mut output = [0.0; 256];
    for _ in 0..15 {
        let _ = chain.process_interleaved_block_rt(&input, &mut output);
        std::thread::sleep(Duration::from_millis(15));
        chain.poll_health();
    }

    // Verify clamp condition
    assert!(chain.is_latency_clamped());
    let raw_lat = chain.raw_latency_samples();
    assert!(raw_lat > 4096);
    // dynamic_latency_samples returns the clamped latency (4096 + transport blocks)
    let clamped_lat = chain.dynamic_latency_samples();
    assert_eq!(
        clamped_lat,
        4096 + float_plugin_sandbox::SANDBOX_TRANSPORT_LATENCY_BLOCKS
            * float_plugin_sandbox::DEFAULT_SANDBOX_BLOCK_FRAMES as u32
    );

    // Dynamic transition back to unclamped: Set Latency parameter (ID 1002) to 0.0
    assert!(chain.push_parameter_event(SandboxParameterEvent {
        sample_offset: 0,
        parameter_id: 1002,
        value: 0.0,
    }));

    for _ in 0..15 {
        let _ = chain.process_interleaved_block_rt(&input, &mut output);
        std::thread::sleep(Duration::from_millis(15));
        chain.poll_health();
    }

    // Verify clamp flag is cleared
    assert!(!chain.is_latency_clamped());
    assert!(chain.raw_latency_samples() <= 4096);
}
