//! Sandbox supervisor and RT bridge regression tests.

use std::path::Path;
use std::time::Duration;

use float_plugin_sandbox::{
    MAX_SANDBOX_BLOCK_FRAMES, MIDI_PROBE_STALL_PARAMETER, PluginHealth, SandboxBlockContext,
    SandboxBusBuffer, SandboxGainChain, SandboxInputBus, SandboxMidiEvent, SandboxNoteEvent,
    SandboxOutputBus, SandboxParameterEvent, SandboxPrepareOptions, SandboxSupervisor,
    SandboxTransportInfo, TRANSPORT_FLAG_CYCLING, TRANSPORT_FLAG_PLAYING, TRANSPORT_FLAG_VALID,
    protocol_v2::SubspanRecord,
};

fn host_binary() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_float-plugin-host"))
}

/// Precondition: runs without `CAP_IPC_LOCK` (not as root), otherwise the zero
/// limit is not enforced and the mapping stays locked.
#[cfg(target_os = "linux")]
#[test]
fn denied_memlock_keeps_child_available() {
    // Isolate the irreversible hard limit change from the parallel test runner.
    if std::env::var_os("FLOAT_TEST_ZERO_MEMLOCK").is_none() {
        let status = std::process::Command::new("prlimit")
            .arg("--memlock=0:0")
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "denied_memlock_keeps_child_available"])
            .env("FLOAT_TEST_ZERO_MEMLOCK", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let chain = SandboxGainChain::spawn(host_binary(), 0).unwrap();
    assert!(chain.is_cross_process());
    assert_eq!(chain.poll_health(), PluginHealth::Available);
    assert!(!chain.transport_locked());
}

/// Precondition: `/dev/shm` and `TMPDIR` are both on filesystems smaller than one
/// transport, e.g. `docker run --shm-size=1m --tmpfs /small:size=1m -e TMPDIR=/small`.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "needs /dev/shm and TMPDIR on filesystems smaller than one transport"]
fn full_transport_dirs_fail_spawn_instead_of_sigbus() {
    assert!(SandboxGainChain::spawn(host_binary(), 0).is_err());
}

#[test]
fn editor_identity_uses_the_spawned_host_and_never_guesses_a_local_owner() {
    assert!(
        SandboxGainChain::local_fallback(0)
            .editor_process()
            .is_none()
    );
    let chain = SandboxGainChain::spawn(host_binary(), 0).unwrap();
    let (pid, executable) = chain.editor_process().unwrap();
    assert_ne!(pid, std::process::id());
    assert_eq!(executable, std::fs::canonicalize(host_binary()).unwrap());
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
        channel: 0,
        sample_offset: 17,
        key: 64,
        velocity: 111,
        note_on: true,
    }));
    assert!(chain.push_note_event(SandboxNoteEvent {
        channel: 0,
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

    let main_input = SandboxBusBuffer::new(0, 2, chain.block_frames());
    let sidechain_input = SandboxBusBuffer::new(1, 2, chain.block_frames());
    let main_output = SandboxBusBuffer::new(0, 2, chain.block_frames());
    let auxiliary_output = SandboxBusBuffer::new(1, 1, chain.block_frames());
    assert!(
        chain
            .process_bus_buffers_offline_block_checked(
                4,
                &[main_input, sidechain_input],
                &[main_output, auxiliary_output],
            )
            .is_err()
    );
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
fn system_au_native_multi_span_is_rejected_without_instance_qualification() {
    let Some((chain, component_id)) =
        float_au::scan_effects()
            .unwrap()
            .into_iter()
            .find_map(|descriptor| {
                SandboxGainChain::spawn_au(host_binary(), &descriptor.stable_id())
                    .ok()
                    .map(|chain| (chain, descriptor.stable_id()))
            })
    else {
        eprintln!("skipping system AU multi-span coverage: no instantiable system effect");
        return;
    };
    eprintln!("system AU multi-span component: {component_id}");
    let frames = 128;
    let inputs = [SandboxBusBuffer::new(0, 2, chain.block_frames())];
    let outputs = [SandboxBusBuffer::new(0, 2, chain.block_frames())];
    let spans = [
        SubspanRecord {
            frame_offset: 0,
            frames: 48,
            content_start: 0,
            loop_iteration: 0,
            beat_f64_bits: 0.0_f64.to_bits(),
            tempo_f64_bits: 120.0_f64.to_bits(),
            signature_numerator: 4,
            signature_denominator: 4,
            transport_flags: TRANSPORT_FLAG_VALID | TRANSPORT_FLAG_PLAYING,
            context_validity: 1,
        },
        SubspanRecord {
            frame_offset: 48,
            frames: 80,
            content_start: 0,
            loop_iteration: 1,
            beat_f64_bits: 0.0_f64.to_bits(),
            tempo_f64_bits: 90.0_f64.to_bits(),
            signature_numerator: 3,
            signature_denominator: 4,
            transport_flags: TRANSPORT_FLAG_VALID | TRANSPORT_FLAG_CYCLING,
            context_validity: 1,
        },
    ];
    let transport = SandboxTransportInfo {
        timeline_epoch: 1,
        ..SandboxTransportInfo::default()
    };
    chain.push_transport_info(transport);
    let context = SandboxBlockContext {
        session_id: chain.ipc_session_id(),
        stream_epoch: 9,
        transport_epoch: 1,
        plan_revision: 1,
        state_epoch: 1,
        render_start: 0,
        delivery_render_start: frames as u64,
    };
    let result = chain.process_bus_buffers_rt_block_with_context_and_subspans(
        frames, &inputs, &outputs, context, &spans,
    );
    assert!(
        !result.ready,
        "native AU has no vendor-backed span qualification"
    );
    assert!(outputs.iter().all(|bus| {
        bus.left()
            .iter()
            .chain(bus.right())
            .all(|sample| sample.load(std::sync::atomic::Ordering::Relaxed) == 0)
    }));
    assert_eq!(chain.health(), PluginHealth::Available);
    assert!((0..frames).all(|frame| {
        f32::from_bits(outputs[0].left()[frame].load(std::sync::atomic::Ordering::Relaxed))
            .is_finite()
            && f32::from_bits(outputs[0].right()[frame].load(std::sync::atomic::Ordering::Relaxed))
                .is_finite()
    }));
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
fn au_dense_seek_keeps_all_attacks_without_stopping_the_child() {
    let Some(dls) = float_au::scan_components()
        .unwrap()
        .into_iter()
        .find(|d| d.stable_id() == "aumu:dls :appl")
    else {
        eprintln!("skipping AU dense seek coverage: Apple DLS unavailable");
        return;
    };
    let chain = SandboxGainChain::spawn_au(host_binary(), &dls.stable_id()).unwrap();
    for timeline_epoch in 0..=1 {
        let mut peak = 0.0_f32;
        for i in 0..16 {
            chain.push_transport_info(SandboxTransportInfo {
                timeline_epoch,
                ..SandboxTransportInfo::default()
            });
            if i == 0 {
                for status in [0x80, 0x90] {
                    if status == 0x80 && timeline_epoch == 0 {
                        continue;
                    }
                    for key in 12..112 {
                        assert!(chain.push_midi_event(SandboxMidiEvent {
                            sample_offset: 0,
                            data: [status, key, 80]
                        }));
                    }
                }
            }
            let mut out = [0.; 256];
            if chain.process_interleaved_block_rt(&[0.; 256], &mut out) && i > 0 {
                peak = out.iter().fold(peak, |p, x| p.max(x.abs()));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(chain.poll_health(), PluginHealth::Available);
        assert!(peak > 0.001, "silent epoch {timeline_epoch}");
        assert_eq!(chain.input_event_diagnostics().dropped_events, 0);
    }
}

#[test]
fn au_instrument_keeps_the_first_attack_after_seek_and_resets_old_audio() {
    let Some(dls) = float_au::scan_components()
        .unwrap()
        .into_iter()
        .find(|d| d.stable_id() == "aumu:dls :appl")
    else {
        eprintln!("skipping AU seek coverage: Apple DLS unavailable");
        return;
    };
    let chain = SandboxGainChain::spawn_au(host_binary(), &dls.stable_id()).unwrap();
    let render = |timeline_epoch, attack| {
        let mut peak = 0.0_f32;
        let mut received = false;
        for i in 0..16 {
            chain.push_transport_info(SandboxTransportInfo {
                timeline_epoch,
                ..SandboxTransportInfo::default()
            });
            if i == 0 && attack {
                assert!(chain.push_midi_event(SandboxMidiEvent {
                    sample_offset: 0,
                    data: [0x90, 60, 110],
                }));
            }
            let mut out = [0.; 256];
            let ready = chain.process_interleaved_block_rt(&[0.; 256], &mut out);
            if i > 0 && ready {
                received = true;
                peak = out.iter().fold(peak, |p, x| p.max(x.abs()));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(received, "no audio reply after relocation");
        assert_eq!(chain.poll_health(), PluginHealth::Available);
        peak
    };
    assert_eq!(render(0, false), 0.0);
    assert!(render(1, true) > 0.001, "lost the chase from silence");
    assert_eq!(render(2, false), 0.0, "audio survived the reset");
}

#[test]
fn au_instrument_child_renders_midi_notes_and_restores_state_when_available() {
    let system = u32::from_be_bytes(*b"appl");
    let Some((chain, descriptor)) = float_au::scan_components()
        .unwrap()
        .into_iter()
        .filter(|descriptor| {
            descriptor.component_manufacturer == system
                && descriptor.is_instrument()
                && descriptor.accepts_midi()
        })
        .find_map(|descriptor| {
            SandboxGainChain::spawn_au(host_binary(), &descriptor.stable_id())
                .ok()
                .map(|chain| (chain, descriptor))
        })
    else {
        eprintln!("skipping AU instrument child coverage: no system MIDI instrument instantiated");
        return;
    };
    assert_eq!(chain.poll_health(), PluginHealth::Available);
    assert!(chain.accepts_midi());
    assert!(chain.is_instrument());

    let silence = [0.0_f32; 256];
    let mut output = [0.0_f32; 256];
    assert!(chain.push_note_event(SandboxNoteEvent {
        channel: 0,
        sample_offset: 0,
        key: 69,
        velocity: 100,
        note_on: true,
    }));
    let mut audible = false;
    for _ in 0..16 {
        let _ = chain.process_interleaved_block_rt(&silence, &mut output);
        std::thread::sleep(Duration::from_millis(10));
        audible |= output.iter().any(|sample| *sample != 0.0);
    }
    assert!(output.iter().all(|sample| sample.is_finite()));
    assert!(
        audible,
        "{} produced silence for a held MIDI note in the AU child",
        descriptor.stable_id()
    );

    let state = chain.save_state().unwrap();
    let parameter = chain.plugin_parameters().first().cloned();
    if let Some(parameter) = parameter.filter(|_| !state.is_empty()) {
        let original_value = chain.read_parameter(parameter.id).unwrap();
        let target = if original_value > parameter.min_plain {
            parameter.min_plain
        } else {
            parameter.max_plain
        };
        assert!(chain.push_parameter_event(SandboxParameterEvent {
            sample_offset: 0,
            parameter_id: parameter.id,
            value: target,
        }));
        pump(&chain, &silence, &mut output, 4);
        assert!((chain.read_parameter(parameter.id).unwrap() - target).abs() <= 1.0e-3);
        chain.load_state(&state).unwrap();
        assert!(
            (chain.read_parameter(parameter.id).unwrap() - original_value).abs() <= 1.0e-3,
            "{} did not restore its saved parameter",
            descriptor.stable_id()
        );
    } else {
        eprintln!(
            "{} does not expose restorable AU state and parameter metadata; MIDI render coverage still passed",
            descriptor.stable_id()
        );
    }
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
        channel: 0,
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
    let peak = output
        .iter()
        .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
    let rms = (output
        .iter()
        .map(|sample| f64::from(*sample).powi(2))
        .sum::<f64>()
        / output.len() as f64)
        .sqrt();
    eprintln!(
        "SDK synth final block: peak={peak:.8} rms={rms:.8} health={:?} underruns={}",
        chain.poll_health(),
        chain.underrun_count()
    );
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
// Drives the orphan through `/bin/sh` and `/bin/ps`; Windows has no parent-exit
// watch for the child yet.
#[cfg(unix)]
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
    let ready_started = std::time::Instant::now();
    let mut ready_content = String::new();
    while ready_started.elapsed() < Duration::from_secs(3) {
        ready_content = std::fs::read_to_string(&ready).unwrap_or_default();
        if ready_content.trim_start().starts_with("ready {") {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        ready_content.trim_start().starts_with("ready {"),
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
fn missed_output_deadline_does_not_latch_bypass_while_heartbeat_is_fresh() {
    // This tenant publishes readiness but never produces audio. Its initial
    // heartbeat is fresh, allowing a deterministic output miss to be tested
    // separately from the existing heartbeat/hang-deadline tests.
    let chain =
        SandboxGainChain::spawn_tenant(host_binary(), "builtin-test:dev.floatdaw.sandbox-hang", 0)
            .unwrap();
    let input = vec![0.25; chain.block_frames() * 2];
    let mut output = vec![0.0; input.len()];
    assert!(!chain.process_interleaved_block_rt(&input, &mut output));
    assert!(!chain.process_interleaved_block_rt(&input, &mut output));
    let missed = chain.underrun_count();
    assert!(missed > 0);
    assert_eq!(chain.poll_health(), PluginHealth::Available);
    // Subsequent blocks must still be submitted and counted, rather than
    // silently bypassed until the next health poll.
    assert!(!chain.process_interleaved_block_rt(&input, &mut output));
    assert!(chain.underrun_count() > missed);
    assert_eq!(chain.poll_health(), PluginHealth::Available);
}

#[test]
fn heartbeat_deadline_detects_hung_child_as_crashed() {
    let chain =
        SandboxGainChain::spawn_tenant(host_binary(), "builtin-test:dev.floatdaw.sandbox-hang", 0)
            .unwrap();
    let hang_deadline = std::time::Duration::from_secs(2);
    chain.set_hang_deadline(hang_deadline);
    // A short stall (an instrument loading its samples) only bypasses the
    // processor; the child and its state survive.
    std::thread::sleep(float_plugin_sandbox::SANDBOX_HEARTBEAT_DEADLINE * 2);
    assert_eq!(chain.poll_health(), PluginHealth::BypassedUnhealthy);
    // A stall past the hang deadline is a crash.
    std::thread::sleep(hang_deadline);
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
    // The latency change crosses process -> restartComponent -> main-thread
    // service -> shared memory. Poll to a bounded deadline instead of a fixed
    // block count so a loaded machine does not miss the window.
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while chain.dynamic_latency_samples() == initial_lat && std::time::Instant::now() < deadline {
        let _ = chain.process_interleaved_block_rt(&input, &mut output);
        std::thread::sleep(Duration::from_millis(15));
        chain.poll_health();
    }

    let dynamic_lat = chain.dynamic_latency_samples();
    assert_ne!(dynamic_lat, initial_lat);
}

#[test]
fn vst3_native_latency_publication_preserves_raw_and_resets() {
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
    // Native DSP owns its delay: the deterministic tenant's 4096-sample
    // delay-line bound must not clamp the published native latency. Wait for
    // the restart notification, not a clamp flag or a fixed block count.
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while chain.raw_latency_samples() <= 4096 && std::time::Instant::now() < deadline {
        let _ = chain.process_interleaved_block_rt(&input, &mut output);
        std::thread::sleep(Duration::from_millis(15));
        assert_eq!(chain.poll_health(), PluginHealth::Available);
    }

    let raw_lat = chain.raw_latency_samples();
    assert!(
        raw_lat > 4096,
        "native high-latency notification not received: {raw_lat}"
    );
    assert!(!chain.is_latency_clamped());
    let transport_latency =
        float_plugin_sandbox::SANDBOX_TRANSPORT_LATENCY_BLOCKS * chain.block_frames() as u32;
    assert_eq!(chain.dynamic_latency_samples(), raw_lat + transport_latency);

    // HostChecker computes uint32(value * 10 seconds * process sample rate),
    // so zero must publish exactly zero on the same child, at any sample rate.
    assert!(chain.push_parameter_event(SandboxParameterEvent {
        sample_offset: 0,
        parameter_id: 1002,
        value: 0.0,
    }));

    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while chain.raw_latency_samples() != 0 && std::time::Instant::now() < deadline {
        let _ = chain.process_interleaved_block_rt(&input, &mut output);
        std::thread::sleep(Duration::from_millis(15));
        assert_eq!(chain.poll_health(), PluginHealth::Available);
    }

    assert_eq!(chain.poll_health(), PluginHealth::Available);
    assert_eq!(chain.raw_latency_samples(), 0);
    assert!(!chain.is_latency_clamped());
    assert_eq!(chain.dynamic_latency_samples(), transport_latency);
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

#[test]
fn helper_processes_multi_subspan_context_in_one_original_quantum() {
    use std::sync::atomic::Ordering;

    let chain = SandboxGainChain::spawn(host_binary(), 0).unwrap();
    let frames = 64;
    let inputs = [SandboxBusBuffer::new(0, 2, chain.block_frames())];
    let outputs = [SandboxBusBuffer::new(0, 2, chain.block_frames())];
    let spans = [
        SubspanRecord {
            frame_offset: 0,
            frames: 24,
            content_start: 1_000,
            loop_iteration: 0,
            beat_f64_bits: 4.0_f64.to_bits(),
            tempo_f64_bits: 120.0_f64.to_bits(),
            signature_numerator: 4,
            signature_denominator: 4,
            transport_flags: TRANSPORT_FLAG_VALID | TRANSPORT_FLAG_PLAYING,
            context_validity: 1,
        },
        SubspanRecord {
            frame_offset: 24,
            frames: 40,
            content_start: 0,
            loop_iteration: 1,
            beat_f64_bits: 0.0_f64.to_bits(),
            tempo_f64_bits: 60.0_f64.to_bits(),
            signature_numerator: 3,
            signature_denominator: 4,
            transport_flags: TRANSPORT_FLAG_VALID | TRANSPORT_FLAG_CYCLING,
            context_validity: 1,
        },
    ];
    for frame in 0..frames {
        inputs[0].left()[frame].store(1.0_f32.to_bits(), Ordering::Relaxed);
        inputs[0].right()[frame].store((-1.0_f32).to_bits(), Ordering::Relaxed);
    }

    let mut rendered = false;
    // This checks subspan/context processing, not a real-time scheduling deadline.
    // Do not publish another logical callback while the first request is pending:
    // a skipped request correctly latches InputGap and cannot satisfy strict adoption.
    for block_index in 0..2_u64 {
        if block_index == 1 {
            assert_eq!(chain.input_submission_sequence_for_test(), 1);
            let deadline = std::time::Instant::now() + Duration::from_millis(200);
            while !chain.input_submission_completed_for_test() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "helper did not publish the first multi-subspan request"
                );
                std::thread::yield_now();
            }
        }
        let render_start = block_index * frames as u64;
        let transport = SandboxTransportInfo {
            timeline_epoch: 1,
            ..SandboxTransportInfo::default()
        };
        chain.push_transport_info(transport);
        let context = SandboxBlockContext {
            session_id: chain.ipc_session_id(),
            stream_epoch: 7,
            transport_epoch: 1,
            plan_revision: 2,
            state_epoch: 3,
            render_start,
            delivery_render_start: render_start + frames as u64,
        };
        let result = chain.process_bus_buffers_rt_block_with_context_and_subspans(
            frames, &inputs, &outputs, context, &spans,
        );
        if result.ready {
            assert_eq!(block_index, 1);
            assert_eq!(result.output_frames, frames);
            assert_eq!(chain.underrun_count(), 0);
            // Independent offline reference applies tempo, loop, meter, and
            // transport state at each content boundary without splitting Q.
            for frame in 0..frames {
                let expected = if frame < 24 { 1.0_f32 } else { 0.1546875_f32 };
                let left = f32::from_bits(outputs[0].left()[frame].load(Ordering::Relaxed));
                let right = f32::from_bits(outputs[0].right()[frame].load(Ordering::Relaxed));
                assert_eq!(left, expected, "frame {frame}");
                assert_eq!(right, -expected, "frame {frame}");
            }
            rendered = true;
            break;
        }
        assert_eq!(block_index, 0, "completed request must be adopted when due");
    }
    assert!(
        rendered,
        "helper did not return a completed multi-subspan block"
    );
}

#[test]
fn sandbox_note_event_encodes_midi_channel() {
    let chain = SandboxGainChain::local_fallback(0);
    assert!(chain.push_note_event(SandboxNoteEvent {
        channel: 9,
        sample_offset: 10,
        key: 36,
        velocity: 100,
        note_on: true,
    }));
    assert!(chain.push_note_event(SandboxNoteEvent {
        channel: 9,
        sample_offset: 20,
        key: 36,
        velocity: 0,
        note_on: false,
    }));
    let queued = chain.queued_midi_events_for_test();
    assert_eq!(queued.len(), 2);
    assert_eq!(queued[0].data, [0x99, 36, 100]);
    assert_eq!(queued[1].data, [0x89, 36, 0]);
}

#[test]
fn sandbox_transport_info_push_and_read() {
    let chain = SandboxGainChain::local_fallback(0);
    let info = SandboxTransportInfo {
        sample_rate: 48000.0,
        tempo: 135.5,
        project_time_samples: 96000,
        project_time_music: 16.0,
        bar_position_music: 12.0,
        time_sig_numerator: 3,
        time_sig_denominator: 4,
        flags: TRANSPORT_FLAG_PLAYING | TRANSPORT_FLAG_VALID,
        _reserved: [0; 3],
        cycle_start_music: 4.0,
        cycle_end_music: 12.0,
        timeline_epoch: 7,
    };
    chain.push_transport_info(info);
}

const MIDI_PROBE_TENANT: &str = "builtin-test:dev.floatdaw.sandbox-midi-probe";

/// Publishes blocks until the probe reports `expected` sounding voices.
fn wait_for_sounding_voices(chain: &SandboxGainChain, expected: f32) -> bool {
    let input = vec![0.0; chain.block_frames() * 2];
    let mut output = vec![f32::NAN; input.len()];
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if chain.process_interleaved_block_rt(&input, &mut output) && output[0] == expected {
            return true;
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    false
}

fn publish_quickly(chain: &SandboxGainChain) {
    let input = vec![0.0; chain.block_frames() * 2];
    let mut output = vec![0.0; input.len()];
    let _ = chain.process_interleaved_block_rt(&input, &mut output);
}

fn probe_note(key: u8, note_on: bool) -> SandboxNoteEvent {
    SandboxNoteEvent {
        channel: 0,
        sample_offset: 0,
        key,
        velocity: if note_on { 100 } else { 0 },
        note_on,
    }
}

#[test]
fn offline_reset_releases_held_and_sustained_voices_before_hard_silence() {
    let chain = SandboxGainChain::spawn_tenant(host_binary(), MIDI_PROBE_TENANT, 0).unwrap();
    let block = || {
        assert!(chain.begin_block(128));
        chain
            .process_block_offline(128)
            .then(|| chain.output_frame(0).unwrap().0)
    };
    for _ in 0..2 {
        chain.reset_for_offline_render().unwrap();
        assert_eq!(block(), None);
        let (_, release) = chain.published_midi_events_for_test();
        assert!(!release.iter().any(|event| event.data[1] == 120));
        chain.queue_offline_all_sound_off().unwrap();
        // The first packet alone must already have released both voices.
        assert_eq!(block(), Some(0.0));
        let (_, hard_stop) = chain.published_midi_events_for_test();
        assert_eq!(hard_stop.len(), 16);
        for (channel, event) in hard_stop.iter().enumerate() {
            assert_eq!(event.data, [0xb0 | channel as u8, 120, 0]);
            assert_eq!(event.sample_offset, 0);
        }
        chain.rebase_offline_render_after_warmup().unwrap();

        assert_eq!(block(), None);
        assert!(chain.push_midi_event(SandboxMidiEvent {
            sample_offset: 0,
            data: [0xb0, 64, 127]
        }));
        assert!(chain.push_note_event(probe_note(60, true)));
        assert!(chain.push_note_event(probe_note(62, true)));
        assert_eq!(block(), Some(0.0));
        assert!(chain.push_note_event(probe_note(60, false)));
        assert_eq!(block(), Some(2.0));
        assert_eq!(block(), Some(2.0));
    }
}

fn stall_probe(chain: &SandboxGainChain, milliseconds: f64) {
    assert!(chain.push_parameter_event(SandboxParameterEvent {
        sample_offset: 0,
        parameter_id: MIDI_PROBE_STALL_PARAMETER,
        value: milliseconds,
    }));
    publish_quickly(chain);
    // Let the child pick the block up and enter its stall.
    std::thread::sleep(Duration::from_millis(40));
}

#[test]
fn note_off_published_while_the_child_is_behind_still_releases_the_voice() {
    let chain = SandboxGainChain::spawn_tenant(host_binary(), MIDI_PROBE_TENANT, 0).unwrap();
    assert!(chain.push_note_event(probe_note(60, true)));
    assert!(chain.push_note_event(probe_note(64, true)));
    assert!(wait_for_sounding_voices(&chain, 2.0));

    stall_probe(&chain, 150.0);
    // These blocks are published while the child sleeps. It must drain every
    // queued input in order, including the note-off, after the stall ends.
    assert!(chain.push_note_event(probe_note(60, false)));
    publish_quickly(&chain);
    publish_quickly(&chain);
    publish_quickly(&chain);
    // Keep all four pending blocks inside the ring until the stall is over.
    publish_quickly(&chain);
    std::thread::sleep(Duration::from_millis(200));

    // Key 64 is still held, so a panic release would read 0 instead of 1.
    assert!(
        wait_for_sounding_voices(&chain, 1.0),
        "queued note-off was not delivered: {:?}",
        chain.input_event_diagnostics()
    );
    let diagnostics = chain.input_event_diagnostics();
    assert_eq!(diagnostics.recovered_blocks, 0, "{diagnostics:?}");
    assert_eq!(diagnostics.lost_blocks, 0, "{diagnostics:?}");
    assert_eq!(diagnostics.dropped_events, 0, "{diagnostics:?}");
    assert_eq!(diagnostics.forced_releases, 0, "{diagnostics:?}");
}

#[test]
fn unrecoverable_skip_releases_every_voice_instead_of_leaving_it_stuck() {
    let chain = SandboxGainChain::spawn_tenant(host_binary(), MIDI_PROBE_TENANT, 0).unwrap();
    assert!(chain.push_note_event(probe_note(60, true)));
    assert!(chain.push_midi_event(SandboxMidiEvent {
        sample_offset: 0,
        data: [0xb0, 64, 127],
    }));
    assert!(wait_for_sounding_voices(&chain, 1.0));

    stall_probe(&chain, 200.0);
    // The note-off and pedal release fall outside the ring before the child
    // wakes up, so they cannot be replayed.
    assert!(chain.push_note_event(probe_note(60, false)));
    assert!(chain.push_midi_event(SandboxMidiEvent {
        sample_offset: 0,
        data: [0xb0, 64, 0],
    }));
    for _ in 0..12 {
        publish_quickly(&chain);
    }

    assert!(
        wait_for_sounding_voices(&chain, 0.0),
        "lost note-off left a voice sounding: {:?}; underruns={}",
        chain.input_event_diagnostics(),
        chain.underrun_count()
    );
    assert!(chain.input_event_diagnostics().lost_blocks > 0);
}
