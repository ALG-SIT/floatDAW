//! Regression coverage for deterministic recording inputs.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use float_engine::{
    AudioErrorKind, AudioInputStream, InjectedMidiEvent, InjectedMidiInput, InputStreamRequest,
    MidiRecordingWriter, open_file_input,
};
use tempfile::tempdir;

fn request(sample_rate: u32, block_size: u32) -> InputStreamRequest {
    InputStreamRequest {
        device_id: None,
        sample_rate,
        channels: 1,
        block_size,
    }
}

fn write_wav(path: &std::path::Path, sample_rate: u32, samples: &[f32]) {
    let mut writer = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    for sample in samples {
        writer.write_sample(*sample).unwrap();
    }
    writer.finalize().unwrap();
}

#[test]
fn file_input_rejects_sample_rate_mismatch() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("input.wav");
    write_wav(&path, 100, &[0.25]);
    let error = match open_file_input(&path, request(200, 2), Box::new(|_| {})) {
        Ok(_) => panic!("sample rate mismatch unexpectedly opened"),
        Err(error) => error,
    };
    assert_eq!(error.kind, AudioErrorKind::UnsupportedConfiguration);
}

#[test]
fn file_input_delivers_samples_then_silence() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("input.wav");
    write_wav(&path, 100, &[0.25, -0.5, 0.75, -1.0]);
    let received = Arc::new((Mutex::new(Vec::new()), Condvar::new()));
    let observed = Arc::clone(&received);
    let stream = open_file_input(
        &path,
        request(100, 2),
        Box::new(move |samples| {
            let (received, ready) = &*observed;
            received.lock().unwrap().extend_from_slice(samples);
            ready.notify_one();
        }),
    )
    .unwrap();
    stream.start().unwrap();
    // Wait for all four mono samples plus a silence block, not a scheduling delay.
    let (received, ready) = &*received;
    let (samples, _) = ready
        .wait_timeout_while(
            received.lock().unwrap(),
            Duration::from_secs(2),
            |samples| samples.len() < 6,
        )
        .unwrap();
    let received_samples = samples.len();
    drop(samples);
    stream.stop().unwrap();
    assert!(
        received_samples >= 6,
        "file input timed out waiting for four PCM samples and a silence block: received {received_samples} samples"
    );
    let received = received.lock().unwrap();
    assert_eq!(&received[..4], &[0.25, -0.5, 0.75, -1.0]);
    assert!(received[4..].iter().all(|sample| *sample == 0.0));
}

#[test]
fn injected_midi_converts_ms_and_prefers_explicit_samples() {
    let (sink, _writer) = MidiRecordingWriter::create(8).unwrap();
    let monitor = sink.monitor();
    let input = InjectedMidiInput::new(sink, 48_000);
    input
        .inject(&[InjectedMidiEvent::note_on(0, 60, 100, 12.5)])
        .unwrap();
    assert_eq!(monitor.latest_sample(), 600);
    input
        .inject(&[InjectedMidiEvent {
            at_ms: Some(1.0),
            sample_offset: Some(1234),
            status: 0x80,
            data1: 60,
            data2: 0,
        }])
        .unwrap();
    assert_eq!(monitor.latest_sample(), 1234);
}
