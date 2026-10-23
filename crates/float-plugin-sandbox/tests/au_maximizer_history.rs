//! Opt-in real-vendor regression; never loads an owner's song or saved preset.
#![cfg(target_os = "macos")]
use float_plugin_sandbox::{SandboxGainChain, SandboxParameterEvent};
use std::path::Path;

fn render(chain: &SandboxGainChain) -> Vec<f32> {
    chain.reset_for_offline_render().unwrap();
    let frames = chain.block_frames();
    let mut output = Vec::new();
    for block in 0..400 {
        assert!(chain.begin_block(frames));
        for frame in 0..frames {
            let sample =
                (((block * frames + frame) as f32 * std::f32::consts::TAU * 440.0 / 48000.0).sin())
                    * 0.7;
            assert!(chain.set_input_frame(frame, sample, sample));
        }
        if chain.process_block_offline(frames) && block > 20 {
            for frame in 0..frames {
                let (l, r) = chain.output_frame(frame).unwrap();
                assert!(l.is_finite() && r.is_finite());
                output.extend([l, r]);
            }
        }
    }
    assert!(output.iter().any(|v| v.abs() > 0.001));
    output
}

#[test]
#[ignore = "requires licensed Ozone Maximizer AU installed on macOS"]
fn ozone_maximizer_roundtrip_reads_live_values_and_renders_same_signal() {
    let descriptor = float_au::scan_effects()
        .unwrap()
        .into_iter()
        .find(|d| {
            d.name.to_ascii_lowercase().contains("ozone")
                && d.name.to_ascii_lowercase().contains("maximizer")
        })
        .expect("this explicit vendor test requires Ozone Maximizer AU");
    let chain = SandboxGainChain::spawn_au(
        Path::new(env!("CARGO_BIN_EXE_float-plugin-host")),
        &descriptor.stable_id(),
    )
    .unwrap();
    println!(
        "AU vendor: {} ({})",
        descriptor.name,
        descriptor.stable_id()
    );
    let mut targets = Vec::new();
    for (name, value) in [("threshold", -3.5), ("ceiling", -1.2), ("true peak", 1.0)] {
        let parameter = chain
            .plugin_parameters()
            .iter()
            .find(|p| p.name.to_ascii_lowercase().contains(name))
            .unwrap_or_else(|| panic!("missing {name}; metadata={:?}", chain.plugin_parameters()));
        assert!((parameter.min_plain..=parameter.max_plain).contains(&value));
        println!(
            "{} id={} default={} target={}",
            parameter.name, parameter.id, parameter.default_plain, value
        );
        targets.push((parameter.id, value, parameter.default_plain));
        assert!(chain.push_parameter_event(SandboxParameterEvent {
            sample_offset: 0,
            parameter_id: parameter.id,
            value
        }));
    }
    let _ = render(&chain);
    for &(id, value, _) in &targets {
        assert!((chain.read_parameter(id).unwrap() - value).abs() < 0.001);
    }
    let state = chain.save_state().unwrap();
    assert!(!state.is_empty());
    let before = render(&chain);
    for &(id, _, default) in &targets {
        assert!(chain.push_parameter_event(SandboxParameterEvent {
            sample_offset: 0,
            parameter_id: id,
            value: default
        }));
    }
    let _ = render(&chain);
    chain.load_state(&state).unwrap();
    for &(id, value, _) in &targets {
        let actual = chain.read_parameter(id).unwrap();
        println!("Restored id={id} actual={actual} expected={value}");
        assert!((actual - value).abs() < 0.001);
    }
    let after = render(&chain);
    assert_eq!(before.len(), after.len());
    let max_difference = before
        .iter()
        .zip(&after)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f32, f32::max);
    let rms_difference = (before
        .iter()
        .zip(&after)
        .map(|(a, b)| f64::from(a - b).powi(2))
        .sum::<f64>()
        / before.len() as f64)
        .sqrt();
    println!(
        "PCM samples={} max_abs_diff={max_difference} rms_diff={rms_difference} blob_bytes={}",
        before.len(),
        state.len()
    );
    assert!(
        max_difference < 0.001,
        "restored limiter differs from saved-state render"
    );
}
