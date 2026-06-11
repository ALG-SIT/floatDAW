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
