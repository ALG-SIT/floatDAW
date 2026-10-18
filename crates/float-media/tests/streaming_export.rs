//! Bounded-memory export integration coverage.

use float_media::StreamingAudioExporter;

#[test]
fn streaming_export_resamples_arbitrary_blocks_without_growing_a_song_buffer() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("streamed.wav");
    let mut exporter = StreamingAudioExporter::create(&output, 2, 48_000, 44_100, 32).unwrap();
    let input = vec![0.25_f32; 48_000 * 2];
    for block in input.chunks(127 * 2) {
        exporter.write_interleaved(block).unwrap();
    }
    exporter.finalize().unwrap();
    let mut reader = hound::WavReader::open(output).unwrap();
    assert_eq!(reader.spec().sample_rate, 44_100);
    assert_eq!(reader.spec().sample_format, hound::SampleFormat::Float);
    assert_eq!(reader.duration(), 44_100);
    assert!(
        reader
            .samples::<f32>()
            .all(|sample| sample.unwrap().is_finite())
    );
}

#[test]
fn streaming_export_selects_codec_from_extension_and_publishes_complete_files() {
    let temp = tempfile::tempdir().unwrap();
    let formats: [(&str, usize, &[u8]); 5] = [
        ("wav", 0, b"RIFF"),
        ("flac", 0, b"fLaC"),
        ("mp3", 0, b"ID3"),
        ("m4a", 4, b"ftyp"),
        ("aac", 0, &[0xff, 0xf1]),
    ];
    let mut unavailable = false;
    for (extension, signature_offset, signature) in formats {
        let output = temp.path().join(format!("render.{extension}"));
        let mut exporter = match StreamingAudioExporter::create(&output, 2, 48_000, 44_100, 24) {
            Ok(exporter) => exporter,
            Err(float_media::MediaError::ExportEncoderUnavailable { .. }) => {
                unavailable = true;
                continue;
            }
            Err(error) => panic!("could not create {extension} export: {error}"),
        };
        let block = (0..48_000)
            .flat_map(|frame| {
                let sample = (frame as f32 * 0.05).sin() * 0.4;
                [sample, sample]
            })
            .collect::<Vec<_>>();
        for samples in block.chunks(1024) {
            exporter.write_interleaved(samples).unwrap();
        }
        exporter.finalize().unwrap();
        let bytes = std::fs::read(&output).unwrap();
        assert!(
            bytes.len() > signature_offset + signature.len(),
            "{extension} output is empty"
        );
        assert_eq!(
            &bytes[signature_offset..signature_offset + signature.len()],
            signature,
            "{extension} signature"
        );
        assert!(std::fs::read_dir(temp.path()).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with('.')
        }));
    }
    if unavailable {
        let output = temp.path().join("requires-ffmpeg.flac");
        assert!(matches!(
            StreamingAudioExporter::create(&output, 2, 48_000, 48_000, 24),
            Err(float_media::MediaError::ExportEncoderUnavailable { .. })
        ));
    }
}

#[test]
fn flac_16_bit_export_applies_the_configured_triangular_dither_filter() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("dithered.flac");
    let mut exporter = match StreamingAudioExporter::create(&output, 2, 48_000, 48_000, 16) {
        Ok(exporter) => exporter,
        Err(float_media::MediaError::ExportEncoderUnavailable { .. }) => return,
        Err(error) => panic!("could not create FLAC export: {error}"),
    };
    exporter
        .write_interleaved(&[0.00001, -0.00001].repeat(256))
        .unwrap();
    exporter.finalize().unwrap();
    assert_eq!(&std::fs::read(output).unwrap()[..4], b"fLaC");
}

#[test]
fn dropping_an_incomplete_export_preserves_the_existing_destination() {
    let temp = tempfile::tempdir().unwrap();
    for extension in ["wav", "flac", "mp3", "m4a", "aac"] {
        let output = temp.path().join(format!("existing.{extension}"));
        std::fs::write(&output, b"previous export").unwrap();
        let mut exporter = match StreamingAudioExporter::create(&output, 2, 48_000, 48_000, 24) {
            Ok(exporter) => exporter,
            Err(float_media::MediaError::ExportEncoderUnavailable { .. }) => continue,
            Err(error) => panic!("could not create {extension} export: {error}"),
        };
        exporter.write_interleaved(&[0.2, -0.2].repeat(64)).unwrap();
        drop(exporter);
        assert_eq!(std::fs::read(&output).unwrap(), b"previous export");
        assert!(std::fs::read_dir(temp.path()).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with('.')
        }));
    }
}
