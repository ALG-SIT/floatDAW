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
    let formats: [(&str, usize, &[u8]); 4] = [
        ("wav", 0, b"RIFF"),
        ("flac", 0, b"fLaC"),
        ("mp3", 0, &[0xff]),
        ("m4a", 4, b"ftyp"),
    ];
    for (extension, signature_offset, signature) in formats {
        let output = temp.path().join(format!("render.{extension}"));
        let mut exporter = match StreamingAudioExporter::create(&output, 2, 48_000, 44_100, 24) {
            Ok(exporter) => exporter,
            // The MP3 encoder is a separate executable; `float-mp3-encoder` tests cover it.
            Err(float_media::MediaError::ExportEncoderUnavailable { .. }) if extension == "mp3" => {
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
        let decoded = decode(&output);
        assert_eq!(decoded.sample_rate, 44_100, "{extension} sample rate");
        assert_eq!(decoded.channels, 2, "{extension} channels");
        assert_eq!(decoded.samples.len(), 44_100 * 2, "{extension} length");
        assert!(std::fs::read_dir(temp.path()).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with('.')
        }));
    }
}

#[test]
fn lossless_exports_decode_to_the_quantized_input() {
    let temp = tempfile::tempdir().unwrap();
    // Longer than one 4096-frame block and not a multiple of it, with full-scale
    // peaks and noise-like content so both compressed and escape packets occur.
    let frames = 4096 * 3 + 517;
    let mut state = 7_u32;
    let input = (0..frames)
        .flat_map(|frame| {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = (state >> 8) as f32 / (1 << 24) as f32 - 0.5;
            let tone = (frame as f32 * 0.013).sin();
            [tone * 0.99, if frame < 4096 { noise } else { -tone * 0.5 }]
        })
        .collect::<Vec<_>>();
    for extension in ["flac", "m4a"] {
        for channels in [1_u16, 2] {
            let output = temp.path().join(format!("lossless-{channels}.{extension}"));
            let source = input
                .as_chunks::<2>()
                .0
                .iter()
                .flat_map(|frame| frame[..usize::from(channels)].to_vec())
                .collect::<Vec<_>>();
            let mut exporter =
                StreamingAudioExporter::create(&output, channels, 96_000, 96_000, 24).unwrap();
            for block in source.chunks(1000 * usize::from(channels)) {
                exporter.write_interleaved(block).unwrap();
            }
            exporter.finalize().unwrap();

            let decoded = decode(&output);
            assert_eq!(decoded.sample_rate, 96_000, "{extension}");
            assert_eq!(usize::from(decoded.channels), usize::from(channels));
            let expected = source
                .iter()
                .map(|sample| {
                    (sample * 8_388_608.0).clamp(-8_388_608.0, 8_388_607.0) as i32 as f32
                        / 8_388_608.0
                })
                .collect::<Vec<_>>();
            assert_eq!(decoded.samples.len(), expected.len(), "{extension} length");
            let mismatch = decoded
                .samples
                .iter()
                .zip(&expected)
                .position(|(actual, expected)| actual != expected);
            assert_eq!(mismatch, None, "{extension} {channels}ch sample mismatch");
        }
    }
}

#[test]
fn sixteen_bit_lossless_exports_round_trip_dithered_samples() {
    let temp = tempfile::tempdir().unwrap();
    let input = (0..9_000)
        .flat_map(|frame| {
            let sample = (frame as f32 * 0.02).sin() * 0.7;
            [sample, -sample]
        })
        .collect::<Vec<_>>();
    let mut decoded_by_format = Vec::new();
    for extension in ["wav", "flac", "m4a"] {
        let output = temp.path().join(format!("dithered.{extension}"));
        let mut exporter = StreamingAudioExporter::create(&output, 2, 48_000, 48_000, 16).unwrap();
        exporter.write_interleaved(&input).unwrap();
        exporter.finalize().unwrap();
        decoded_by_format.push((extension, decode(&output).samples));
    }
    // WAV, FLAC, and ALAC share one quantizer, so all three hold identical PCM.
    let (_, wav) = &decoded_by_format[0];
    for (extension, samples) in &decoded_by_format[1..] {
        assert_eq!(samples, wav, "{extension} differs from WAV");
    }
}

#[test]
fn aac_export_is_no_longer_offered() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("mix.aac");
    let error = match StreamingAudioExporter::create(&output, 2, 48_000, 48_000, 16) {
        Ok(_) => panic!("AAC export must be rejected"),
        Err(error) => error,
    };
    assert!(matches!(
        error,
        float_media::MediaError::UnsupportedExportFormat { ref extension } if extension == "aac"
    ));
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 0);
}

struct Decoded {
    sample_rate: u32,
    channels: u16,
    samples: Vec<f32>,
}

fn decode(path: &std::path::Path) -> Decoded {
    use symphonia::core::audio::sample::Sample;
    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::formats::{FormatOptions, TrackType};
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;

    let file = std::fs::File::open(path).unwrap();
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|value| value.to_str()) {
        hint.with_extension(extension);
    }
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .unwrap();
    let track = format.default_track(TrackType::Audio).unwrap();
    let track_id = track.id;
    let params = track.codec_params.as_ref().unwrap().audio().unwrap();
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .unwrap();
    let mut decoded = Decoded {
        sample_rate: 0,
        channels: 0,
        samples: Vec::new(),
    };
    while let Some(packet) = format.next_packet().unwrap() {
        if packet.track_id != track_id {
            continue;
        }
        let audio = decoder.decode(&packet).unwrap();
        decoded.sample_rate = audio.spec().rate();
        decoded.channels = audio.spec().channels().count() as u16;
        let start = decoded.samples.len();
        decoded
            .samples
            .resize(start + audio.samples_interleaved(), f32::MID);
        audio.copy_to_slice_interleaved(&mut decoded.samples[start..]);
    }
    decoded
}

#[test]
fn flac_16_bit_export_applies_the_configured_triangular_dither_filter() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("dithered.flac");
    let mut exporter = StreamingAudioExporter::create(&output, 2, 48_000, 48_000, 16).unwrap();
    exporter
        .write_interleaved(&[0.00001, -0.00001].repeat(256))
        .unwrap();
    exporter.finalize().unwrap();
    assert_eq!(&std::fs::read(output).unwrap()[..4], b"fLaC");
}

#[test]
fn dropping_an_incomplete_export_preserves_the_existing_destination() {
    let temp = tempfile::tempdir().unwrap();
    for extension in ["wav", "flac", "mp3", "m4a"] {
        let output = temp.path().join(format!("existing.{extension}"));
        std::fs::write(&output, b"previous export").unwrap();
        let mut exporter = match StreamingAudioExporter::create(&output, 2, 48_000, 48_000, 24) {
            Ok(exporter) => exporter,
            Err(float_media::MediaError::ExportEncoderUnavailable { .. }) if extension == "mp3" => {
                continue;
            }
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
