//! Master output tap: copies the exact RT output stream into a lock-free ring so a
//! non-RT thread can persist and measure what the audio backend actually received.
//!
//! The tap exists for autonomous verification (coding agents, CI) of the real-time path:
//! offline rendering proves the graph, but only the tap proves what left the callback,
//! including transport ramps, parameter transitions, metronome clicks, and xrun gaps.
//!
//! RT contract: [`OutputTapSink::push`] performs one relaxed atomic load when disabled and
//! otherwise a bounded copy into a preallocated `rtrb` ring. It never allocates, locks,
//! blocks, or performs I/O. Samples that do not fit are counted as dropped, never waited for.

use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer, chunks::ChunkError};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Interleaved channel count of the tapped stream (the RT processor is stereo).
pub const OUTPUT_TAP_CHANNELS: u16 = 2;

/// Default ring capacity in frames (about ten seconds at 48 kHz). The writer thread
/// drains every few milliseconds, so this only needs to absorb scheduling hiccups.
pub const DEFAULT_OUTPUT_TAP_CAPACITY_FRAMES: usize = 1 << 19;

/// Errors raised by the non-RT side of the output tap.
#[derive(Debug, Error)]
pub enum OutputCaptureError {
    /// A capture session is already draining the ring.
    #[error("an output capture session is already active")]
    AlreadyActive,
    /// The tap consumer was never created or has been lost.
    #[error("the output tap consumer is unavailable")]
    ConsumerUnavailable,
    /// The capture thread could not be spawned or joined.
    #[error("output capture thread failed: {0}")]
    Thread(String),
    /// WAV creation or writing failed.
    #[error("output capture WAV failed: {0}")]
    Wav(#[from] hound::Error),
    /// Invalid capture configuration.
    #[error("invalid output capture configuration: {0}")]
    InvalidConfiguration(&'static str),
}

/// Statistics describing one finished capture.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OutputCaptureReport {
    /// Written WAV path.
    pub path: PathBuf,
    /// Sample rate declared in the WAV header.
    pub sample_rate: u32,
    /// Channel count of the WAV.
    pub channels: u16,
    /// Frames written to the WAV.
    pub frames: u64,
    /// Interleaved samples the RT side could not enqueue because the ring was full.
    pub dropped_samples: u64,
    /// Highest absolute sample value.
    pub peak: f32,
    /// Root-mean-square over all written samples.
    pub rms: f32,
    /// Samples that were NaN or infinite (written as zero).
    pub non_finite: u64,
    /// Largest absolute difference between adjacent samples on the same channel.
    pub max_adjacent_step: f32,
    /// Frames whose both channels were exactly zero.
    pub silent_frames: u64,
}

/// RT-owned producer half of the tap. Held exclusively by the RT processor.
pub struct OutputTapSink {
    producer: Producer<f32>,
    shared: Arc<TapShared>,
}

struct TapShared {
    enabled: AtomicBool,
    dropped: AtomicU64,
    captured: AtomicU64,
}

impl OutputTapSink {
    /// Copies one interleaved callback block into the ring when capture is enabled.
    ///
    /// RT-safe: no allocation, locking, blocking, or I/O. Overflow is counted, not awaited.
    #[inline]
    pub fn push(&mut self, output: &[f32]) {
        if !self.shared.enabled.load(Ordering::Relaxed) {
            return;
        }
        let available = self.producer.slots();
        let take = output.len().min(available);
        if take > 0 {
            match self.producer.write_chunk_uninit(take) {
                Ok(chunk) => {
                    let written = chunk.fill_from_iter(output[..take].iter().copied());
                    self.shared
                        .captured
                        .fetch_add(written as u64, Ordering::Relaxed);
                    let short = take - written;
                    if short > 0 {
                        self.shared
                            .dropped
                            .fetch_add(short as u64, Ordering::Relaxed);
                    }
                }
                Err(ChunkError::TooFewSlots(_)) => {
                    self.shared
                        .dropped
                        .fetch_add(take as u64, Ordering::Relaxed);
                }
            }
        }
        let dropped = output.len() - take;
        if dropped > 0 {
            self.shared
                .dropped
                .fetch_add(dropped as u64, Ordering::Relaxed);
        }
    }
}

/// Non-RT handle: enables the tap and owns the consumer that capture sessions drain.
#[derive(Clone)]
pub struct OutputTap {
    shared: Arc<TapShared>,
    consumer: Arc<Mutex<Option<Consumer<f32>>>>,
}

/// Creates a connected tap pair with `capacity_frames` stereo frames of ring storage.
pub fn output_tap_pair(capacity_frames: usize) -> (OutputTapSink, OutputTap) {
    let capacity = capacity_frames.max(1) * usize::from(OUTPUT_TAP_CHANNELS);
    let (producer, consumer) = RingBuffer::new(capacity);
    let shared = Arc::new(TapShared {
        enabled: AtomicBool::new(false),
        dropped: AtomicU64::new(0),
        captured: AtomicU64::new(0),
    });
    (
        OutputTapSink {
            producer,
            shared: Arc::clone(&shared),
        },
        OutputTap {
            shared,
            consumer: Arc::new(Mutex::new(Some(consumer))),
        },
    )
}

impl OutputTap {
    /// Whether the RT side is currently copying output into the ring.
    pub fn is_enabled(&self) -> bool {
        self.shared.enabled.load(Ordering::Relaxed)
    }

    /// Total interleaved samples dropped because the ring was full.
    pub fn dropped_samples(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }

    /// Total interleaved samples the RT side enqueued since creation.
    pub fn captured_samples(&self) -> u64 {
        self.shared.captured.load(Ordering::Relaxed)
    }

    /// Whether a capture session currently owns the consumer.
    pub fn is_capturing(&self) -> bool {
        self.consumer
            .lock()
            .map(|slot| slot.is_none())
            .unwrap_or(true)
    }

    /// Starts writing the tapped stream to `path` as 32-bit float WAV.
    ///
    /// The ring is discarded first so the file starts at the moment of the call rather than
    /// with stale samples. `sample_rate` is only recorded in the header; the tap copies
    /// whatever the backend callback produced.
    pub fn start_capture(
        &self,
        path: impl AsRef<Path>,
        sample_rate: u32,
    ) -> Result<OutputCaptureSession, OutputCaptureError> {
        self.start_capture_inner(
            path.as_ref(),
            sample_rate,
            #[cfg(test)]
            None,
        )
    }

    fn start_capture_inner(
        &self,
        path: &Path,
        sample_rate: u32,
        #[cfg(test)] first_drain: Option<std::sync::mpsc::SyncSender<()>>,
    ) -> Result<OutputCaptureSession, OutputCaptureError> {
        if sample_rate == 0 {
            return Err(OutputCaptureError::InvalidConfiguration(
                "sample rate must be non-zero",
            ));
        }
        let mut slot = self
            .consumer
            .lock()
            .map_err(|_| OutputCaptureError::ConsumerUnavailable)?;
        let mut consumer = slot.take().ok_or(OutputCaptureError::AlreadyActive)?;
        // Discard whatever accumulated while disabled (should be nothing) or from a previous
        // session that stopped between drain and disable.
        drain_discard(&mut consumer);
        let path = path.to_path_buf();
        let spec = hound::WavSpec {
            channels: OUTPUT_TAP_CHANNELS,
            sample_rate,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let writer = match hound::WavWriter::create(&path, spec) {
            Ok(writer) => writer,
            Err(error) => {
                *slot = Some(consumer);
                return Err(error.into());
            }
        };
        let dropped_at_start = self.shared.dropped.load(Ordering::Relaxed);
        let stop = Arc::new(AtomicBool::new(false));
        let worker = CaptureWorker {
            consumer,
            writer,
            stats: CaptureStats::default(),
            stop: Arc::clone(&stop),
            shared: Arc::clone(&self.shared),
            path: path.clone(),
            sample_rate,
            dropped_at_start,
            #[cfg(test)]
            first_drain,
        };
        self.shared.enabled.store(true, Ordering::Relaxed);
        // If spawning fails the consumer is lost with the closure and the tap is unusable;
        // this is treated as fatal for the session rather than silently swallowed.
        let thread = std::thread::Builder::new()
            .name("float-output-capture".to_owned())
            .spawn(move || worker.run())
            .map_err(|error| {
                self.shared.enabled.store(false, Ordering::Relaxed);
                OutputCaptureError::Thread(error.to_string())
            })?;
        drop(slot);
        Ok(OutputCaptureSession {
            tap: self.clone(),
            stop,
            thread: Some(thread),
        })
    }
}

fn drain_discard(consumer: &mut Consumer<f32>) {
    let slots = consumer.slots();
    if slots > 0
        && let Ok(chunk) = consumer.read_chunk(slots)
    {
        chunk.commit_all();
    }
}

#[derive(Default)]
struct CaptureStats {
    frames: u64,
    peak: f32,
    sum_squares: f64,
    non_finite: u64,
    max_step: f32,
    last: [f32; 2],
    has_last: bool,
    silent_frames: u64,
    pending: Vec<f32>,
}

struct CaptureWorker {
    consumer: Consumer<f32>,
    writer: hound::WavWriter<BufWriter<File>>,
    stats: CaptureStats,
    stop: Arc<AtomicBool>,
    shared: Arc<TapShared>,
    path: PathBuf,
    sample_rate: u32,
    dropped_at_start: u64,
    #[cfg(test)]
    first_drain: Option<std::sync::mpsc::SyncSender<()>>,
}

impl CaptureWorker {
    fn run(mut self) -> CaptureOutcome {
        let mut result = Ok(());
        while !self.stop.load(Ordering::Relaxed) {
            if let Err(error) = self.drain() {
                result = Err(error);
                break;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        // Disable first, then give an in-flight callback time to finish its (bounded) push
        // before the final drain. There is no RT-side handshake by design (the RT thread must
        // never wait on us); 50 ms covers any realistic callback period, and anything that
        // still arrives later is discarded by the next `start_capture`.
        self.shared.enabled.store(false, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(50));
        if result.is_ok()
            && let Err(error) = self.drain()
        {
            result = Err(error);
        }
        let report = self.report();
        let finalize = self.writer.finalize().map_err(OutputCaptureError::from);
        let report = match (result, finalize) {
            (Ok(()), Ok(())) => Ok(report),
            (Err(error), _) | (Ok(()), Err(error)) => Err(error),
        };
        (self.consumer, report)
    }

    fn drain(&mut self) -> Result<(), OutputCaptureError> {
        let slots = self.consumer.slots();
        if slots == 0 {
            return Ok(());
        }
        let Ok(chunk) = self.consumer.read_chunk(slots) else {
            return Ok(());
        };
        self.stats.pending.clear();
        self.stats.pending.extend(chunk);
        // The chunk iterator has released the ring slots by this point.
        #[cfg(test)]
        if let Some(first_drain) = self.first_drain.take() {
            let _ = first_drain.try_send(());
        }
        let pending = std::mem::take(&mut self.stats.pending);
        for frame in pending.chunks_exact(usize::from(OUTPUT_TAP_CHANNELS)) {
            let mut silent = true;
            for (channel, sample) in frame.iter().enumerate() {
                let value = if sample.is_finite() {
                    *sample
                } else {
                    self.stats.non_finite += 1;
                    0.0
                };
                if value != 0.0 {
                    silent = false;
                }
                let magnitude = value.abs();
                if magnitude > self.stats.peak {
                    self.stats.peak = magnitude;
                }
                self.stats.sum_squares += f64::from(value) * f64::from(value);
                if self.stats.has_last {
                    let step = (value - self.stats.last[channel]).abs();
                    if step > self.stats.max_step {
                        self.stats.max_step = step;
                    }
                }
                self.stats.last[channel] = value;
                self.writer.write_sample(value)?;
            }
            self.stats.has_last = true;
            self.stats.frames += 1;
            if silent {
                self.stats.silent_frames += 1;
            }
        }
        self.stats.pending = pending;
        Ok(())
    }

    fn report(&self) -> OutputCaptureReport {
        let samples = self.stats.frames * u64::from(OUTPUT_TAP_CHANNELS);
        let rms = if samples == 0 {
            0.0
        } else {
            (self.stats.sum_squares / samples as f64).sqrt() as f32
        };
        OutputCaptureReport {
            path: self.path.clone(),
            sample_rate: self.sample_rate,
            channels: OUTPUT_TAP_CHANNELS,
            frames: self.stats.frames,
            dropped_samples: self
                .shared
                .dropped
                .load(Ordering::Relaxed)
                .saturating_sub(self.dropped_at_start),
            peak: self.stats.peak,
            rms,
            non_finite: self.stats.non_finite,
            max_adjacent_step: self.stats.max_step,
            silent_frames: self.stats.silent_frames,
        }
    }
}

type CaptureOutcome = (
    Consumer<f32>,
    Result<OutputCaptureReport, OutputCaptureError>,
);

/// One active capture. Dropping without [`stop`](Self::stop) still finalizes the WAV and
/// returns the consumer to the tap, but discards the report.
pub struct OutputCaptureSession {
    tap: OutputTap,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<CaptureOutcome>>,
}

impl OutputCaptureSession {
    /// Stops the tap, finalizes the WAV, and returns the capture statistics.
    pub fn stop(mut self) -> Result<OutputCaptureReport, OutputCaptureError> {
        self.finish()
            .ok_or_else(|| OutputCaptureError::Thread("capture already stopped".to_owned()))?
    }

    fn finish(&mut self) -> Option<Result<OutputCaptureReport, OutputCaptureError>> {
        let thread = self.thread.take()?;
        self.stop.store(true, Ordering::Relaxed);
        let outcome = thread
            .join()
            .map_err(|_| OutputCaptureError::Thread("capture thread panicked".to_owned()));
        Some(match outcome {
            Ok((consumer, report)) => {
                if let Ok(mut slot) = self.tap.consumer.lock() {
                    *slot = Some(consumer);
                }
                report
            }
            Err(error) => Err(error),
        })
    }
}

impl Drop for OutputCaptureSession {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_tap_ignores_output_and_counts_nothing() {
        let (mut sink, tap) = output_tap_pair(16);
        sink.push(&[0.5; 8]);
        assert_eq!(tap.captured_samples(), 0);
        assert_eq!(tap.dropped_samples(), 0);
    }

    #[test]
    fn capture_writes_exact_stream_and_reports_overflow() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("tap.wav");
        let (mut sink, tap) = output_tap_pair(4);
        let (first_drain, drained) = std::sync::mpsc::sync_channel(1);
        let session = tap
            .start_capture_inner(&path, 48_000, Some(first_drain))
            .expect("start");
        assert!(tap.is_enabled());
        assert!(tap.is_capturing());
        sink.push(&[0.25, -0.25, 0.5, -0.5]);
        drained
            .recv_timeout(Duration::from_secs(2))
            .expect("capture worker did not release the first samples");
        // The whole ring is available; one push deterministically drops its excess.
        sink.push(&[1.0; 12]);
        let report = session.stop().expect("report");
        assert!(!tap.is_enabled());
        assert!(!tap.is_capturing());
        assert_eq!(report.channels, 2);
        assert_eq!(report.frames, 2 + 4);
        assert_eq!(report.dropped_samples, 4);
        assert!((report.peak - 1.0).abs() < f32::EPSILON);
        let mut reader = hound::WavReader::open(&path).expect("open");
        let samples: Vec<f32> = reader.samples::<f32>().map(|s| s.unwrap()).collect();
        assert_eq!(samples.len(), 12);
        assert_eq!(&samples[..4], &[0.25, -0.25, 0.5, -0.5]);
        assert_eq!(&samples[4..], &[1.0; 8]);
        // The tap is reusable after a session ends.
        let second = tap
            .start_capture(dir.path().join("b.wav"), 48_000)
            .expect("restart");
        drop(second);
    }

    #[test]
    fn second_session_while_active_is_rejected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (_sink, tap) = output_tap_pair(8);
        let session = tap
            .start_capture(dir.path().join("a.wav"), 44_100)
            .expect("start");
        assert!(matches!(
            tap.start_capture(dir.path().join("b.wav"), 44_100),
            Err(OutputCaptureError::AlreadyActive)
        ));
        drop(session);
    }
}
