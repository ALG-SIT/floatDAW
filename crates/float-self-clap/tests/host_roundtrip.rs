//! External-binary self CLAP regression.

use std::path::PathBuf;

use float_clap_host_adapter::{ParameterEvent, ProcessConfig, process_stereo_binary_configured};
use float_dsp::{Compressor, StereoProcessor, ThreeBandEq};

const FLOAT_REQUIRE_SELF_CLAP_ENV: &str = "FLOAT_REQUIRE_SELF_CLAP";

fn built_library_path() -> PathBuf {
    if let Some(path) = std::env::var_os("FLOAT_SELF_CLAP_PATH") {
        return PathBuf::from(path);
    }
    let mut path = std::env::current_exe().unwrap();
    while path
        .file_name()
        .is_some_and(|name| name != "debug" && name != "release")
    {
        path.pop();
    }
    path.push(format!(
        "{}float_self_clap{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ));
    path
}

fn self_clap_or_skip(test_name: &str) -> Option<PathBuf> {
    let built = built_library_path();
    if built.is_file() {
        eprintln!(
            "running {test_name} with self CLAP binary={}",
            built.display()
        );
        return Some(built);
    }
    let message = if std::env::var_os("FLOAT_SELF_CLAP_PATH").is_some() {
        format!("FLOAT_SELF_CLAP_PATH is set, but self CLAP cdylib was not built: {built:?}")
    } else {
        format!("self CLAP cdylib was not built: {built:?}; run scripts/test-self-clap.sh")
    };
    if std::env::var_os("FLOAT_SELF_CLAP_PATH").is_some()
        || std::env::var_os(FLOAT_REQUIRE_SELF_CLAP_ENV).is_some()
    {
        panic!("{test_name} requires self CLAP binary: {message}");
    }
    eprintln!("skipping {test_name}: {message}");
    None
}

#[test]
fn binary_loaded_self_clap_matches_builtin_eq_with_tolerance() {
    let Some(built) =
        self_clap_or_skip("binary_loaded_self_clap_matches_builtin_eq_with_tolerance")
    else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let clap = temp.path().join("FloatDSP.clap");
    std::fs::copy(&built, &clap).unwrap();

    let input: Vec<f32> = (0..512)
        .flat_map(|frame| {
            let sample = ((frame as f32) * 0.03125).sin() * 0.25;
            [sample, -sample]
        })
        .collect();
    let mut expected = input.clone();
    ThreeBandEq::new(48_000).process_stereo(&mut expected);
    let actual = float_clap_host_adapter::process_stereo_binary(
        &clap,
        "dev.floatdaw.self-eq",
        48_000,
        &input,
    )
    .unwrap();

    let peak = expected
        .iter()
        .zip(&actual)
        .map(|(left, right)| (left - right).abs())
        .fold(0.0_f32, f32::max);
    let rms = (expected
        .iter()
        .zip(&actual)
        .map(|(left, right)| {
            let error = f64::from(left - right);
            error * error
        })
        .sum::<f64>()
        / expected.len() as f64)
        .sqrt();
    assert!(peak <= 1.0e-6, "peak error {peak}");
    assert!(rms <= 1.0e-7, "RMS error {rms}");
}

#[test]
fn binary_loaded_self_clap_extensions_and_events_match_builtin() {
    let Some(built) =
        self_clap_or_skip("binary_loaded_self_clap_extensions_and_events_match_builtin")
    else {
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let clap = temp.path().join("FloatDSP.clap");
    std::fs::copy(&built, &clap).unwrap();
    let input: Vec<f32> = (0..256)
        .flat_map(|frame| {
            let sample = ((frame as f32) * 0.07).sin() * 0.5;
            [sample, sample * 0.75]
        })
        .collect();

    let configured = process_stereo_binary_configured(
        &clap,
        "dev.floatdaw.self-eq",
        48_000,
        &input,
        &ProcessConfig {
            flushed_parameters: vec![(0, 4.5), (1, -3.0), (2, 2_400.0), (3, 2.0)],
            state: None,
            events: Vec::new(),
        },
    )
    .unwrap();
    assert_eq!(configured.parameter_count, 4);
    assert_eq!(configured.latency_samples, 0);
    let mut expected = input.clone();
    let mut builtin = ThreeBandEq::new(48_000);
    assert!(builtin.set_parameter("low_gain_db", 4.5));
    assert!(builtin.set_parameter("mid_gain_db", -3.0));
    assert!(builtin.set_parameter("mid_frequency_hz", 2_400.0));
    assert!(builtin.set_parameter("high_gain_db", 2.0));
    builtin.process_stereo(&mut expected);
    assert_tolerance(&expected, &configured.audio);

    let restored = process_stereo_binary_configured(
        &clap,
        "dev.floatdaw.self-eq",
        48_000,
        &input,
        &ProcessConfig {
            state: Some(configured.state),
            ..ProcessConfig::default()
        },
    )
    .unwrap();
    assert_tolerance(&expected, &restored.audio);

    let event_result = process_stereo_binary_configured(
        &clap,
        "dev.floatdaw.self-eq",
        48_000,
        &input,
        &ProcessConfig {
            events: vec![
                ParameterEvent {
                    sample_offset: 64,
                    parameter_id: 1,
                    value: 3.0,
                },
                ParameterEvent {
                    sample_offset: 64,
                    parameter_id: 1,
                    value: 6.0,
                },
                ParameterEvent {
                    sample_offset: 255,
                    parameter_id: 3,
                    value: -4.0,
                },
            ],
            ..ProcessConfig::default()
        },
    )
    .unwrap();
    let mut event_expected = input.clone();
    let mut first = ThreeBandEq::new(48_000);
    first.process_stereo(&mut event_expected[..64 * 2]);
    assert!(first.set_parameter("mid_gain_db", 3.0));
    assert!(first.set_parameter("mid_gain_db", 6.0));
    first.process_stereo(&mut event_expected[64 * 2..255 * 2]);
    assert!(first.set_parameter("high_gain_db", -4.0));
    first.process_stereo(&mut event_expected[255 * 2..]);
    assert_tolerance(&event_expected, &event_result.audio);
}

#[test]
fn binary_loaded_self_compressor_extensions_and_events_match_builtin() {
    let Some(built) =
        self_clap_or_skip("binary_loaded_self_compressor_extensions_and_events_match_builtin")
    else {
        return;
    };
    let input: Vec<f32> = (0..512)
        .flat_map(|frame| {
            let sample = ((frame as f32) * 0.041).sin() * 0.85;
            [sample, sample * 0.8]
        })
        .collect();
    let configured = process_stereo_binary_configured(
        &built,
        "dev.floatdaw.self-comp",
        48_000,
        &input,
        &ProcessConfig {
            flushed_parameters: vec![(0, -24.0), (1, 6.0), (2, 4.0), (3, 180.0), (4, 3.0)],
            events: vec![
                ParameterEvent {
                    sample_offset: 128,
                    parameter_id: 4,
                    value: 1.0,
                },
                ParameterEvent {
                    sample_offset: 128,
                    parameter_id: 4,
                    value: 5.0,
                },
            ],
            state: None,
        },
    )
    .unwrap();
    assert_eq!(configured.parameter_count, 5);
    assert_eq!(configured.latency_samples, 0);

    let mut expected = input.clone();
    let mut builtin = Compressor::new(48_000);
    for (id, value) in [
        ("threshold_db", -24.0),
        ("ratio", 6.0),
        ("attack_ms", 4.0),
        ("release_ms", 180.0),
        ("makeup_gain_db", 3.0),
    ] {
        assert!(builtin.set_parameter(id, value));
    }
    builtin.process_stereo(&mut expected[..128 * 2]);
    assert!(builtin.set_parameter("makeup_gain_db", 1.0));
    assert!(builtin.set_parameter("makeup_gain_db", 5.0));
    builtin.process_stereo(&mut expected[128 * 2..]);
    assert_tolerance(&expected, &configured.audio);

    let restored = process_stereo_binary_configured(
        &built,
        "dev.floatdaw.self-comp",
        48_000,
        &input,
        &ProcessConfig {
            state: Some(configured.state),
            ..ProcessConfig::default()
        },
    )
    .unwrap();
    let mut restored_expected = input;
    let mut restored_builtin = Compressor::new(48_000);
    for (id, value) in [
        ("threshold_db", -24.0),
        ("ratio", 6.0),
        ("attack_ms", 4.0),
        ("release_ms", 180.0),
        ("makeup_gain_db", 5.0),
    ] {
        assert!(restored_builtin.set_parameter(id, value));
    }
    restored_builtin.process_stereo(&mut restored_expected);
    assert_tolerance(&restored_expected, &restored.audio);
}

fn assert_tolerance(expected: &[f32], actual: &[f32]) {
    let peak = expected
        .iter()
        .zip(actual)
        .map(|(left, right)| (left - right).abs())
        .fold(0.0_f32, f32::max);
    let rms = (expected
        .iter()
        .zip(actual)
        .map(|(left, right)| {
            let error = f64::from(left - right);
            error * error
        })
        .sum::<f64>()
        / expected.len() as f64)
        .sqrt();
    assert!(peak <= 1.0e-6, "peak error {peak}");
    assert!(rms <= 1.0e-7, "RMS error {rms}");
}
