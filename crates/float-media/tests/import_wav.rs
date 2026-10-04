//! Phase 0 WAV import and proxy integration tests.

use std::fs::File;
use std::io::Read;

use float_core::{MediaId, MediaStorageMode};
use float_media::MediaImportService;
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

fn write_test_aiff(path: &std::path::Path) {
    // One-channel, four-frame, 16-bit PCM AIFF at 48 kHz. The 80-bit extended
    // sample-rate bytes are the canonical representation of 48000.
    let samples = [0_i16, 8_192, -8_192, 16_384];
    let data_len = (samples.len() * 2) as u32;
    let form_size = 4 + (8 + 18) + (8 + 8 + data_len);
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"FORM");
    bytes.extend_from_slice(&form_size.to_be_bytes());
    bytes.extend_from_slice(b"AIFFCOMM");
    bytes.extend_from_slice(&18_u32.to_be_bytes());
    bytes.extend_from_slice(&1_u16.to_be_bytes());
    bytes.extend_from_slice(&(samples.len() as u32).to_be_bytes());
    bytes.extend_from_slice(&16_u16.to_be_bytes());
    bytes.extend_from_slice(&[0x40, 0x0e, 0xbb, 0x80, 0, 0, 0, 0, 0, 0]);
    bytes.extend_from_slice(b"SSND");
    bytes.extend_from_slice(&(8 + data_len).to_be_bytes());
    bytes.extend_from_slice(&0_u32.to_be_bytes());
    bytes.extend_from_slice(&0_u32.to_be_bytes());
    for sample in samples {
        bytes.extend_from_slice(&sample.to_be_bytes());
    }
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn import_copies_hashes_and_writes_project_rate_f32_proxy() {
    let source_dir = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let source = source_dir.path().join("source.wav");
    let input: Vec<f32> = (0..4410)
        .map(|index| (index as f32 * 0.01).sin() * 0.5)
        .collect();
    write_test_wave(&source, 44_100, &input);

    let imported = MediaImportService::new(project_dir.path(), 48_000)
        .import_wav(&source, MediaId::from_uuid(Uuid::from_u128(1)))
        .unwrap();

    assert_eq!(imported.source_sample_rate(), 44_100);
    assert_eq!(imported.buffer().sample_rate(), 48_000);
    assert_eq!(imported.buffer().channels(), 1);
    assert_eq!(imported.buffer().frames(), 4800);
    assert_eq!(
        imported.asset().storage_mode(),
        MediaStorageMode::CopiedOriginal
    );
    assert!(imported.original_path().is_file());
    assert!(imported.proxy_path().is_file());

    let mut reader = hound::WavReader::open(imported.proxy_path()).unwrap();
    assert_eq!(reader.spec().sample_format, hound::SampleFormat::Float);
    assert_eq!(reader.spec().sample_rate, 48_000);
    assert_eq!(reader.samples::<f32>().count(), 4800);

    let mut original = Vec::new();
    File::open(&source)
        .unwrap()
        .read_to_end(&mut original)
        .unwrap();
    assert_eq!(
        imported.asset().hash(),
        blake3::hash(&original).to_hex().as_str()
    );
}

#[test]
fn matching_sample_rate_preserves_decoded_samples_exactly() {
    let source_dir = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let source = source_dir.path().join("source.wav");
    let input = [0.0, -0.25, 0.5, 1.0, -1.0, 0.125];
    write_test_wave(&source, 48_000, &input);

    let imported = MediaImportService::new(project_dir.path(), 48_000)
        .import_wav(&source, MediaId::from_uuid(Uuid::from_u128(2)))
        .unwrap();

    assert_eq!(imported.buffer().samples(), input);
}

#[test]
fn aiff_pcm_decodes_to_the_same_project_proxy_path_as_wav() {
    let source_dir = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let source = source_dir.path().join("source.aiff");
    write_test_aiff(&source);

    let imported = MediaImportService::new(project_dir.path(), 48_000)
        .import_wav(&source, MediaId::from_uuid(Uuid::from_u128(4)))
        .unwrap();

    assert_eq!(imported.source_sample_rate(), 48_000);
    assert_eq!(imported.buffer().frames(), 4);
    assert!(
        imported
            .proxy_path()
            .extension()
            .is_some_and(|ext| ext == "wav")
    );
    assert!(
        imported
            .original_path()
            .extension()
            .is_some_and(|ext| ext == "aiff")
    );
}

#[test]
fn non_wave_input_is_rejected_before_project_files_are_created() {
    let source_dir = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let source = source_dir.path().join("not.wav");
    std::fs::write(&source, b"not a wave").unwrap();

    let result = MediaImportService::new(project_dir.path(), 48_000)
        .import_wav(&source, MediaId::from_uuid(Uuid::from_u128(3)));

    assert!(result.is_err());
    assert!(!project_dir.path().join("media").exists());
}

#[test]
fn aac_import_drops_encoder_priming_and_padding() {
    // FFmpeg-encoded AAC (1024 priming frames recorded in the MP4 edit list) of
    // 24 000 frames with a 3 kHz burst starting exactly at frame 12 000.
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/aac_priming_click.m4a");
    let project = tempdir().unwrap();
    let imported = MediaImportService::new(project.path(), 48_000)
        .import_wav(&fixture, MediaId::from_uuid(Uuid::new_v4()))
        .unwrap();
    let buffer = imported.buffer();
    assert_eq!(
        buffer.frames(),
        24_000,
        "edit-list length is the audible length"
    );
    let onset = (0..buffer.frames())
        .find(|&frame| buffer.sample_at(frame, 0).abs() > 0.05)
        .unwrap();
    // The burst's Hann window needs a few dozen frames to cross the threshold.
    assert!(
        (12_000..12_080).contains(&onset),
        "burst onset at {onset}, expected just after 12 000"
    );
}
