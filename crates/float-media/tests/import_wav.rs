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

#[cfg(windows)]
#[test]
fn windows_long_path_stream_export_replaces_and_import_copies() {
    use std::os::windows::ffi::OsStrExt;

    let temp = tempdir().unwrap();
    let directory = temp.path().join("録音".repeat(118));
    std::fs::create_dir(&directory).unwrap();
    let source = directory.join("書き出し.wav");
    assert!(source.as_os_str().encode_wide().count() >= 260);
    std::fs::write(&source, b"existing contents").unwrap();
    let samples = [0.0_f32, 0.25, -0.5, 0.125];
    let mut exporter =
        float_media::StreamingAudioExporter::create(&source, 1, 48_000, 48_000, 32).unwrap();
    exporter.write_interleaved(&samples).unwrap();
    exporter.finalize().unwrap();
    let project = directory.join("プロジェクト");
    let imported = MediaImportService::new(&project, 48_000)
        .import_wav(&source, MediaId::from_uuid(Uuid::from_u128(1)))
        .unwrap();
    assert_eq!(imported.buffer().samples(), samples);
    assert_eq!(
        std::fs::read(imported.original_path()).unwrap(),
        std::fs::read(&source).unwrap()
    );
    assert!(imported.proxy_path().is_file());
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

#[test]
fn revertible_import_drop_removes_only_its_new_artifacts() {
    let source_dir = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let source = source_dir.path().join("rollback.wav");
    write_test_wave(&source, 48_000, &[0.1, -0.2, 0.3, -0.4]);

    let imported = MediaImportService::new(project_dir.path(), 48_000)
        .import_wav_observed_revertible(
            &source,
            MediaId::from_uuid(Uuid::new_v4()),
            float_media::ImportOwnership::CopyOriginal,
            &NeverCancel,
        )
        .unwrap();
    let original = imported.original_path().to_path_buf();
    let proxy = imported.proxy_path().to_path_buf();
    assert!(original.is_file());
    assert!(proxy.is_file());

    drop(imported);

    assert!(!original.exists());
    assert!(!proxy.exists());
}

#[test]
fn revertible_import_preserves_preexisting_artifacts_and_standard_imports() {
    let source_dir = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let source = source_dir.path().join("shared.wav");
    write_test_wave(&source, 48_000, &[0.1, 0.2, -0.3, -0.4]);
    let importer = MediaImportService::new(project_dir.path(), 48_000);

    let standard = importer
        .import_wav(&source, MediaId::from_uuid(Uuid::new_v4()))
        .unwrap();
    let original = standard.original_path().to_path_buf();
    let proxy = standard.proxy_path().to_path_buf();
    let original_bytes = std::fs::read(&original).unwrap();
    let proxy_bytes = std::fs::read(&proxy).unwrap();
    drop(standard);
    assert!(
        original.is_file(),
        "ordinary/recording imports remain retained"
    );

    let reverted = importer
        .import_wav_observed_revertible(
            &source,
            MediaId::from_uuid(Uuid::new_v4()),
            float_media::ImportOwnership::CopyOriginal,
            &NeverCancel,
        )
        .unwrap();
    assert_eq!(reverted.provenance(), float_media::ProxyProvenance::Reused);
    drop(reverted);

    assert_eq!(std::fs::read(original).unwrap(), original_bytes);
    assert_eq!(std::fs::read(proxy).unwrap(), proxy_bytes);
}

#[test]
fn concurrent_revertible_imports_keep_shared_files_until_last_lease() {
    let source_dir = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let source = source_dir.path().join("concurrent.wav");
    write_test_wave(&source, 48_000, &[0.11, 0.22, 0.33, 0.44]);
    let importer = MediaImportService::new(project_dir.path(), 48_000);

    let failed = importer
        .import_wav_observed_revertible(
            &source,
            MediaId::from_uuid(Uuid::new_v4()),
            float_media::ImportOwnership::CopyOriginal,
            &NeverCancel,
        )
        .unwrap();
    let original = failed.original_path().to_path_buf();
    let proxy = failed.proxy_path().to_path_buf();
    let succeeded = importer
        .import_wav_observed_revertible(
            &source,
            MediaId::from_uuid(Uuid::new_v4()),
            float_media::ImportOwnership::CopyOriginal,
            &NeverCancel,
        )
        .unwrap();
    succeeded.retain_artifacts();
    drop(failed);
    assert!(original.is_file());
    assert!(proxy.is_file());
    drop(succeeded);
    assert!(original.is_file());
    assert!(proxy.is_file());

    let all_failed_source = source_dir.path().join("both-fail.wav");
    write_test_wave(&all_failed_source, 48_000, &[0.55, 0.66, 0.77, 0.88]);
    let first = importer
        .import_wav_observed_revertible(
            &all_failed_source,
            MediaId::from_uuid(Uuid::new_v4()),
            float_media::ImportOwnership::CopyOriginal,
            &NeverCancel,
        )
        .unwrap();
    let second = importer
        .import_wav_observed_revertible(
            &all_failed_source,
            MediaId::from_uuid(Uuid::new_v4()),
            float_media::ImportOwnership::CopyOriginal,
            &NeverCancel,
        )
        .unwrap();
    let failed_original = first.original_path().to_path_buf();
    let failed_proxy = first.proxy_path().to_path_buf();
    drop(first);
    assert!(
        failed_original.exists(),
        "the other lease still uses these files"
    );
    drop(second);
    assert!(!failed_original.exists());
    assert!(!failed_proxy.exists());
}

#[test]
fn simultaneous_importers_share_leases_across_service_instances() {
    fn import_pair(
        source: &std::path::Path,
        project_dir: &std::path::Path,
    ) -> [float_media::ImportedMedia; 2] {
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let source = source.to_path_buf();
            let project_dir = project_dir.to_path_buf();
            let barrier = std::sync::Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                MediaImportService::new(project_dir, 48_000)
                    .import_wav_observed_revertible(
                        source,
                        MediaId::from_uuid(Uuid::new_v4()),
                        float_media::ImportOwnership::CopyOriginal,
                        &BarrierAtProxyWrite { barrier },
                    )
                    .unwrap()
            }));
        }
        [
            handles.remove(0).join().unwrap(),
            handles.remove(0).join().unwrap(),
        ]
    }

    let source_dir = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let kept_source = source_dir.path().join("simultaneous-kept.wav");
    write_test_wave(&kept_source, 48_000, &[0.14, 0.25, -0.36, -0.47]);
    let [first, second] = import_pair(&kept_source, project_dir.path());
    let original = first.original_path().to_path_buf();
    let proxy = first.proxy_path().to_path_buf();
    assert_eq!(second.original_path(), original);
    assert_eq!(second.proxy_path(), proxy);
    first.retain_artifacts();
    drop(first);
    drop(second);
    assert!(original.is_file());
    assert!(proxy.is_file());

    let removed_source = source_dir.path().join("simultaneous-removed.wav");
    write_test_wave(&removed_source, 48_000, &[0.51, 0.62, -0.73, -0.84]);
    let [first, second] = import_pair(&removed_source, project_dir.path());
    let original = first.original_path().to_path_buf();
    let proxy = first.proxy_path().to_path_buf();
    drop(first);
    assert!(
        original.is_file(),
        "second concurrent attempt still leases it"
    );
    drop(second);
    assert!(!original.exists());
    assert!(!proxy.exists());
}

#[test]
fn simultaneous_importers_restore_or_retain_shared_invalid_proxy_safely() {
    fn import_pair(
        source: &std::path::Path,
        project_dir: &std::path::Path,
    ) -> [float_media::ImportedMedia; 2] {
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let mut handles = (0..2)
            .map(|_| {
                let source = source.to_path_buf();
                let project_dir = project_dir.to_path_buf();
                let barrier = std::sync::Arc::clone(&barrier);
                std::thread::spawn(move || {
                    MediaImportService::new(project_dir, 48_000)
                        .import_wav_observed_revertible(
                            source,
                            MediaId::from_uuid(Uuid::new_v4()),
                            float_media::ImportOwnership::CopyOriginal,
                            &BarrierAtProxyWrite { barrier },
                        )
                        .unwrap()
                })
            })
            .collect::<Vec<_>>();
        [
            handles.remove(0).join().unwrap(),
            handles.remove(0).join().unwrap(),
        ]
    }

    fn source_with_invalid_proxy(
        source_dir: &std::path::Path,
        project_dir: &std::path::Path,
        name: &str,
        samples: &[f32],
    ) -> (std::path::PathBuf, std::path::PathBuf, Vec<u8>) {
        let source = source_dir.join(format!("{name}.wav"));
        write_test_wave(&source, 48_000, samples);
        let hash = blake3::hash(&std::fs::read(&source).unwrap())
            .to_hex()
            .to_string();
        let proxy = project_dir
            .join("media/proxy")
            .join(format!("{hash}-48000.wav"));
        std::fs::create_dir_all(proxy.parent().unwrap()).unwrap();
        let invalid = format!("preexisting invalid proxy for {name}").into_bytes();
        std::fs::write(&proxy, &invalid).unwrap();
        (source, proxy, invalid)
    }

    let source_dir = tempdir().unwrap();
    let project_dir = tempdir().unwrap();

    let (source, proxy, invalid) = source_with_invalid_proxy(
        source_dir.path(),
        project_dir.path(),
        "parallel-kept",
        &[0.17, -0.28, 0.39, -0.40],
    );
    let [first, second] = import_pair(&source, project_dir.path());
    first.retain_artifacts();
    drop(first);
    drop(second);
    assert!(hound::WavReader::open(&proxy).is_ok());
    assert_ne!(std::fs::read(&proxy).unwrap(), invalid);

    let (source, proxy, invalid) = source_with_invalid_proxy(
        source_dir.path(),
        project_dir.path(),
        "parallel-rollback",
        &[0.18, -0.29, 0.40, -0.41],
    );
    let [first, second] = import_pair(&source, project_dir.path());
    let original = first.original_path().to_path_buf();
    drop(first);
    assert!(hound::WavReader::open(&proxy).is_ok());
    assert_ne!(std::fs::read(&proxy).unwrap(), invalid);
    drop(second);
    assert_eq!(std::fs::read(&proxy).unwrap(), invalid);
    assert!(!original.exists());
}

#[test]
fn cancelled_revertible_import_cleans_files_published_before_cancellation() {
    let source_dir = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let source = source_dir.path().join("cancel.wav");
    write_test_wave(&source, 48_000, &[0.12, -0.23, 0.34, -0.45]);

    let result = MediaImportService::new(project_dir.path(), 48_000)
        .import_wav_observed_revertible(
            &source,
            MediaId::from_uuid(Uuid::new_v4()),
            float_media::ImportOwnership::CopyOriginal,
            &CancelAtProxyWrite {
                requested: std::sync::atomic::AtomicBool::new(false),
            },
        );

    assert!(matches!(result, Err(float_media::MediaError::Cancelled)));
    let hash = blake3::hash(&std::fs::read(&source).unwrap())
        .to_hex()
        .to_string();
    assert!(
        !project_dir
            .path()
            .join("media/original")
            .join(format!("{hash}.wav"))
            .exists()
    );
    assert!(
        !project_dir
            .path()
            .join("media/proxy")
            .join(format!("{hash}-48000.wav"))
            .exists()
    );
}

#[test]
fn revertible_import_rebuilds_invalid_proxy_and_restores_it_on_rollback() {
    let source_dir = tempdir().unwrap();
    let project_dir = tempdir().unwrap();
    let source = source_dir.path().join("damaged-cache.wav");
    write_test_wave(&source, 48_000, &[0.13, 0.24, -0.35, -0.46]);
    let hash = blake3::hash(&std::fs::read(&source).unwrap())
        .to_hex()
        .to_string();
    let proxy = project_dir
        .path()
        .join("media/proxy")
        .join(format!("{hash}-48000.wav"));
    std::fs::create_dir_all(proxy.parent().unwrap()).unwrap();
    let preexisting = b"preserve even an invalid content-addressed cache";
    std::fs::write(&proxy, preexisting).unwrap();

    let importer = MediaImportService::new(project_dir.path(), 48_000);
    let imported = importer
        .import_wav_observed_revertible(
            &source,
            MediaId::from_uuid(Uuid::new_v4()),
            float_media::ImportOwnership::CopyOriginal,
            &NeverCancel,
        )
        .unwrap();
    assert_eq!(imported.provenance(), float_media::ProxyProvenance::Created);
    assert!(hound::WavReader::open(&proxy).is_ok());
    let original = imported.original_path().to_path_buf();
    drop(imported);

    assert_eq!(std::fs::read(&proxy).unwrap(), preexisting);
    assert!(!original.exists());

    let committed = importer
        .import_wav_observed_revertible(
            &source,
            MediaId::from_uuid(Uuid::new_v4()),
            float_media::ImportOwnership::CopyOriginal,
            &NeverCancel,
        )
        .unwrap();
    committed.retain_artifacts();
    assert!(hound::WavReader::open(&proxy).is_ok());
    assert_ne!(std::fs::read(&proxy).unwrap(), preexisting);
    drop(committed);
    assert!(proxy.is_file());
}

struct NeverCancel;

impl float_media::ImportObserver for NeverCancel {
    fn is_cancelled(&self) -> bool {
        false
    }
}

struct CancelAtProxyWrite {
    requested: std::sync::atomic::AtomicBool,
}

struct BarrierAtProxyWrite {
    barrier: std::sync::Arc<std::sync::Barrier>,
}

impl float_media::ImportObserver for BarrierAtProxyWrite {
    fn progress(&self, stage: float_media::ImportStage, fraction: f32) {
        if stage == float_media::ImportStage::WriteProxy && fraction == 0.0 {
            self.barrier.wait();
        }
    }
}

impl float_media::ImportObserver for CancelAtProxyWrite {
    fn is_cancelled(&self) -> bool {
        self.requested.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn progress(&self, stage: float_media::ImportStage, fraction: f32) {
        if stage == float_media::ImportStage::WriteProxy && fraction == 0.0 {
            self.requested
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
}
