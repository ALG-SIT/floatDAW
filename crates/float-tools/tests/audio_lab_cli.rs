//! Integration coverage for the `float-audio-lab` WAV verification commands.

use std::path::Path;
use std::process::Command;

use tempfile::TempDir;

fn write_float(path: &Path, samples: &[f32], sample_rate: u32) {
    let mut writer = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    for sample in samples {
        writer.write_sample(*sample).unwrap();
    }
    writer.finalize().unwrap();
}

fn write_int16(path: &Path, samples: &[i16], sample_rate: u32) {
    let mut writer = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for sample in samples {
        writer.write_sample(*sample).unwrap();
    }
    writer.finalize().unwrap();
}

fn json_output(output: std::process::Output) -> serde_json::Value {
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn synth_writes_deterministic_int16_wav() {
    let temp = TempDir::new().unwrap();
    let first = temp.path().join("first.wav");
    let second = temp.path().join("second.wav");
    for path in [&first, &second] {
        let output = Command::new(env!("CARGO_BIN_EXE_float-audio-lab"))
            .args(["synth", "--out"])
            .arg(path)
            .args(["--seconds", "0.01", "--kind", "noise"])
            .output()
            .unwrap();
        let report = json_output(output);
        assert_eq!(report["frames"], 480);
    }
    assert_eq!(
        std::fs::read(first).unwrap(),
        std::fs::read(&second).unwrap()
    );
    let reader = hound::WavReader::open(&second).unwrap();
    assert_eq!(reader.spec().sample_format, hound::SampleFormat::Int);
    assert_eq!(reader.spec().bits_per_sample, 16);
}

#[test]
fn analyze_sine_reports_peak_and_rms() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("sine.wav");
    let samples: Vec<_> = (0..48_000)
        .map(|index| (std::f32::consts::TAU * 440.0 * index as f32 / 48_000.0).sin() * 0.5)
        .collect();
    write_float(&path, &samples, 48_000);
    let output = Command::new(env!("CARGO_BIN_EXE_float-audio-lab"))
        .args(["analyze", "--wav"])
        .arg(&path)
        .output()
        .unwrap();
    let report = json_output(output);
    assert!((report["peak"].as_f64().unwrap() - 0.5).abs() < 0.001);
    assert!((report["rms"].as_f64().unwrap() - 0.5 / 2.0_f64.sqrt()).abs() < 0.001);
    assert_eq!(report["channels"], 1);
}

#[test]
fn analyze_normalizes_int16() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("integer.wav");
    write_int16(&path, &[0, 16_384, -16_384, 32_767], 48_000);
    let output = Command::new(env!("CARGO_BIN_EXE_float-audio-lab"))
        .args(["analyze", "--wav"])
        .arg(&path)
        .output()
        .unwrap();
    let report = json_output(output);
    assert!((report["peak"].as_f64().unwrap() - 32_767.0 / 32_768.0).abs() < 0.0001);
}

#[test]
fn compare_identical_files_is_identical() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("same.wav");
    write_float(&path, &[0.0, 0.25, -0.5], 48_000);
    let output = Command::new(env!("CARGO_BIN_EXE_float-audio-lab"))
        .args(["compare", "--wav"])
        .arg(&path)
        .args(["--reference"])
        .arg(&path)
        .output()
        .unwrap();
    let report = json_output(output);
    assert_eq!(report["identical"], true);
    assert_eq!(report["snr_db"], serde_json::Value::Null);
    assert_eq!(report["within_tolerance"], true);
}

#[test]
fn compare_difference_exits_three() {
    let temp = TempDir::new().unwrap();
    let wav = temp.path().join("wav.wav");
    let reference = temp.path().join("reference.wav");
    write_float(&wav, &[0.0, 0.25, -0.5], 48_000);
    write_float(&reference, &[0.0, 0.26, -0.5], 48_000);
    let output = Command::new(env!("CARGO_BIN_EXE_float-audio-lab"))
        .args(["compare", "--wav"])
        .arg(&wav)
        .args(["--reference"])
        .arg(&reference)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["first_divergence_frame"], 1);
    assert_eq!(report["within_tolerance"], false);
}
