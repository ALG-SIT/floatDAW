//! Phase 1 acceptance: storage_mode transitions, missing-file resolver, proxy-only
//! playback continuation, and peak pyramid generation/persistence.

use std::sync::Arc;

use float_core::{MediaId, MediaStorageMode};
use float_media::{
    ImportOwnership, MediaBuffer, MediaError, MediaImportService, MediaIssue,
    MissingFileResolution, PeakPyramid, load_or_rebuild_peak_pyramid, load_playback_buffer,
    load_wav_buffer, peaks_cache_path, resolve_media_ref, resolve_missing_original,
    verify_media_asset, verify_pool,
};
use tempfile::tempdir;
use uuid::Uuid;

fn write_test_wave(path: &std::path::Path, sample_rate: u32, samples: &[f32]) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for sample in samples {
        writer.write_sample(*sample).unwrap();
    }
    writer.finalize().unwrap();
}

fn write_test_pcm16_wave(path: &std::path::Path, sample_rate: u32, samples: &[i16]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    for sample in samples {
        writer.write_sample(*sample).unwrap();
    }
    writer.finalize().unwrap();
}

fn add_junk_chunk_before_pcm_data(path: &std::path::Path) {
    let mut bytes = std::fs::read(path).unwrap();
    assert_eq!(&bytes[36..40], b"data");
    bytes.splice(
        36..36,
        [b'J', b'U', b'N', b'K', 4, 0, 0, 0, b't', b'e', b's', b't'],
    );
    let riff_size = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) + 12;
    bytes[4..8].copy_from_slice(&riff_size.to_le_bytes());
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn stale_peak_cache_is_rebuilt_for_the_complete_buffer() {
    let project_dir = tempdir().unwrap();
    let path = peaks_cache_path(project_dir.path(), "stale", 48_000);
    let partial = MediaBuffer::new(vec![0.25_f32; 64], 1, 48_000).unwrap();
    PeakPyramid::build_with_base(&partial, 16)
        .save(&path)
        .unwrap();
    let complete = MediaBuffer::new(vec![0.25_f32; 256], 1, 48_000).unwrap();
    let rebuilt = load_or_rebuild_peak_pyramid(&path, &complete).unwrap();
    assert_eq!(rebuilt.frames(), 256);
    assert!(rebuilt.matches_buffer(&complete));
    assert_eq!(PeakPyramid::load(&path).unwrap().frames(), 256);
}

fn media_id(value: u128) -> MediaId {
    MediaId::from_uuid(Uuid::from_u128(value))
}

/// v3 §13 Phase 1: external original欠損時、proxyで再生継続できる(ProxyOnlyRecovered遷移)。
#[test]
fn missing_external_original_recovers_to_proxy_only_and_keeps_playing() {
    let source_dir = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let source = source_dir.path().join("external.wav");
    let input: Vec<f32> = (0..4800).map(|index| (index as f32 * 0.01).sin()).collect();
    write_test_wave(&source, 48_000, &input);

    // Reference import: the original stays external.
    let imported = MediaImportService::new(project_dir.path(), 48_000)
        .import_wav_with_ownership(&source, media_id(1), ImportOwnership::ReferenceOriginal)
        .unwrap();
    let asset = imported.asset().clone();
    assert_eq!(
        asset.storage_mode(),
        MediaStorageMode::ExternalOriginalWithProxy
    );
    assert!(verify_media_asset(project_dir.path(), &asset, true).is_empty());

    // The external original disappears.
    std::fs::remove_file(&source).unwrap();
    let issues = verify_pool(project_dir.path(), std::slice::from_ref(&asset));
    assert_eq!(issues.len(), 1);
    assert!(matches!(issues[0], MediaIssue::OriginalMissing { .. }));

    // Resolver option 2: continue with the proxy.
    let command = resolve_missing_original(
        project_dir.path(),
        &asset,
        &MissingFileResolution::ContinueWithProxy,
    )
    .unwrap();
    assert_eq!(command.storage_mode, MediaStorageMode::ProxyOnlyRecovered);
    assert_eq!(command.original_ref, None);

    // Playback continues from the project proxy.
    let buffer = load_playback_buffer(project_dir.path(), &asset, 1, 1, 48_000).unwrap();
    assert_eq!(buffer.frames(), 4800);
    assert_eq!(buffer.samples()[100], input[100]);
}

/// v3 §13 Phase 1: media hashとmissing file resolverが動く(再リンクのhash検証)。
#[test]
fn relink_verifies_hash_and_rejects_different_content() {
    let source_dir = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let source = source_dir.path().join("original.wav");
    let input: Vec<f32> = (0..1200).map(|index| (index as f32 * 0.02).cos()).collect();
    write_test_wave(&source, 48_000, &input);

    let imported = MediaImportService::new(project_dir.path(), 48_000)
        .import_wav_with_ownership(&source, media_id(2), ImportOwnership::ReferenceOriginal)
        .unwrap();
    let asset = imported.asset().clone();

    // The original moves somewhere else.
    let moved = source_dir.path().join("moved/original-elsewhere.wav");
    std::fs::create_dir_all(moved.parent().unwrap()).unwrap();
    std::fs::rename(&source, &moved).unwrap();
    assert!(!verify_media_asset(project_dir.path(), &asset, false).is_empty());

    // Relinking to an unrelated file is rejected by hash.
    let wrong = source_dir.path().join("wrong.wav");
    write_test_wave(&wrong, 48_000, &[0.5, -0.5, 0.25]);
    let rejected = resolve_missing_original(
        project_dir.path(),
        &asset,
        &MissingFileResolution::Relink {
            new_original: wrong,
        },
    );
    assert!(rejected.is_err());

    // Relinking to the moved identical file succeeds and records the new reference.
    let command = resolve_missing_original(
        project_dir.path(),
        &asset,
        &MissingFileResolution::Relink {
            new_original: moved.clone(),
        },
    )
    .unwrap();
    assert_eq!(
        command.storage_mode,
        MediaStorageMode::ExternalOriginalWithProxy
    );
    assert_eq!(
        command.original_ref.as_deref(),
        Some(moved.to_string_lossy().replace('\\', "/").as_str())
    );
}

/// Proxy and original both missing: silence placeholder keeps the timeline playable.
#[test]
fn silent_placeholder_when_proxy_is_also_missing() {
    let project_dir = tempdir().unwrap();
    let asset = float_core::MediaAsset::new(
        media_id(3),
        Some("/nonexistent/original.wav".to_owned()),
        "media/proxy/gone.wav",
        "hash-gone",
        MediaStorageMode::ExternalOriginalWithProxy,
    );
    let buffer = load_playback_buffer(project_dir.path(), &asset, 2, 1000, 48_000).unwrap();
    assert_eq!(buffer.frames(), 1000);
    assert!(buffer.samples().iter().all(|sample| *sample == 0.0));
}

#[test]
fn valid_pcm16_project_rate_proxy_still_loads_without_its_original() {
    let project_dir = tempdir().unwrap();
    let proxy = project_dir.path().join("media/proxy/pcm16.wav");
    let values = [8192_i16, -16384, 24576, -32768];
    write_test_pcm16_wave(&proxy, 48_000, &values);
    add_junk_chunk_before_pcm_data(&proxy);
    let asset = float_core::MediaAsset::new(
        media_id(20),
        None,
        "media/proxy/pcm16.wav",
        "hash-pcm16",
        MediaStorageMode::ProxyOnlyRecovered,
    );

    let buffer = load_playback_buffer(project_dir.path(), &asset, 1, 1, 48_000).unwrap();
    assert_eq!(buffer.sample_rate(), 48_000);
    assert!(buffer.is_resident());
    assert_eq!(buffer.samples().len(), values.len());
    for (actual, expected) in buffer.samples().iter().zip(values) {
        assert!((*actual - f32::from(expected) / 32768.0).abs() <= 1.0 / 32768.0);
    }
}

fn import_96k_recovery_fixture(
    project_dir: &std::path::Path,
    id: u128,
) -> (float_core::MediaAsset, Vec<f32>, Vec<f32>) {
    let source = project_dir.join(format!("source-{id}.wav"));
    let original: Vec<f32> = (0..9600)
        .map(|index| ((index as f32) * 0.031).sin() * 0.7)
        .collect();
    write_test_wave(&source, 96_000, &original);
    let imported = MediaImportService::new(project_dir, 48_000)
        .import_wav(&source, media_id(id))
        .unwrap();
    let expected_project_samples = imported.buffer().samples().to_vec();
    (imported.asset().clone(), original, expected_project_samples)
}

#[test]
fn wrong_rate_proxy_recovers_from_hash_verified_original_without_changing_asset() {
    let project_dir = tempdir().unwrap();
    let (asset, original, expected) = import_96k_recovery_fixture(project_dir.path(), 21);
    let proxy = resolve_media_ref(project_dir.path(), asset.proxy_ref());
    write_test_wave(&proxy, 96_000, &original);
    let asset_before = asset.clone();

    let recovered = load_playback_buffer(project_dir.path(), &asset, 2, 1, 48_000).unwrap();

    assert_eq!(recovered.sample_rate(), 48_000);
    assert_eq!(recovered.frames(), expected.len());
    assert_eq!(recovered.samples(), expected);
    assert_eq!(asset, asset_before);
    assert_eq!(
        hound::WavReader::open(proxy).unwrap().spec().sample_rate,
        48_000
    );
}

#[test]
fn truncated_proxy_recovers_from_hash_verified_original() {
    let project_dir = tempdir().unwrap();
    let (asset, _original, expected) = import_96k_recovery_fixture(project_dir.path(), 22);
    let proxy = resolve_media_ref(project_dir.path(), asset.proxy_ref());
    std::fs::OpenOptions::new()
        .write(true)
        .open(&proxy)
        .unwrap()
        .set_len(80)
        .unwrap();

    let recovered = load_playback_buffer(project_dir.path(), &asset, 2, 1, 48_000).unwrap();
    assert_eq!(recovered.sample_rate(), 48_000);
    assert_eq!(recovered.samples(), expected);
}

#[test]
fn proxy_recovery_rejects_original_with_a_different_hash() {
    let project_dir = tempdir().unwrap();
    let (asset, original, _) = import_96k_recovery_fixture(project_dir.path(), 23);
    let proxy = resolve_media_ref(project_dir.path(), asset.proxy_ref());
    write_test_wave(&proxy, 96_000, &original);
    let original_path = resolve_media_ref(project_dir.path(), asset.original_ref().unwrap());
    write_test_wave(&original_path, 96_000, &[0.25; 128]);

    let error = load_playback_buffer(project_dir.path(), &asset, 2, 1, 48_000).unwrap_err();
    assert!(matches!(
        error,
        MediaError::ProxyRecoveryHashMismatch { .. }
    ));
}

#[test]
fn proxy_recovery_rejects_missing_original_instead_of_silencing() {
    let project_dir = tempdir().unwrap();
    let (asset, original, _) = import_96k_recovery_fixture(project_dir.path(), 24);
    let proxy = resolve_media_ref(project_dir.path(), asset.proxy_ref());
    write_test_wave(&proxy, 96_000, &original);
    std::fs::remove_file(resolve_media_ref(
        project_dir.path(),
        asset.original_ref().unwrap(),
    ))
    .unwrap();

    let error = load_playback_buffer(project_dir.path(), &asset, 2, 1, 48_000).unwrap_err();
    assert!(matches!(error, MediaError::ProxyRecoveryUnavailable { .. }));
}

#[test]
fn proxy_recovery_atomically_replaces_file_without_invalidating_existing_mapping() {
    let project_dir = tempdir().unwrap();
    let (asset, original, expected) = import_96k_recovery_fixture(project_dir.path(), 25);
    let proxy = resolve_media_ref(project_dir.path(), asset.proxy_ref());
    write_test_wave(&proxy, 96_000, &original);
    let old_mapping = load_wav_buffer(&proxy).unwrap();

    let recovered = load_playback_buffer(project_dir.path(), &asset, 2, 1, 48_000).unwrap();

    // Atomic publication leaves an already mapped old inode readable until its owner drops it.
    assert_eq!(old_mapping.sample_rate(), 96_000);
    assert_eq!(old_mapping.samples(), original.as_slice());
    assert_eq!(recovered.sample_rate(), 48_000);
    assert_eq!(recovered.samples(), expected);
}

/// Peak pyramid: levels agree with brute-force min/max and survive a save/load roundtrip.
#[test]
fn peak_pyramid_matches_bruteforce_and_round_trips_through_cache() {
    let frames = 10_000usize;
    let samples: Vec<f32> = (0..frames * 2)
        .map(|index| (index as f32 * 0.37).sin() * ((index % 97) as f32 / 97.0))
        .collect();
    let buffer = MediaBuffer::new(Arc::<[f32]>::from(samples.clone()), 2, 48_000).unwrap();
    let pyramid = PeakPyramid::build_with_base(&buffer, 64);
    assert_eq!(pyramid.channels(), 2);
    assert_eq!(pyramid.frames(), frames as u64);

    // Query a window at a coarse resolution and compare against brute force.
    let start = 1_000u64;
    let end = 9_000u64;
    let bins = 10u32;
    assert!(pyramid.can_serve(start, end, bins));
    let peaks = pyramid.query(0, start, end, bins).unwrap();
    assert_eq!(peaks.len(), bins as usize * 2);
    for bin in 0..bins as u64 {
        let range_start = (start + (end - start) * bin / u64::from(bins)) as usize;
        let range_end = (start + (end - start) * (bin + 1) / u64::from(bins)) as usize;
        let mut min_value = f32::INFINITY;
        let mut max_value = f32::NEG_INFINITY;
        for frame in range_start..range_end {
            let sample = samples[frame * 2];
            min_value = min_value.min(sample);
            max_value = max_value.max(sample);
        }
        // The pyramid may widen the range to bin boundaries; it must contain the
        // brute-force envelope (a display envelope must never be narrower).
        assert!(
            peaks[bin as usize * 2] <= min_value + 1e-6,
            "bin {bin} min: pyramid {} bruteforce {min_value}",
            peaks[bin as usize * 2]
        );
        assert!(
            peaks[bin as usize * 2 + 1] >= max_value - 1e-6,
            "bin {bin} max: pyramid {} bruteforce {max_value}",
            peaks[bin as usize * 2 + 1]
        );
    }

    // cache/peaks roundtrip.
    let project_dir = tempdir().unwrap();
    let path = peaks_cache_path(project_dir.path(), "hash-x", 48_000);
    pyramid.save(&path).unwrap();
    let loaded = PeakPyramid::load(&path).unwrap();
    assert_eq!(loaded, pyramid);

    // A truncated cache file is rejected, never trusted.
    let bytes = std::fs::read(&path).unwrap();
    std::fs::write(&path, &bytes[..bytes.len() / 2]).unwrap();
    assert!(PeakPyramid::load(&path).is_none());
}
