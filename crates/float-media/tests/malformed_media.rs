//! Regression tests for malformed media, boundary layouts, and export quantization.

use float_core::MediaId;
use float_media::{
    MediaImportService, PeakPyramid, StreamingAudioExporter, export_audio_to_wav, load_wav_buffer,
    resample_interleaved,
};
use tempfile::tempdir;
use uuid::Uuid;

/// Builds a RIFF/WAVE file by hand so headers can hold values `hound` refuses to write.
fn riff_wave(
    format_tag: u16,
    channels: u16,
    sample_rate: u32,
    bits: u16,
    fmt_extra: &[u8],
    data: &[u8],
) -> Vec<u8> {
    let block_align = channels.wrapping_mul(bits / 8);
    let byte_rate = sample_rate.wrapping_mul(u32::from(block_align));
    let fmt_len = 16 + fmt_extra.len() as u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    let riff_len = 4 + (8 + fmt_len + fmt_len % 2) + (8 + data.len() as u32);
    bytes.extend_from_slice(&riff_len.to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&fmt_len.to_le_bytes());
    bytes.extend_from_slice(&format_tag.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&byte_rate.to_le_bytes());
    bytes.extend_from_slice(&block_align.to_le_bytes());
    bytes.extend_from_slice(&bits.to_le_bytes());
    bytes.extend_from_slice(fmt_extra);
    if fmt_len % 2 == 1 {
        bytes.push(0);
    }
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(data);
    bytes
}

fn pcm16(samples: &[i16]) -> Vec<u8> {
    samples
        .iter()
        .flat_map(|sample| sample.to_le_bytes())
        .collect()
}

fn import(bytes: &[u8]) -> Result<float_media::ImportedMedia, float_media::MediaError> {
    let source_dir = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let source = source_dir.path().join("malformed.wav");
    std::fs::write(&source, bytes).unwrap();
    MediaImportService::new(project_dir.path(), 48_000)
        .import_wav(&source, MediaId::from_uuid(Uuid::from_u128(7)))
}

#[test]
fn truncated_wav_imports_the_audio_that_is_present() {
    // A recorder that crashed mid-write leaves a data chunk that declares more
    // bytes than the file holds. The complete frames must still import.
    let mut bytes = riff_wave(1, 2, 48_000, 16, &[], &pcm16(&[1_000; 8_000]));
    bytes.truncate(bytes.len() - 1_001);
    let imported = import(&bytes).expect("truncated WAV keeps its complete packets");
    let frames = imported.buffer().frames();
    assert!(frames > 0 && frames < 4_000, "frames={frames}");
    assert!(
        imported
            .buffer()
            .samples()
            .iter()
            .all(|sample| (*sample - 1_000.0 / 32_768.0).abs() < 1.0e-6)
    );
}

#[test]
fn wav_with_no_audio_frames_is_still_rejected() {
    let bytes = riff_wave(1, 1, 48_000, 16, &[], &[]);
    assert!(import(&bytes).is_err());
}

#[test]
fn unaligned_f32_proxy_loads_resident_instead_of_reading_as_empty() {
    // An 18-byte `fmt ` chunk (cbSize = 0) is common for IEEE-float WAVs and puts
    // the sample data at byte 46, which is not 4-byte aligned.
    let dir = tempdir().unwrap();
    let path = dir.path().join("proxy.wav");
    let data: Vec<u8> = (0..1_000)
        .flat_map(|index| (index as f32 / 1_000.0).to_le_bytes())
        .collect();
    std::fs::write(&path, riff_wave(3, 1, 48_000, 32, &[0, 0], &data)).unwrap();

    let buffer = load_wav_buffer(&path).unwrap();
    assert_eq!(buffer.frames(), 1_000);
    assert_eq!(buffer.samples().len(), 1_000);
    assert_eq!(buffer.sample_at(500, 0), 0.5);
    let peaks = PeakPyramid::build(&buffer);
    assert_eq!(peaks.frames(), 1_000);
}

#[test]
fn resampling_rejects_zero_channels_and_zero_rates_instead_of_panicking() {
    for (channels, source, target) in [(0, 44_100, 48_000), (1, 0, 48_000), (1, 44_100, 0)] {
        assert!(matches!(
            resample_interleaved(&[0.0; 8], channels, source, target),
            Err(float_media::MediaError::InvalidAudioLayout)
        ));
    }
}

#[test]
fn corrupt_peak_cache_with_huge_counts_is_a_miss_not_a_panic() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("huge.fpk");
    let header = |level_count: u32, bins: u64| {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"FPK1");
        bytes.extend_from_slice(&1_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u32.to_le_bytes());
        bytes.extend_from_slice(&256_u32.to_le_bytes());
        bytes.extend_from_slice(&256_u64.to_le_bytes());
        bytes.extend_from_slice(&level_count.to_le_bytes());
        bytes.extend_from_slice(&256_u64.to_le_bytes());
        bytes.extend_from_slice(&bins.to_le_bytes());
        bytes
    };
    for bytes in [header(1, 1 << 60), header(u32::MAX, 1)] {
        std::fs::write(&path, bytes).unwrap();
        assert!(PeakPyramid::load(&path).is_none());
    }
}

fn read_i32_samples(path: &std::path::Path) -> Vec<i32> {
    hound::WavReader::open(path)
        .unwrap()
        .samples::<i32>()
        .map(Result::unwrap)
        .collect()
}

#[test]
fn integer_exports_round_to_the_nearest_step() {
    let dir = tempdir().unwrap();
    let lsb_24 = 1.0 / 8_388_608.0;
    let input = [0.9 * lsb_24, -0.9 * lsb_24, 2.6 * lsb_24, -2.6 * lsb_24];
    let expected = vec![1, -1, 3, -3];

    let path = dir.path().join("whole.wav");
    export_audio_to_wav(&path, &input, 1, 48_000, 48_000, 24).unwrap();
    assert_eq!(read_i32_samples(&path), expected);

    let path = dir.path().join("streamed.wav");
    let mut exporter = StreamingAudioExporter::create(&path, 1, 48_000, 48_000, 24).unwrap();
    exporter.write_interleaved(&input).unwrap();
    exporter.finalize().unwrap();
    assert_eq!(read_i32_samples(&path), expected);
}

#[test]
fn dithered_sixteen_bit_export_preserves_sub_lsb_level_on_average() {
    // With TPDF dither and rounding, a constant 0.75 LSB averages to 0.75 LSB.
    // Truncation toward zero averages to ~0.28 LSB.
    let dir = tempdir().unwrap();
    let input = vec![0.75_f32 / 32_768.0; 40_000];
    let mean = |path: &std::path::Path| {
        let samples = read_i32_samples(path);
        samples.iter().map(|sample| f64::from(*sample)).sum::<f64>() / samples.len() as f64
    };

    let path = dir.path().join("whole.wav");
    export_audio_to_wav(&path, &input, 1, 48_000, 48_000, 16).unwrap();
    assert!((mean(&path) - 0.75).abs() < 0.05, "mean={}", mean(&path));

    let path = dir.path().join("streamed.wav");
    let mut exporter = StreamingAudioExporter::create(&path, 1, 48_000, 48_000, 16).unwrap();
    exporter.write_interleaved(&input).unwrap();
    exporter.finalize().unwrap();
    assert!((mean(&path) - 0.75).abs() < 0.05, "mean={}", mean(&path));
}
