//! Sandbox supervisor and RT bridge regression tests.

use std::path::Path;
use std::time::Duration;

use float_plugin_sandbox::{
    MAX_SANDBOX_BLOCK_FRAMES, PluginHealth, SandboxGainChain, SandboxInputBus, SandboxMidiEvent,
    SandboxNoteEvent, SandboxOutputBus, SandboxParameterEvent, SandboxPrepareOptions,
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
fn multibus_child_preserves_variable_block_lengths_bit_exactly() {
    let chain = SandboxGainChain::spawn_multibus_test_with_options(
        host_binary(),
        0,
        SandboxPrepareOptions {
            max_block_frames: MAX_SANDBOX_BLOCK_FRAMES,
            ..SandboxPrepareOptions::default()
        },
    )
    .unwrap();
    assert_eq!(chain.block_frames(), MAX_SANDBOX_BLOCK_FRAMES);
    assert_eq!(
        chain.dynamic_latency_samples(),
        MAX_SANDBOX_BLOCK_FRAMES as u32
    );
    assert_eq!(
        chain
            .input_bus_descriptors()
            .iter()
            .map(|bus| (bus.index, bus.role, bus.channels))
            .collect::<Vec<_>>(),
        vec![
            (0, float_plugin_sandbox::SandboxBusRole::Main, 2),
            (1, float_plugin_sandbox::SandboxBusRole::Sidechain, 2),
        ]
    );
    assert_eq!(
        chain
            .output_bus_descriptors()
            .iter()
            .map(|bus| (bus.index, bus.role, bus.channels))
            .collect::<Vec<_>>(),
        vec![
            (0, float_plugin_sandbox::SandboxBusRole::Main, 2),
            (1, float_plugin_sandbox::SandboxBusRole::Auxiliary, 1),
        ]
    );

    let lengths = [128, 64, 100, 28, 256, 1024];
    let mut previous: Option<(Vec<f32>, Vec<f32>, Vec<f32>)> = None;
    for (block_index, &frames) in lengths.iter().enumerate() {
        let main_left: Vec<_> = (0..frames)
            .map(|frame| block_index as f32 + frame as f32 * 0.01)
            .collect();
        let main_right: Vec<_> = main_left.iter().map(|sample| -*sample).collect();
        let side_left: Vec<_> = main_left.iter().map(|sample| 0.5 * *sample).collect();
        let side_right: Vec<_> = main_right.iter().map(|sample| 0.25 * *sample).collect();
        let mut output_left = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
        let mut output_right = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
        let mut auxiliary = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
        let mut no_right = [];
        let result = chain.process_buses_offline_block(
            frames,
            &[
                SandboxInputBus {
                    index: 0,
                    channels: 2,
                    left: Some(&main_left),
                    right: Some(&main_right),
                },
                SandboxInputBus {
                    index: 1,
                    channels: 2,
                    left: Some(&side_left),
                    right: Some(&side_right),
                },
            ],
            &mut [
                SandboxOutputBus {
                    index: 0,
                    channels: 2,
                    left: &mut output_left,
                    right: &mut output_right,
                },
                SandboxOutputBus {
                    index: 1,
                    channels: 1,
                    left: &mut auxiliary,
                    right: &mut no_right,
                },
            ],
        );
        assert_eq!(
            result.output_frames,
            previous.as_ref().map_or(0, |data| data.0.len())
        );
        assert_eq!(result.ready, previous.is_some());
        if let Some((expected_left, expected_right, expected_aux)) = previous.take() {
            assert_eq!(
                &output_left[..expected_left.len()],
                expected_left.as_slice()
            );
            assert_eq!(
                &output_right[..expected_right.len()],
                expected_right.as_slice()
            );
            assert_eq!(&auxiliary[..expected_aux.len()], expected_aux.as_slice());
        }
        previous = Some((
            main_left
                .iter()
                .zip(&side_left)
                .map(|(main, side)| *main + 2.0 * *side)
                .collect(),
            main_right
                .iter()
                .zip(&side_right)
                .map(|(main, side)| *main + 2.0 * *side)
                .collect(),
            main_left.iter().map(|sample| 3.0 * *sample).collect(),
        ));
    }

    // Flush the final block through the one-block transport latency.
    let mut output_left = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut output_right = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut auxiliary = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut no_right = [];
    let flush = [0.0_f32; 1];
    let result = chain.process_buses_offline_block(
        0,
        &[
            SandboxInputBus {
                index: 0,
                channels: 2,
                left: Some(&flush),
                right: Some(&flush),
            },
            SandboxInputBus {
                index: 1,
                channels: 2,
                left: Some(&flush),
                right: Some(&flush),
            },
        ],
        &mut [
            SandboxOutputBus {
                index: 0,
                channels: 2,
                left: &mut output_left,
                right: &mut output_right,
            },
            SandboxOutputBus {
                index: 1,
                channels: 1,
                left: &mut auxiliary,
                right: &mut no_right,
            },
        ],
    );
    assert_eq!(result.output_frames, 1024);
    assert!(result.ready);
    let (expected_left, expected_right, expected_aux) = previous.unwrap();
    assert_eq!(&output_left[..1024], expected_left.as_slice());
    assert_eq!(&output_right[..1024], expected_right.as_slice());
    assert_eq!(&auxiliary[..1024], expected_aux.as_slice());
    let state = chain.save_state().unwrap();
    assert_eq!(state, b"FDMB");
    chain.load_state(&state).unwrap();
}

#[test]
fn multibus_contract_rejects_bad_shapes_and_handles_disconnected_inputs() {
    let chain = SandboxGainChain::spawn_multibus_test(host_binary(), 0).unwrap();
    let side = [2.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut main_out = [9.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut main_right = [9.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut aux = [9.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut empty = [];
    let inputs = [
        SandboxInputBus {
            index: 0,
            channels: 2,
            left: None,
            right: None,
        },
        SandboxInputBus {
            index: 1,
            channels: 2,
            left: Some(&side),
            right: Some(&side),
        },
    ];
    let result = chain.process_buses_offline_block(
        4,
        &inputs,
        &mut [
            SandboxOutputBus {
                index: 0,
                channels: 2,
                left: &mut main_out,
                right: &mut main_right,
            },
            SandboxOutputBus {
                index: 1,
                channels: 1,
                left: &mut aux,
                right: &mut empty,
            },
        ],
    );
    assert!(!result.ready);
    let mut next_empty = [];
    let result = chain.process_buses_offline_block(
        4,
        &inputs,
        &mut [
            SandboxOutputBus {
                index: 0,
                channels: 2,
                left: &mut main_out,
                right: &mut main_right,
            },
            SandboxOutputBus {
                index: 1,
                channels: 1,
                left: &mut aux,
                right: &mut next_empty,
            },
        ],
    );
    assert!(result.ready);
    assert_eq!(&main_out[..4], &[4.0; 4]);
    assert_eq!(&main_right[..4], &[4.0; 4]);
    assert_eq!(&aux[..4], &[0.0; 4]);

    let mut wrong_right = [1.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let result = chain.process_buses_rt_block(
        4,
        &inputs,
        &mut [SandboxOutputBus {
            index: 0,
            channels: 1,
            left: &mut main_out,
            right: &mut wrong_right,
        }],
    );
    assert!(!result.ready);
    assert_eq!(main_out[0], 0.0);
    assert_eq!(wrong_right[0], 0.0);

    let mut valid_right = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut valid_aux = [0.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut valid_empty = [];
    let duplicate = [inputs[0], inputs[0]];
    let result = chain.process_buses_rt_block(
        4,
        &duplicate,
        &mut [
            SandboxOutputBus {
                index: 0,
                channels: 2,
                left: &mut main_out,
                right: &mut valid_right,
            },
            SandboxOutputBus {
                index: 1,
                channels: 1,
                left: &mut valid_aux,
                right: &mut valid_empty,
            },
        ],
    );
    assert!(!result.ready);

    let reordered = [inputs[1], inputs[0]];
    let result = chain.process_buses_rt_block(
        4,
        &reordered,
        &mut [
            SandboxOutputBus {
                index: 0,
                channels: 2,
                left: &mut main_out,
                right: &mut valid_right,
            },
            SandboxOutputBus {
                index: 1,
                channels: 1,
                left: &mut valid_aux,
                right: &mut valid_empty,
            },
        ],
    );
    assert!(!result.ready);
}

#[test]
fn multibus_contract_bounds_oversized_and_killed_child_offline() {
    let chain = SandboxGainChain::spawn_multibus_test(host_binary(), 0).unwrap();
    let input = [1.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let inputs = [
        SandboxInputBus {
            index: 0,
            channels: 2,
            left: Some(&input),
            right: Some(&input),
        },
        SandboxInputBus {
            index: 1,
            channels: 2,
            left: Some(&input),
            right: Some(&input),
        },
    ];
    let mut output = [7.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut output_right = [7.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut aux = [7.0_f32; MAX_SANDBOX_BLOCK_FRAMES];
    let mut empty = [];
    let oversized = chain.process_buses_rt_block(
        MAX_SANDBOX_BLOCK_FRAMES + 1,
        &inputs,
        &mut [
            SandboxOutputBus {
                index: 0,
                channels: 2,
                left: &mut output,
                right: &mut output_right,
            },
            SandboxOutputBus {
                index: 1,
                channels: 1,
                left: &mut aux,
                right: &mut empty,
            },
        ],
    );
    assert_eq!(oversized.output_frames, 0);
    assert!(!oversized.ready);
    assert!(
        output[..chain.block_frames()]
            .iter()
            .all(|sample| *sample == 0.0)
    );

    let start = std::time::Instant::now();
    chain.kill_child_for_test();
    let result = chain.process_buses_offline_block(
        4,
        &inputs,
        &mut [
            SandboxOutputBus {
                index: 0,
                channels: 2,
                left: &mut output,
                right: &mut output_right,
            },
            SandboxOutputBus {
                index: 1,
                channels: 1,
                left: &mut aux,
                right: &mut empty,
            },
        ],
    );
    assert!(!result.ready);
    assert!(start.elapsed() < Duration::from_secs(2));
    assert_eq!(output[..4], [0.0; 4]);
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

/// Renders blocks until the child has produced output for the last input.
fn pump(chain: &SandboxGainChain, input: &[f32], output: &mut [f32], blocks: usize) {
    for _ in 0..blocks {
        let _ = chain.process_interleaved_block_rt(input, output);
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn au_child_applies_parameter_events_and_roundtrips_state() {
    let system = u32::from_be_bytes(*b"appl");
    let Some((chain, descriptor, parameter)) = float_au::scan_components()
        .unwrap()
        .into_iter()
        .filter(|descriptor| {
            descriptor.component_manufacturer == system
                && descriptor.capability() == Some(float_au::AuCapability::Effect)
        })
        .find_map(|descriptor| {
            let chain = SandboxGainChain::spawn_au(host_binary(), &descriptor.stable_id()).ok()?;
            let parameter = chain
                .plugin_parameters()
                .iter()
                .find(|parameter| parameter.max_plain > parameter.min_plain)
                .cloned()?;
            Some((chain, descriptor, parameter))
        })
    else {
        eprintln!("skipping AU parameter coverage: no system effect with a parameter");
        return;
    };
    assert_eq!(chain.poll_health(), PluginHealth::Available);
    assert!(
        !parameter.name.is_empty(),
        "{} reported an unnamed parameter",
        descriptor.stable_id()
    );

    // A write must reach the component, not just the host-side cache: reading
    // it back goes through the child's own AudioUnitGetParameter.
    let target = if parameter.default_plain > parameter.min_plain {
        parameter.min_plain
    } else {
        parameter.max_plain
    };
    assert!(chain.push_parameter_event(SandboxParameterEvent {
        sample_offset: 0,
        parameter_id: parameter.id,
        value: target,
    }));
    let input = [0.25_f32, -0.25, 0.5, -0.5];
    let mut output = [0.0_f32; 4];
    pump(&chain, &input, &mut output, 4);
    assert!((chain.read_parameter(parameter.id).unwrap() - target).abs() <= 1.0e-3);

    let state = chain.save_state().unwrap();
    assert!(
        !state.is_empty(),
        "{} produced an empty state blob",
        descriptor.stable_id()
    );
    assert!(chain.push_parameter_event(SandboxParameterEvent {
        sample_offset: 0,
        parameter_id: parameter.id,
        value: parameter.default_plain,
    }));
    pump(&chain, &input, &mut output, 4);
    chain.load_state(&state).unwrap();
    assert!((chain.read_parameter(parameter.id).unwrap() - target).abs() <= 1.0e-3);
}

#[test]
fn vst3_instrument_child_renders_notes_from_the_sample_offset_queue() {
    unsafe {
        std::env::set_var("FLOAT_PLUGIN_HOST", host_binary());
    }
    let Some(bundle) = float_vst3::sdk_bundle_or_skip(
        "NoteExpressionSynth",
        float_vst3::discover_note_expression_synth_bundle(),
    ) else {
        return;
    };
    let instrument = float_vst3::scan_bundle(&bundle)
        .unwrap()
        .into_iter()
        .find(|class| class.capability() == float_vst3::Vst3Capability::Instrument)
        .expect("the SDK synth example declares an Instrument class");
    let chain = SandboxGainChain::new_vst3(&bundle, Some(&instrument.class_id)).unwrap();
    assert_eq!(chain.poll_health(), PluginHealth::Available);
    assert!(
        chain.accepts_midi(),
        "an instrument must report its event input to the host"
    );
    assert!(
        chain.is_instrument(),
        "a plug-in with no audio input bus is a sound source"
    );

    assert!(chain.push_note_event(SandboxNoteEvent {
        sample_offset: 0,
        key: 69,
        velocity: 100,
        note_on: true,
    }));
    // An instrument is fed silence: everything audible has to come from the
    // note event crossing the shared-memory queue.
    let silence = [0.0_f32; 256];
    let mut output = [0.0_f32; 256];
    let mut audible = false;
    for _ in 0..12 {
        let _ = chain.process_interleaved_block_rt(&silence, &mut output);
        std::thread::sleep(Duration::from_millis(10));
        audible |= output.iter().any(|sample| *sample != 0.0);
    }
    assert!(audible, "a held note produced silence through the sandbox");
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
    assert!(
        std::fs::read_to_string(&ready)
            .unwrap_or_default()
            .trim()
            .starts_with("ready"),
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
        let chain = SandboxGainChain::spawn_vst3(host_binary(), &bundle, None).unwrap();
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
    let chain = SandboxGainChain::new_vst3(&bundle, None).unwrap();
    assert_eq!(chain.poll_health(), PluginHealth::Available);
    // AGain declares an event input bus for MIDI controller mapping, so it does
    // accept MIDI — but it processes an audio input, so it must not be taken
    // for a sound source and replace a MIDI track's preview tone.
    assert!(chain.accepts_midi());
    assert!(!chain.is_instrument());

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
    let chain = SandboxGainChain::spawn_vst3(host_binary(), &hostchecker, None).unwrap();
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
    let chain = SandboxGainChain::spawn_vst3(host_binary(), &hostchecker, None).unwrap();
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

#[test]
fn gain_tenant_main_bus_and_atomic_buffers_carry_audio() {
    use float_plugin_sandbox::SandboxBusBuffer;
    use std::sync::atomic::Ordering;

    let chain = SandboxGainChain::spawn(host_binary(), 0).unwrap();
    assert!(chain.is_cross_process());
    assert!(chain.push_parameter_event(SandboxParameterEvent {
        sample_offset: 0,
        parameter_id: 0,
        value: 0.5,
    }));
    let inputs = [SandboxBusBuffer::new(0, 2, chain.block_frames())];
    let outputs = [SandboxBusBuffer::new(0, 2, chain.block_frames())];
    let mut collected = Vec::new();
    for (call, frames) in [100_usize, 28, 128, 64].into_iter().enumerate() {
        for frame in 0..frames {
            let value = (call * 1_000 + frame + 1) as f32;
            inputs[0].left()[frame].store(value.to_bits(), Ordering::Relaxed);
            inputs[0].right()[frame].store((-value).to_bits(), Ordering::Relaxed);
        }
        let block = chain.process_bus_buffers_offline_block(frames, &inputs, &outputs);
        for frame in 0..block.output_frames {
            collected.push((
                block.ready,
                f32::from_bits(outputs[0].left()[frame].load(Ordering::Relaxed)),
                f32::from_bits(outputs[0].right()[frame].load(Ordering::Relaxed)),
            ));
        }
    }
    // Three completed calls return the first three blocks, scaled by the gain.
    let expected = [100_usize, 28, 128]
        .into_iter()
        .enumerate()
        .flat_map(|(call, frames)| {
            (0..frames).map(move |frame| {
                let value = (call * 1_000 + frame + 1) as f32 * 0.5;
                (true, value, -value)
            })
        })
        .collect::<Vec<_>>();
    assert_eq!(collected, expected);
}

/// Writes an executable shell script standing in for a misbehaving child.
#[cfg(unix)]
fn fake_child(name: &str, body: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!(
        "float-sandbox-fake-{}-{}-{}",
        std::process::id(),
        name,
        uuid::Uuid::new_v4()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let pid_file = dir.join("pid");
    let script = dir.join("child.sh");
    std::fs::write(
        &script,
        format!("#!/bin/sh\necho $$ > '{}'\n{body}\n", pid_file.display()),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    (script, pid_file)
}

/// True while `pid` names a process that has not been reaped.
#[cfg(unix)]
fn process_exists(pid: &str) -> bool {
    std::process::Command::new("/bin/kill")
        .arg("-0")
        .arg(pid)
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(unix)]
fn wait_for_pid(pid_file: &Path) -> String {
    let started = std::time::Instant::now();
    loop {
        if let Ok(pid) = std::fs::read_to_string(pid_file)
            && !pid.trim().is_empty()
        {
            return pid.trim().to_owned();
        }
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "fake child never started"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A child whose ready line is malformed must be killed and reaped, not
/// leaked: the caller only gets an error and has no handle left to stop it.
#[cfg(unix)]
#[test]
fn malformed_ready_line_kills_and_reaps_every_tenant_kind() {
    type Spawn = fn(&Path) -> Result<SandboxGainChain, float_plugin_sandbox::SandboxError>;
    let spawns: [(&str, Spawn); 3] = [
        ("gain", |path| SandboxGainChain::spawn(path, 0)),
        ("vst3", |path| {
            SandboxGainChain::spawn_vst3(path, "/nonexistent.vst3", None)
        }),
        ("au", |path| {
            SandboxGainChain::spawn_au(path, "aufx:dely:appl")
        }),
    ];
    for (name, spawn) in spawns {
        let (script, pid_file) = fake_child(name, "echo 'plugin chatter'\nexec sleep 30");
        assert!(spawn(&script).is_err(), "{name}");
        let pid = wait_for_pid(&pid_file);
        let leaked = process_exists(&pid);
        if leaked {
            let _ = std::process::Command::new("/bin/kill")
                .arg("-KILL")
                .arg(&pid)
                .status();
        }
        let _ = std::fs::remove_dir_all(script.parent().unwrap());
        assert!(!leaked, "{name}: a rejected child process was leaked");
    }
}

/// PDC reads `dynamic_latency_samples`; an AU child's reported latency has to
/// reach it, clamped exactly like a VST3 child's.
#[cfg(unix)]
#[test]
fn au_ready_latency_reaches_dynamic_pdc_and_clamp_state() {
    for (reported, expected, clamped) in [(300_u32, 300_u32, false), (5_000, 4_096, true)] {
        let (script, _pid) = fake_child(
            "au-latency",
            &format!("echo 'ready latency {reported}'\nexec sleep 30"),
        );
        let chain = SandboxGainChain::spawn_au(&script, "aufx:dely:appl").unwrap();
        let transport = chain.block_frames() as u32;
        assert_eq!(chain.latency_samples(), expected + transport);
        assert_eq!(chain.dynamic_latency_samples(), expected + transport);
        assert_eq!(chain.raw_latency_samples(), reported);
        assert_eq!(chain.is_latency_clamped(), clamped);
        drop(chain);
        let _ = std::fs::remove_dir_all(script.parent().unwrap());
    }
}

/// The gain tenant delays by the configured latency, so the static and the
/// dynamic PDC values must both include it.
#[test]
fn gain_tenant_reports_its_configured_delay_to_pdc() {
    let chain = SandboxGainChain::spawn(host_binary(), 64).unwrap();
    let transport = chain.block_frames() as u32;
    assert_eq!(chain.dynamic_latency_samples(), 64 + transport);
    assert_eq!(chain.latency_samples(), 64 + transport);

    // The audible delay matches: an impulse comes back 64 samples plus one
    // transport block later.
    let frames = chain.block_frames();
    let mut impulse_at = None;
    for block in 0..4 {
        assert!(chain.begin_block(frames));
        if block == 0 {
            assert!(chain.set_input_frame(0, 1.0, 1.0));
        }
        let _ = chain.process_block_offline(frames);
        for frame in 0..frames {
            if impulse_at.is_none() && chain.output_frame(frame).unwrap().0 != 0.0 {
                impulse_at = Some(block * frames + frame);
            }
        }
    }
    assert_eq!(impulse_at, Some(64 + frames));
}

/// Supervisor startup must be bounded and must not leak a silent child.
#[cfg(unix)]
#[test]
fn supervisor_spawn_times_out_on_a_silent_child() {
    let (script, pid_file) = fake_child("supervisor-silent", "exec sleep 30");
    let (sender, receiver) = std::sync::mpsc::channel();
    let spawn_script = script.clone();
    std::thread::spawn(move || {
        let _ = sender.send(
            SandboxSupervisor::spawn(&spawn_script, "silent", Duration::from_secs(5)).is_err(),
        );
    });
    let result = receiver.recv_timeout(Duration::from_secs(10));
    let pid = wait_for_pid(&pid_file);
    let leaked = process_exists(&pid);
    if leaked {
        let _ = std::process::Command::new("/bin/kill")
            .arg("-KILL")
            .arg(&pid)
            .status();
    }
    let _ = std::fs::remove_dir_all(script.parent().unwrap());
    assert_eq!(
        result,
        Ok(true),
        "supervisor spawn blocked on a silent child"
    );
    assert!(!leaked, "silent child was leaked");
}

/// A child that ignores `quit` must not hang supervisor shutdown forever.
#[cfg(unix)]
#[test]
fn supervisor_shutdown_is_bounded_when_child_ignores_quit() {
    let (script, pid_file) = fake_child("supervisor-deaf", "echo ready\nexec sleep 30");
    let supervisor = SandboxSupervisor::spawn(&script, "deaf", Duration::from_secs(5)).unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(supervisor.shutdown().is_ok());
    });
    let result = receiver.recv_timeout(Duration::from_secs(10));
    let pid = wait_for_pid(&pid_file);
    let leaked = process_exists(&pid);
    if leaked {
        let _ = std::process::Command::new("/bin/kill")
            .arg("-KILL")
            .arg(&pid)
            .status();
    }
    let _ = std::fs::remove_dir_all(script.parent().unwrap());
    assert!(result.is_ok(), "supervisor shutdown hung on a deaf child");
    assert!(!leaked, "deaf child survived shutdown");
}

/// Foreign plug-in code shares the child's stdout. Lines it prints before the
/// ready message or between control responses must not be taken as protocol,
/// or one stray `printf` desynchronizes every later request.
#[cfg(unix)]
#[test]
fn plugin_stdout_chatter_does_not_desynchronize_the_control_protocol() {
    let tag = float_plugin_sandbox::CONTROL_RESPONSE_PREFIX;
    let (script, _pid) = fake_child(
        "chatter",
        &format!(
            "echo 'loading plugin...'\n\
             echo 'ready latency 0'\n\
             while IFS= read -r line; do\n\
               echo 'plugin says hello'\n\
               case \"$line\" in\n\
                 'param 7') printf '{tag}ok 0.25\\n' ;;\n\
                 *) printf '{tag}error unsupported_command\\n' ;;\n\
               esac\n\
             done"
        ),
    );
    let chain = SandboxGainChain::spawn_au(&script, "aufx:dely:appl").unwrap();
    for _ in 0..3 {
        assert_eq!(chain.read_parameter(7).unwrap(), 0.25);
    }
    assert!(chain.read_parameter(8).is_err());
    assert_eq!(chain.read_parameter(7).unwrap(), 0.25);
    drop(chain);
    let _ = std::fs::remove_dir_all(script.parent().unwrap());
}
