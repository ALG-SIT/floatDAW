//! MP3 export through `float_media::StreamingAudioExporter` and this crate's executable.
//!
//! Cargo builds the `float-mp3-encoder` binary for these tests and places it next to
//! the test executable's directory, where the exporter looks for it.

use std::path::Path;

use float_media::StreamingAudioExporter;

fn tone(frames: usize, channels: usize) -> Vec<f32> {
    (0..frames)
        .flat_map(|frame| {
            let sample = (frame as f32 * 2.0 * std::f32::consts::PI * 440.0 / 48_000.0).sin() * 0.5;
            std::iter::repeat_n(sample, channels)
        })
        .collect()
}

#[test]
fn exported_mp3_is_gapless_and_close_to_the_input() {
    assert!(Path::new(env!("CARGO_BIN_EXE_float-mp3-encoder")).is_file());
    for channels in [1_u16, 2] {
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("tone.mp3");
        let input = tone(48_000, usize::from(channels));
        let mut exporter =
            StreamingAudioExporter::create(&output, channels, 48_000, 48_000, 16).unwrap();
        for block in input.chunks(777 * usize::from(channels)) {
            exporter.write_interleaved(block).unwrap();
        }
        exporter.finalize().unwrap();

        let decoded = decode(&output);
        assert_eq!(decoded.sample_rate, 48_000);
        assert_eq!(decoded.channels, channels);
        assert_eq!(
            decoded.samples.len(),
            input.len(),
            "{channels}ch: encoder delay and padding are trimmed"
        );
        let peak = decoded
            .samples
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        assert!((peak - 0.5).abs() < 0.05, "{channels}ch peak {peak}");
        let middle = 20_000 * usize::from(channels)..28_000 * usize::from(channels);
        let error = decoded.samples[middle.clone()]
            .iter()
            .zip(&input[middle.clone()])
            .map(|(actual, expected)| (actual - expected).powi(2))
            .sum::<f32>()
            / middle.len() as f32;
        assert!(
            error.sqrt() < 0.01,
            "{channels}ch rms error {}",
            error.sqrt()
        );
    }
}

#[test]
fn exported_mp3_is_constant_320_kbps() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("tone.mp3");
    let mut exporter = StreamingAudioExporter::create(&output, 2, 44_100, 44_100, 24).unwrap();
    exporter.write_interleaved(&tone(44_100 * 2, 2)).unwrap();
    exporter.finalize().unwrap();
    let bytes = std::fs::read(&output).unwrap();
    // Two seconds at 320 kbit/s is 80 kB; allow for the LAME tag and frame rounding.
    assert!(
        (78_000..84_000).contains(&bytes.len()),
        "{} bytes",
        bytes.len()
    );
    // MPEG-1 Layer III header with bitrate index 14 (320 kbit/s).
    assert_eq!(bytes[0], 0xff);
    assert_eq!(bytes[1] & 0xfe, 0xfa);
    assert_eq!(bytes[2] >> 4, 14);
}

#[test]
fn encoder_rejects_invalid_input_without_publishing_output() {
    let temp = tempfile::tempdir().unwrap();
    let output = temp.path().join("bad.mp3");
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_float-mp3-encoder"))
        .args(["--sample-rate", "96000", "--channels", "2", "--output"])
        .arg(&output)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(!status.success());
    assert!(!output.exists());
}

struct Decoded {
    sample_rate: u32,
    channels: u16,
    samples: Vec<f32>,
}

fn decode(path: &Path) -> Decoded {
    use symphonia::core::audio::sample::Sample;
    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::formats::{FormatOptions, TrackType};
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;

    let file = std::fs::File::open(path).unwrap();
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("mp3");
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
