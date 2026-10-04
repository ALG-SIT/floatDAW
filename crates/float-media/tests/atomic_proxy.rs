//! Regression tests for safe replacement of project-owned audio proxies.

use float_media::{load_wav_buffer, write_f32_wave, write_f32_wave_atomic};
use tempfile::tempdir;

#[test]
fn atomic_proxy_replace_keeps_existing_stream_mapping_valid() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("media/proxy/asset.wav");
    let old_samples = (0..4096)
        .map(|frame| (frame as f32 * 0.013).sin() * 0.25)
        .collect::<Vec<_>>();
    let new_samples = vec![0.5_f32; old_samples.len()];
    write_f32_wave(&path, &old_samples, 1, 48_000).unwrap();

    let mapped = load_wav_buffer(&path).unwrap();
    write_f32_wave_atomic(&path, &new_samples, 1, 96_000).unwrap();

    assert_eq!(mapped.sample_rate(), 48_000);
    assert_eq!(mapped.samples(), old_samples);
    let replacement = load_wav_buffer(&path).unwrap();
    assert_eq!(replacement.sample_rate(), 96_000);
    assert_eq!(replacement.samples(), new_samples);
}

#[test]
fn atomic_proxy_write_failure_preserves_existing_file() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("asset.wav");
    let original = (0..128)
        .map(|frame| frame as f32 / 128.0)
        .collect::<Vec<_>>();
    write_f32_wave(&path, &original, 1, 48_000).unwrap();
    let original_bytes = std::fs::read(&path).unwrap();

    assert!(write_f32_wave_atomic(&path, &[1.0, 2.0], 0, 96_000).is_err());

    assert_eq!(std::fs::read(&path).unwrap(), original_bytes);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}
