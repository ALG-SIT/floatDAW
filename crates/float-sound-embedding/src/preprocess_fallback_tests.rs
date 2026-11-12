use super::*;
use std::io::Write;

thread_local! {
    static DECODER_HIGH_WATER: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
    static HIGH_WATER: std::cell::Cell<(usize, usize, usize)> = const { std::cell::Cell::new((0, 0, 0)) };
}
pub(super) fn observe_decoder(encoded_bytes: usize, decoded_capacity_samples: usize) {
    DECODER_HIGH_WATER.with(|value| {
        let old = value.get();
        value.set((
            old.0.max(encoded_bytes),
            old.1.max(decoded_capacity_samples),
        ));
    });
}
pub(super) fn observe_source(length: usize, capacity: usize, packet: usize) {
    HIGH_WATER.with(|value| {
        let old = value.get();
        value.set((old.0.max(length), old.1.max(capacity), old.2.max(packet)));
    });
}

// Stream both files; never retain the fixture's full PCM in the test.
fn fixture(path: &Path, seconds: u32, odd: bool) {
    let rate = 16_000u32;
    let bytes = seconds * rate * 2;
    let mut out = std::io::BufWriter::new(File::create(path).unwrap());
    out.write_all(b"RIFF").unwrap();
    out.write_all(&(36 + bytes + if odd { 12 } else { 0 }).to_le_bytes())
        .unwrap();
    out.write_all(b"WAVEfmt ").unwrap();
    out.write_all(&16u32.to_le_bytes()).unwrap();
    out.write_all(&1u16.to_le_bytes()).unwrap();
    out.write_all(&1u16.to_le_bytes()).unwrap();
    out.write_all(&rate.to_le_bytes()).unwrap();
    out.write_all(&(rate * 2).to_le_bytes()).unwrap();
    out.write_all(&2u16.to_le_bytes()).unwrap();
    out.write_all(&16u16.to_le_bytes()).unwrap();
    if odd {
        out.write_all(b"bext\x03\x00\x00\x00\x01\x02\x03\x00")
            .unwrap();
    }
    out.write_all(b"data").unwrap();
    out.write_all(&bytes.to_le_bytes()).unwrap();
    for i in 0..seconds * rate {
        // Time-varying frequency and amplitude expose wrong/duplicated window positions.
        let sample = (((i as f64 * 0.071 + (i as f64 / 27000.0).sin() * 4.0).sin())
            * (2000 + (i / rate) * 13) as f64) as i16;
        out.write_all(&sample.to_le_bytes()).unwrap();
    }
    out.flush().unwrap();
}

#[test]
fn fallback_source_retention_is_bounded_by_selected_windows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("601.wav");
    fixture(&path, 601, true);
    assert!(matches!(
        prepare_with_hound(&path),
        Err(PreprocessError::Unreadable(_))
    ));
    HIGH_WATER.with(|value| value.set((0, 0, 0)));
    DECODER_HIGH_WATER.with(|value| value.set((0, 0)));
    let result = prepare_with_symphonia(&path).unwrap();
    assert_eq!(result.segments.len(), 4);
    let bound: usize = audio_windows(601 * 16000, 16000, 1)
        .iter()
        .map(|(_, n)| *n as usize)
        .sum();
    let (length, capacity, packet) = HIGH_WATER.with(|value| value.get());
    let decoder = DECODER_HIGH_WATER.with(|value| value.get());
    println!(
        "decoder_encoded_packet_bytes={} decoder_audio_capacity_samples={} app_temporary_copy_capacity=0",
        decoder.0, decoder.1
    );
    println!(
        "source_length={length} source_capacity={capacity} decoded_packet_samples={packet} bound={bound}"
    );
    assert!(
        length <= bound && capacity <= bound,
        "source PCM exceeds selected-window budget: length={length}, capacity={capacity}, bound={bound}"
    );
}

#[test]
fn fallback_matches_hound_at_all_samples_for_short_and_long_files() {
    let dir = tempfile::tempdir().unwrap();
    for seconds in [2, 70, 234] {
        let regular = dir.path().join("regular.wav");
        let odd = dir.path().join("odd.wav");
        fixture(&regular, seconds, false);
        fixture(&odd, seconds, true);
        let expected = prepare_file(&regular).unwrap();
        assert!(matches!(
            prepare_with_hound(&odd),
            Err(PreprocessError::Unreadable(_))
        ));
        let actual = prepare_file(&odd).unwrap();
        assert_eq!(actual, expected, "duration={seconds}");
        assert_eq!(actual, prepare_with_symphonia(&regular).unwrap());
    }
}

// Decoder seam uses borrowed packets and the same DecodeError policy as the real scan.
fn emit(
    visitor: &mut PacketVisitor<'_>,
    samples: &[f32],
    channels: u16,
    rate: u32,
) -> Result<(), PreprocessError> {
    let copy = |range: std::ops::Range<usize>, target: &mut [f32]| {
        let channels = usize::from(channels);
        target.copy_from_slice(&samples[range.start * channels..range.end * channels]);
    };
    visitor(Ok(DecodedPacket {
        channels,
        rate,
        samples: samples.len(),
        copy: &copy,
    }))
}

fn injected(samples: &[f32], channels: u16, rate: u32) -> Result<PreparedAudio, PreprocessError> {
    prepare_fallback_passes(|visitor| {
        for packet in samples.chunks(17003 * usize::from(channels)) {
            emit(visitor, packet, channels, rate)?;
            visitor(Err(symphonia::core::errors::Error::DecodeError(
                "injected undecodable packet",
            )))?;
        }
        Ok(())
    })
}

// Small whole-PCM reference preserves the old successful-packet concatenation semantics.
fn reference(samples: &[f32], channels: u16, rate: u32) -> Result<PreparedAudio, PreprocessError> {
    let channels_usize = usize::from(channels);
    let mut segments = Vec::new();
    for (start, length) in audio_windows((samples.len() / channels_usize) as u64, rate, channels) {
        let window =
            &samples[start as usize * channels_usize..(start + length) as usize * channels_usize];
        if window.iter().any(|sample| !sample.is_finite()) {
            return Err(PreprocessError::NonFinite);
        }
        if !is_silent(window) {
            segments.push(prepare_samples(window, channels, rate)?);
        }
    }
    if segments.is_empty() {
        return Err(PreprocessError::Silent);
    }
    Ok(PreparedAudio { segments })
}

#[test]
fn fallback_packet_boundaries_overlap_and_decode_errors_match_concatenated_pcm() {
    for seconds in [70, 234] {
        let mono: Vec<f32> = (0..seconds * 1000)
            .map(|i| (i as f32 * 0.079).sin() * (0.1 + i as f32 * 1e-7))
            .collect();
        let stereo: Vec<f32> = mono.iter().flat_map(|sample| [*sample, -*sample]).collect();
        for (samples, channels) in [(&mono, 1), (&stereo, 2)] {
            assert_eq!(
                injected(samples, channels, 1000),
                reference(samples, channels, 1000)
            );
        }
    }
}

#[test]
fn fallback_nonfinite_is_checked_only_in_selected_windows() {
    let mut samples = vec![0.2; 234000];
    samples[31000] = f32::NAN; // gap after first window [0,30000)
    assert_eq!(injected(&samples, 1, 1000), reference(&samples, 1, 1000));
    assert!(injected(&samples, 1, 1000).is_ok());
    samples[1000] = f32::NAN;
    assert_eq!(injected(&samples, 1, 1000), Err(PreprocessError::NonFinite));
}

#[test]
fn fallback_silent_windows_are_omitted_and_all_silent_fails() {
    let mut samples = vec![0.0; 70000];
    samples[40000..].fill(0.2);
    let result = injected(&samples, 1, 1000).unwrap();
    assert_eq!(result.segments.len(), 2);
    assert_eq!(Ok(result), reference(&samples, 1, 1000));
    assert_eq!(
        injected(&[0.0; 1000], 1, 1000),
        Err(PreprocessError::Silent)
    );
}

#[test]
fn fallback_rejects_empty_layout_changes_and_different_pass_totals() {
    assert_eq!(
        prepare_fallback_passes(|_| Ok(())),
        Err(PreprocessError::Empty)
    );
    assert_eq!(injected(&[], 1, 1000), Err(PreprocessError::Empty));
    let changed = prepare_fallback_passes(|visitor| {
        emit(visitor, &[0.2; 4], 1, 16000)?;
        emit(visitor, &[0.2; 4], 2, 16000)
    });
    assert!(matches!(changed, Err(PreprocessError::Unsupported(_))));
    for change_layout in [false, true] {
        let mut pass = 0;
        let result = prepare_fallback_passes(|visitor| {
            pass += 1;
            let count = if pass == 2 && !change_layout { 3 } else { 4 };
            emit(
                visitor,
                &vec![0.2; count],
                1,
                if pass == 2 && change_layout {
                    8000
                } else {
                    16000
                },
            )
        });
        assert_eq!(result, Err(inconsistent_decode()));
    }
}

#[test]
fn fallback_rejects_stamp_change_between_passes_even_with_same_pcm() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("changing.wav");
    fixture(&path, 2, true);
    let mut pass = 0;
    let result = prepare_stamped_fallback(&path, |visitor| {
        scan_symphonia(&path, visitor)?;
        pass += 1;
        if pass == 1 {
            // No sleeps/mtime granularity assumption: changing size is sufficient.
            std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap()
                .write_all(&[0])
                .unwrap();
        }
        Ok(())
    });
    assert_eq!(result, Err(inconsistent_decode()));
    assert_eq!(pass, 1);
}

#[test]
fn fallback_errors_keep_original_public_hound_reason() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.wav");
    std::fs::write(&path, b"not a wav").unwrap();
    let expected = prepare_with_hound(&path).unwrap_err();
    assert!(matches!(expected, PreprocessError::Unreadable(_)));
    assert!(matches!(
        prepare_with_symphonia(&path),
        Err(PreprocessError::Unreadable(_))
    ));
    assert_eq!(prepare_file(&path), Err(expected));
    // The internal finite/silent error is deliberately hidden by the public hound mapping.
    let spec = WavSpec {
        channels: 1,
        sample_rate: 16000,
        bits_per_sample: 32,
        sample_format: SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(&path, spec).unwrap();
    writer.write_sample(f32::NAN).unwrap();
    writer.finalize().unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let mut odd = bytes[..12].to_vec();
    odd.extend_from_slice(b"bext\x03\x00\x00\x00\x01\x02\x03\x00");
    odd.extend_from_slice(&bytes[12..]);
    let riff_len = (odd.len() - 8) as u32;
    odd[4..8].copy_from_slice(&riff_len.to_le_bytes());
    std::fs::write(&path, odd).unwrap();
    assert_eq!(
        prepare_with_symphonia(&path),
        Err(PreprocessError::NonFinite)
    );
    assert_eq!(prepare_file(&path), prepare_with_hound(&path));
}

#[test]
fn fallback_preserves_pcm_formats_stereo_and_resampling() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("formats.wav");
    for (bits_per_sample, sample_format) in [
        (8, SampleFormat::Int),
        (16, SampleFormat::Int),
        (24, SampleFormat::Int),
        (32, SampleFormat::Float),
    ] {
        for rate in [16000, 44100] {
            let spec = WavSpec {
                channels: 2,
                sample_rate: rate,
                bits_per_sample,
                sample_format,
            };
            let mut writer = hound::WavWriter::create(&path, spec).unwrap();
            for i in 0..rate / 10 {
                let sample = (i as f32 * 0.071).sin() * 0.3;
                for value in [sample, -sample] {
                    if sample_format == SampleFormat::Float {
                        writer.write_sample(value).unwrap();
                    } else {
                        writer
                            .write_sample((value * (1u32 << (bits_per_sample - 1)) as f32) as i32)
                            .unwrap();
                    }
                }
            }
            writer.finalize().unwrap();
            assert_eq!(
                prepare_with_symphonia(&path),
                prepare_with_hound(&path),
                "bits={bits_per_sample}, rate={rate}"
            );
        }
    }
}
