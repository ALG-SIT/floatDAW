//! Deterministic non-hardware audio and MIDI recording inputs for automation.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::{
    AudioError, AudioErrorKind, AudioInputStream, BackendEvent, InputStreamRequest, MidiInputEvent,
    MidiInputSink, RecordingError, RtInputCallback, RtInputMetadataCallback,
};

/// Opens a paced WAV input whose callback includes a frame watermark and honest unavailable time.
pub fn open_file_input_with_metadata(
    path: &Path,
    request: InputStreamRequest,
    mut callback: RtInputMetadataCallback,
) -> Result<FileInputStream, AudioError> {
    let channels = u64::from(request.channels.max(1));
    let mut frame = 0_u64;
    open_file_input(
        path,
        request,
        Box::new(move |samples| {
            let start = frame;
            frame = frame.saturating_add(samples.len() as u64 / channels);
            callback(samples, start, None);
        }),
    )
}

/// Opens a WAV file as a paced, callback-driven recording input.
pub fn open_file_input(
    path: &Path,
    request: InputStreamRequest,
    callback: RtInputCallback,
) -> Result<FileInputStream, AudioError> {
    if request.sample_rate == 0 || request.channels == 0 || request.block_size == 0 {
        return Err(AudioError::new(
            AudioErrorKind::UnsupportedConfiguration,
            "file input requires non-zero sample rate, channels, and block size",
        ));
    }
    let mut reader = hound::WavReader::open(path).map_err(|error| {
        AudioError::new(
            AudioErrorKind::DeviceUnavailable,
            format!("cannot open WAV: {error}"),
        )
    })?;
    let spec = reader.spec();
    if spec.sample_rate != request.sample_rate {
        return Err(AudioError::new(
            AudioErrorKind::UnsupportedConfiguration,
            format!(
                "WAV sample rate {} does not match requested {}",
                spec.sample_rate, request.sample_rate
            ),
        ));
    }
    if spec.channels == 0 {
        return Err(AudioError::new(
            AudioErrorKind::UnsupportedConfiguration,
            "WAV has no channels",
        ));
    }

    let source = read_samples(&mut reader, spec)?;
    let frames = source.chunks_exact(usize::from(spec.channels));
    let mut samples = Vec::with_capacity(frames.len() * usize::from(request.channels));
    for frame in frames {
        let mixed = frame.iter().copied().sum::<f32>() / frame.len() as f32;
        samples.extend(std::iter::repeat_n(mixed, usize::from(request.channels)));
    }
    Ok(FileInputStream {
        samples: Arc::new(samples),
        request,
        callback: Mutex::new(Some(callback)),
        stopped: Arc::new(AtomicBool::new(false)),
        started: AtomicBool::new(false),
        worker: Mutex::new(None),
    })
}

fn read_samples(
    reader: &mut hound::WavReader<std::io::BufReader<std::fs::File>>,
    spec: hound::WavSpec,
) -> Result<Vec<f32>, AudioError> {
    let error =
        |error| AudioError::new(AudioErrorKind::Backend, format!("cannot read WAV: {error}"));
    match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .map(|sample| sample.map_err(error))
            .collect(),
        hound::SampleFormat::Int => {
            let scale = (1_u64 << (u32::from(spec.bits_per_sample) - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|sample| sample.map(|sample| sample as f32 / scale).map_err(error))
                .collect()
        }
    }
}

/// Opened file-backed input stream. The worker never calls a callback after `stop` returns.
pub struct FileInputStream {
    samples: Arc<Vec<f32>>,
    request: InputStreamRequest,
    callback: Mutex<Option<RtInputCallback>>,
    stopped: Arc<AtomicBool>,
    started: AtomicBool,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl AudioInputStream for FileInputStream {
    fn start(&self) -> Result<(), AudioError> {
        if self.started.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let mut callback = self
            .callback
            .lock()
            .map_err(|_| {
                AudioError::new(AudioErrorKind::Backend, "file input callback lock failed")
            })?
            .take()
            .ok_or_else(|| {
                AudioError::new(AudioErrorKind::Backend, "file input callback missing")
            })?;
        self.stopped.store(false, Ordering::Release);
        let samples = Arc::clone(&self.samples);
        let stopped = Arc::clone(&self.stopped);
        let block_samples = usize::try_from(self.request.block_size)
            .unwrap_or(usize::MAX)
            .saturating_mul(usize::from(self.request.channels));
        let block_duration = Duration::from_secs_f64(
            f64::from(self.request.block_size) / f64::from(self.request.sample_rate),
        );
        let worker = std::thread::Builder::new()
            .name("float-file-input".to_owned())
            .spawn(move || {
                let mut cursor = 0;
                let silence = vec![0.0_f32; block_samples];
                while !stopped.load(Ordering::Acquire) {
                    let started = Instant::now();
                    if cursor < samples.len() {
                        let end = cursor.saturating_add(block_samples).min(samples.len());
                        callback(&samples[cursor..end]);
                        cursor = end;
                    } else {
                        callback(&silence);
                    }
                    let remaining = block_duration.saturating_sub(started.elapsed());
                    if !remaining.is_zero() {
                        std::thread::sleep(remaining);
                    }
                }
            })
            .map_err(|error| {
                AudioError::new(
                    AudioErrorKind::Backend,
                    format!("cannot start file input: {error}"),
                )
            })?;
        *self.worker.lock().map_err(|_| {
            AudioError::new(AudioErrorKind::Backend, "file input worker lock failed")
        })? = Some(worker);
        Ok(())
    }

    fn stop(&self) -> Result<(), AudioError> {
        self.stopped.store(true, Ordering::Release);
        if let Some(worker) = self
            .worker
            .lock()
            .map_err(|_| AudioError::new(AudioErrorKind::Backend, "file input worker lock failed"))?
            .take()
        {
            worker.join().map_err(|_| {
                AudioError::new(AudioErrorKind::Backend, "file input worker panicked")
            })?;
        }
        Ok(())
    }

    fn poll_events(&mut self) -> Vec<BackendEvent> {
        Vec::new()
    }
}

impl Drop for FileInputStream {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// One MIDI short message scheduled relative to construction of an injected input.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub struct InjectedMidiEvent {
    /// Relative milliseconds from recording start. Ignored when `sample_offset` is set.
    pub at_ms: Option<f64>,
    /// Explicit relative sample offset, taking precedence over `at_ms`.
    pub sample_offset: Option<u64>,
    /// MIDI status byte.
    pub status: u8,
    /// First data byte.
    pub data1: u8,
    /// Second data byte.
    pub data2: u8,
}

impl InjectedMidiEvent {
    /// Builds a channel note-on event at a relative millisecond position.
    pub fn note_on(channel: u8, note: u8, velocity: u8, at_ms: f64) -> Self {
        Self {
            at_ms: Some(at_ms),
            sample_offset: None,
            status: 0x90 | (channel & 0x0f),
            data1: note,
            data2: velocity,
        }
    }

    /// Builds a channel note-off event at a relative millisecond position.
    pub fn note_off(channel: u8, note: u8, at_ms: f64) -> Self {
        Self {
            at_ms: Some(at_ms),
            sample_offset: None,
            status: 0x80 | (channel & 0x0f),
            data1: note,
            data2: 0,
        }
    }
}

/// Automation-only MIDI source that safely serializes RPC injection outside RT callbacks.
pub struct InjectedMidiInput {
    sink: Mutex<MidiInputSink>,
    sample_rate: u32,
    started: Instant,
}

impl InjectedMidiInput {
    /// Creates an injection source whose relative timestamps begin now.
    pub fn new(sink: MidiInputSink, sample_rate: u32) -> Self {
        Self {
            sink: Mutex::new(sink),
            sample_rate,
            started: Instant::now(),
        }
    }

    /// Injects timestamped short messages into the recording ring.
    pub fn inject(&self, events: &[InjectedMidiEvent]) -> Result<usize, RecordingError> {
        if self.sample_rate == 0 {
            return Err(RecordingError::InvalidConfiguration(
                "injected MIDI sample rate must be non-zero",
            ));
        }
        let mut sink = self
            .sink
            .lock()
            .map_err(|_| RecordingError::InvalidConfiguration("injected MIDI input lock failed"))?;
        for event in events {
            let sample_offset = match event.sample_offset {
                Some(offset) => offset,
                None => match event.at_ms {
                    Some(milliseconds) if milliseconds.is_finite() && milliseconds >= 0.0 => {
                        (milliseconds * f64::from(self.sample_rate) / 1_000.0).round() as u64
                    }
                    Some(_) => {
                        return Err(RecordingError::InvalidConfiguration(
                            "injected MIDI time must be finite and non-negative",
                        ));
                    }
                    None => (self.started.elapsed().as_secs_f64() * f64::from(self.sample_rate))
                        .round() as u64,
                },
            };
            sink.push(MidiInputEvent {
                sample_offset,
                status: event.status,
                data1: event.data1,
                data2: event.data2,
            });
        }
        Ok(events.len())
    }
}
