//! Real-time-safe audio and MIDI input capture plus Service-side recording finalization.

#[path = "capture_clock.rs"]
pub mod capture_clock;
#[path = "render_contract.rs"]
pub mod render_contract;
pub use capture_clock::*;
pub use render_contract::*;

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

use float_core::{
    AddClip, AddMediaAsset, ApplyContext, AudioClipContent, Batch, BeatTick, ClipContent,
    ClipExtent, ClipId, ClipPlacement, Command, CommitResult, MediaId, MidiClipContent, MidiEvent,
    MidiEventKind, Note, SampleTime, StretchMode, TempoMap, TrackId,
};
use midir::{Ignore, MidiInput, MidiInputConnection};
use rtrb::{Consumer, Producer, RingBuffer};
use thiserror::Error;

use crate::{BackendEvent, EngineService, EngineServiceError};

/// Backend callback that supplies source frame position and optional monotonic device time.
pub use crate::backend::RtInputMetadataCallback;

/// Errors raised outside the real-time recording callbacks.
#[derive(Debug, Error)]
pub enum RecordingError {
    /// Capture configuration was invalid.
    #[error("invalid recording configuration: {0}")]
    InvalidConfiguration(&'static str),
    /// Audio backend setup or stream control failed.
    #[error(transparent)]
    Audio(#[from] crate::AudioError),
    /// Temporary WAV creation or writing failed.
    #[error("recording WAV failed: {0}")]
    Wav(#[from] hound::Error),
    /// A write or finalize failure left identifiable partial audio at the supplied path.
    #[error("recording failed; partial audio retained at {path}: {reason}")]
    PartialAudio {
        /// Caller-supplied path containing the identifiable partial WAV.
        path: PathBuf,
        /// Underlying write or finalize failure description.
        reason: String,
    },
    /// Captured WAV could not be registered in content-addressed storage.
    #[error(transparent)]
    Media(#[from] float_media::MediaError),
    /// MIDI host setup failed.
    #[error("MIDI input failed: {0}")]
    Midi(String),
    /// Captured media import or Command commit failed.
    #[error(transparent)]
    Service(#[from] EngineServiceError),
    /// Captured MIDI could not be represented in the Core time domain.
    #[error("captured MIDI time is outside the Core domain")]
    MidiTime,
    /// A capture block changed its session or immutable stream configuration.
    #[error("capture session, epoch, or device configuration changed")]
    CaptureEpochChanged,
    /// Owned capture stopped after an invalid or untagged callback.
    #[error("owned capture stopped after a metadata fault; partial WAV at {path}")]
    OwnedCaptureFault {
        /// Caller-supplied path containing the partial recording.
        path: PathBuf,
    },
    /// Owned capture stopped after an audio input stream error.
    #[error(
        "recording stopped due to audio input error ({kind}: {message}); partial WAV at {path}"
    )]
    OwnedCaptureStreamError {
        /// Categorized backend error kind.
        kind: crate::AudioErrorKind,
        /// Backend-provided error detail.
        message: String,
        /// Caller-supplied path containing the partial recording.
        path: PathBuf,
    },
    /// The current clip schema is deliberately single-channel.
    #[error("MIDI recording currently accepts channel 1 only (received channel {0})")]
    UnsupportedMidiChannel(u8),
}

/// Runtime capture status exposed to the UI.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RecordingStatus {
    /// Whether capture is currently running.
    pub recording: bool,
    /// Opaque owner of the current or retryable recording take.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_session_id: Option<String>,
    /// Armed track, if any.
    pub armed_track: Option<TrackId>,
    /// Selected backend input source identifier.
    pub input_source: Option<String>,
    /// Current absolute input peak.
    pub input_level: f32,
    /// Most recently received MIDI key.
    pub received_note: Option<u8>,
    /// Captured timeline frames used by the growing preview.
    pub preview_frames: u64,
    /// Timeline origin of live audio after the count-in, absent for MIDI and stopped takes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_start_sample: Option<u64>,
    /// Frames per absolute peak; only the last bin may be incomplete.
    #[serde(default)]
    pub preview_bin_frames: u64,
    /// Bounded, display-only envelope of frames drained to the audio writer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preview_peaks: Vec<f32>,
    /// Lost audio samples, or MIDI events for a MIDI take (legacy field name).
    pub dropped_samples: u64,
    /// MIDI messages dropped by the independent live monitor, separate from retained take data.
    #[serde(default)]
    pub monitor_dropped_events: u64,
    /// Live-monitor delivery failures after bounded retries.
    #[serde(default)]
    pub monitor_forward_failures: u64,
    /// Count-in length in bars (0, 1, or 2).
    pub count_in_bars: u8,
    /// Requested audio input channels; zero in legacy snapshots means mono.
    #[serde(default)]
    pub capture_channels: u16,
    /// Last recording failure retained for the status surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recording_error: Option<String>,
    /// Recoverable partial recording path, when finalization failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial_file: Option<String>,
    /// Capture gaps from the most recently finalized take.
    #[serde(default)]
    pub capture_gaps: Vec<capture_clock::CaptureGap>,
}

/// Lock-free producer owned exclusively by the audio input callback.
pub struct AudioInputSink {
    producer: Producer<CapturedAudioFrame>,
    channels: usize,
    next_frame: u64,
    dropped: Arc<AtomicU64>,
    peak_bits: Arc<AtomicU32>,
    captured_samples: Arc<AtomicU64>,
    total_frames: Arc<AtomicU64>,
    capture_origin_frame: Arc<AtomicU64>,
    owned_identity: Option<CaptureIdentity>,
    owned_session_id: Option<String>,
    owned_fault: Arc<AtomicBool>,
    // Control/writer threads only; never accessed from RT audio callbacks.
    stream_error: Arc<AtomicU8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CaptureIdentity {
    stream_epoch: u64,
    transport_epoch: u64,
    device_config_revision: u64,
    calibration_revision: u64,
}

#[derive(Clone, Copy)]
struct CapturedAudioFrame {
    index: u64,
    samples: [f32; 2],
    identity: Option<CaptureIdentity>,
    block: Option<CapturedBlockMetadata>,
}

#[derive(Clone, Copy)]
struct CapturedBlockMetadata {
    stream_epoch: u64,
    transport_epoch: u64,
    capture_frame_start: u64,
    retained_offset_frames: u64,
    frames: u32,
    channels: u16,
    adc_monotonic_ns: Option<u64>,
    timestamp_quality: capture_clock::TimestampQuality,
    device_config_revision: u64,
    calibration_revision: u64,
    missing_frames_before: u64,
    overrun_flags: u32,
}

/// Shared lock-free observation handle for live input UI.
#[derive(Clone)]
pub struct AudioCaptureMonitor {
    dropped: Arc<AtomicU64>,
    peak_bits: Arc<AtomicU32>,
    captured_samples: Arc<AtomicU64>,
    owned_fault: Arc<AtomicBool>,
    stream_error: Arc<AtomicU8>,
}

/// Shared gate that starts audio retention at the remaining count-in boundary.
#[derive(Clone)]
pub struct AudioCaptureGate {
    armed: Arc<AtomicBool>,
    samples_to_skip: Arc<AtomicU64>,
}

impl AudioCaptureGate {
    /// Creates a disabled gate; callbacks discard input until it is armed.
    pub fn new() -> Self {
        Self {
            armed: Arc::new(AtomicBool::new(false)),
            samples_to_skip: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Starts capture after this many input frames have passed.
    pub fn arm(&self, samples_to_skip: u64) {
        self.samples_to_skip
            .store(samples_to_skip, Ordering::Relaxed);
        self.armed.store(true, Ordering::Release);
    }
}

impl Default for AudioCaptureGate {
    fn default() -> Self {
        Self::new()
    }
}

const NO_STREAM_ERROR: u8 = 0;
const STREAM_ERROR_KINDS: [crate::AudioErrorKind; 11] = [
    crate::AudioErrorKind::NoInputDevice,
    crate::AudioErrorKind::NoOutputDevice,
    crate::AudioErrorKind::DeviceUnavailable,
    crate::AudioErrorKind::PermissionDenied,
    crate::AudioErrorKind::DeviceBusy,
    crate::AudioErrorKind::UnsupportedConfiguration,
    crate::AudioErrorKind::HostUnavailable,
    crate::AudioErrorKind::RealtimePriorityDenied,
    crate::AudioErrorKind::Xrun,
    crate::AudioErrorKind::StreamInvalidated,
    crate::AudioErrorKind::Backend,
];

fn encode_stream_error(kind: crate::AudioErrorKind) -> u8 {
    STREAM_ERROR_KINDS
        .iter()
        .position(|candidate| *candidate == kind)
        .map_or(11, |index| index as u8 + 1)
}

fn decode_stream_error(code: u8) -> Option<crate::AudioErrorKind> {
    (code != NO_STREAM_ERROR)
        .then(|| STREAM_ERROR_KINDS[usize::from(code - 1).min(STREAM_ERROR_KINDS.len() - 1)])
}

/// User-facing message for a stream error kind (no backend text or paths).
fn stream_error_message(kind: crate::AudioErrorKind) -> &'static str {
    use crate::AudioErrorKind as K;
    match kind {
        K::Xrun => "audio input buffer overrun (xrun)",
        K::Backend => "audio input stream failed (unspecified backend error)",
        K::DeviceUnavailable => "audio input device became unavailable",
        K::PermissionDenied => "audio input permission denied",
        K::DeviceBusy => "audio input device is busy",
        K::UnsupportedConfiguration => "audio input stream configuration is unsupported",
        K::HostUnavailable => "audio host became unavailable",
        K::RealtimePriorityDenied => "realtime priority for audio input was denied",
        K::StreamInvalidated => "audio input stream was invalidated",
        K::NoInputDevice => "no audio input device is available",
        K::NoOutputDevice => "no audio output device is available",
    }
}

impl AudioCaptureMonitor {
    /// Returns current absolute peak.
    pub fn input_level(&self) -> f32 {
        f32::from_bits(self.peak_bits.load(Ordering::Acquire))
    }
    /// Returns total successfully queued samples.
    pub fn captured_samples(&self) -> u64 {
        self.captured_samples.load(Ordering::Acquire)
    }
    /// Returns total dropped samples.
    pub fn dropped_samples(&self) -> u64 {
        self.dropped.load(Ordering::Acquire)
    }
    /// Marks a metadata/session fault as making the owned take uncommittable.
    pub fn mark_fault(&self) {
        self.owned_fault.store(true, Ordering::Release);
    }
    /// Marks a backend input stream error as making the owned take uncommittable.
    ///
    /// Must only be called from non-RT control threads.
    ///
    /// Lock-free: the first kind wins and can never be lost to a poisoned mutex.
    /// The reported message is derived from `kind` (see [`stream_error_message`]).
    pub fn mark_stream_error(&self, kind: crate::AudioErrorKind) {
        let _ = self.stream_error.compare_exchange(
            NO_STREAM_ERROR,
            encode_stream_error(kind),
            Ordering::AcqRel,
            Ordering::Acquire,
        );
    }
}

impl AudioInputSink {
    /// Pushes one callback buffer without allocating or locking.
    pub fn push(&mut self, input: &[f32]) {
        if self.owned_identity.is_some() {
            self.owned_fault.store(true, Ordering::Release);
            return;
        }
        let frames = u32::try_from(input.len() / self.channels).unwrap_or(u32::MAX);
        let block = CapturedBlockMetadata {
            stream_epoch: 0,
            transport_epoch: 0,
            capture_frame_start: self.next_frame,
            retained_offset_frames: 0,
            frames,
            channels: self.channels as u16,
            adc_monotonic_ns: None,
            timestamp_quality: capture_clock::TimestampQuality::Unavailable,
            device_config_revision: 0,
            calibration_revision: 0,
            missing_frames_before: 0,
            overrun_flags: 0,
        };
        self.push_frames(input, None, Some(block));
    }

    /// Pushes a callback buffer with its device clock and owned session metadata.
    pub fn push_with_metadata(
        &mut self,
        input: &[f32],
        metadata: &capture_clock::CaptureBlockMetadata,
    ) -> Result<(), RecordingError> {
        if self.owned_fault.load(Ordering::Acquire) {
            return Err(RecordingError::CaptureEpochChanged);
        }
        metadata.validate().map_err(|_| {
            self.owned_fault.store(true, Ordering::Release);
            RecordingError::InvalidConfiguration("invalid capture block metadata")
        })?;
        let identity = CaptureIdentity {
            stream_epoch: metadata.stream_epoch,
            transport_epoch: metadata.transport_epoch,
            device_config_revision: metadata.device_config_revision,
            calibration_revision: metadata.calibration_revision,
        };
        let frame_gap = metadata.capture_frame_start.checked_sub(self.next_frame);
        let expected_samples = usize::try_from(metadata.frames)
            .ok()
            .and_then(|frames| frames.checked_mul(self.channels));
        if self.owned_identity != Some(identity)
            || self.owned_session_id.as_deref() != Some(metadata.session_id.as_str())
            || usize::from(metadata.channels) != self.channels
            || frame_gap != Some(metadata.missing_frames_before)
            || expected_samples != Some(input.len())
        {
            self.owned_fault.store(true, Ordering::Release);
            return Err(RecordingError::CaptureEpochChanged);
        }
        self.next_frame = metadata.capture_frame_start;
        let block = CapturedBlockMetadata {
            stream_epoch: metadata.stream_epoch,
            transport_epoch: metadata.transport_epoch,
            capture_frame_start: metadata.capture_frame_start,
            retained_offset_frames: 0,
            frames: metadata.frames,
            channels: metadata.channels,
            adc_monotonic_ns: metadata.adc_monotonic_ns,
            timestamp_quality: metadata.timestamp_quality,
            device_config_revision: metadata.device_config_revision,
            calibration_revision: metadata.calibration_revision,
            missing_frames_before: metadata.missing_frames_before,
            overrun_flags: metadata.overrun_flags,
        };
        self.push_frames(input, Some(identity), Some(block));
        Ok(())
    }

    /// Retains a suffix of an original callback while preserving that callback's geometry.
    fn push_retained_with_metadata(
        &mut self,
        input: &[f32],
        metadata: &capture_clock::CaptureBlockMetadata,
        retained_offset_frames: u64,
        capture_origin_frame: u64,
    ) -> Result<(), RecordingError> {
        if self.owned_fault.load(Ordering::Acquire) {
            return Err(RecordingError::CaptureEpochChanged);
        }
        metadata.validate().map_err(|_| {
            self.owned_fault.store(true, Ordering::Release);
            RecordingError::InvalidConfiguration("invalid capture block metadata")
        })?;
        let channels = usize::from(metadata.channels);
        let retained_frames = u64::try_from(input.len() / channels).ok();
        let source_start = metadata
            .capture_frame_start
            .checked_add(retained_offset_frames);
        let file_start = source_start.and_then(|start| start.checked_sub(capture_origin_frame));
        let retained_end = retained_offset_frames.checked_add(retained_frames.unwrap_or(u64::MAX));
        if !input.len().is_multiple_of(channels)
            || retained_end.is_none_or(|end| end > u64::from(metadata.frames))
            || file_start.is_none_or(|start| start < self.next_frame)
        {
            self.owned_fault.store(true, Ordering::Release);
            return Err(RecordingError::CaptureEpochChanged);
        }
        let identity = CaptureIdentity {
            stream_epoch: metadata.stream_epoch,
            transport_epoch: metadata.transport_epoch,
            device_config_revision: metadata.device_config_revision,
            calibration_revision: metadata.calibration_revision,
        };
        if self.owned_identity != Some(identity)
            || self.owned_session_id.as_deref() != Some(metadata.session_id.as_str())
            || channels != self.channels
        {
            self.owned_fault.store(true, Ordering::Release);
            return Err(RecordingError::CaptureEpochChanged);
        }
        let block = CapturedBlockMetadata {
            stream_epoch: metadata.stream_epoch,
            transport_epoch: metadata.transport_epoch,
            capture_frame_start: metadata.capture_frame_start,
            retained_offset_frames,
            frames: metadata.frames,
            channels: metadata.channels,
            adc_monotonic_ns: metadata.adc_monotonic_ns,
            timestamp_quality: metadata.timestamp_quality,
            device_config_revision: metadata.device_config_revision,
            calibration_revision: metadata.calibration_revision,
            missing_frames_before: metadata.missing_frames_before,
            overrun_flags: metadata.overrun_flags,
        };
        self.push_frames_at(input, Some(identity), Some(block), file_start.unwrap());
        Ok(())
    }

    fn push_frames(
        &mut self,
        input: &[f32],
        identity: Option<CaptureIdentity>,
        block: Option<CapturedBlockMetadata>,
    ) {
        self.push_frames_at(input, identity, block, self.next_frame);
    }

    fn push_frames_at(
        &mut self,
        input: &[f32],
        identity: Option<CaptureIdentity>,
        block: Option<CapturedBlockMetadata>,
        first_frame: u64,
    ) {
        self.next_frame = first_frame;
        let mut peak = 0.0_f32;
        let mut dropped = 0_u64;
        for frame in input.chunks_exact(self.channels) {
            let mut samples = [0.0; 2];
            for (channel, &sample) in frame.iter().enumerate() {
                samples[channel] = sample;
                peak = peak.max(sample.abs());
            }
            let captured = CapturedAudioFrame {
                index: self.next_frame,
                samples,
                identity,
                block,
            };
            let Some(next_frame) = self.next_frame.checked_add(1) else {
                self.owned_fault.store(true, Ordering::Release);
                break;
            };
            self.next_frame = next_frame;
            if self.producer.push(captured).is_err() {
                dropped = dropped.saturating_add(self.channels as u64);
            } else {
                self.captured_samples
                    .fetch_add(self.channels as u64, Ordering::Relaxed);
            }
        }
        self.total_frames.store(self.next_frame, Ordering::Release);
        self.peak_bits.store(peak.to_bits(), Ordering::Release);
        if dropped != 0 {
            self.dropped.fetch_add(dropped, Ordering::Relaxed);
        }
    }

    /// Returns a non-owning lock-free UI monitor before moving the sink into a callback.
    pub fn monitor(&self) -> AudioCaptureMonitor {
        AudioCaptureMonitor {
            dropped: Arc::clone(&self.dropped),
            peak_bits: Arc::clone(&self.peak_bits),
            captured_samples: Arc::clone(&self.captured_samples),
            owned_fault: Arc::clone(&self.owned_fault),
            stream_error: Arc::clone(&self.stream_error),
        }
    }

    /// Converts this producer into the backend's RT callback.
    pub fn into_callback(mut self) -> crate::RtInputCallback {
        Box::new(move |input| self.push(input))
    }

    /// Converts this producer into a metadata-aware callback using its preallocated session.
    pub fn into_owned_callback(
        mut self,
        metadata: capture_clock::CaptureBlockMetadata,
    ) -> RtInputMetadataCallback {
        let mut metadata = metadata;
        Box::new(move |input, frame_start, timestamp_ns| {
            if input.is_empty() {
                self.total_frames.fetch_max(frame_start, Ordering::Release);
                return;
            }
            metadata.capture_frame_start = frame_start;
            metadata.frames =
                u32::try_from(input.len() / usize::from(metadata.channels)).unwrap_or(u32::MAX);
            metadata.adc_monotonic_ns = timestamp_ns;
            metadata.timestamp_quality = if timestamp_ns.is_some() {
                capture_clock::TimestampQuality::Adc
            } else {
                capture_clock::TimestampQuality::Unavailable
            };
            metadata.missing_frames_before = frame_start.saturating_sub(self.next_frame);
            let _ = self.push_with_metadata(input, &metadata);
        })
    }

    /// Converts this producer into a metadata callback that honors the shared count-in gate.
    pub fn into_owned_capture_gated_callback(
        self,
        metadata: capture_clock::CaptureBlockMetadata,
        gate: AudioCaptureGate,
    ) -> RtInputMetadataCallback {
        let mut sink = self;
        let mut metadata = metadata;
        let channels = usize::from(metadata.channels);
        let mut remaining = 0_u64;
        let mut observed_armed = false;
        let mut capture_origin_frame = None;
        let mut source_next_frame = None;
        let mut last_source_position = None;
        let mut count_in_watermark = None;
        let owned_fault = Arc::clone(&sink.owned_fault);
        Box::new(move |input, frame_start, timestamp_ns| {
            let callback_frames = match u64::try_from(input.len() / channels) {
                Ok(frames) => frames,
                Err(_) => {
                    owned_fault.store(true, Ordering::Release);
                    return;
                }
            };
            let Some(source_end) = frame_start.checked_add(callback_frames) else {
                owned_fault.store(true, Ordering::Release);
                return;
            };
            if last_source_position.is_some_and(|previous| frame_start < previous) {
                owned_fault.store(true, Ordering::Release);
                return;
            }
            last_source_position = Some(frame_start);
            let missing_frames_before =
                source_next_frame.map_or(0, |previous_end| frame_start - previous_end);
            if input.is_empty() {
                if !observed_armed {
                    if !gate.armed.load(Ordering::Acquire) {
                        return;
                    }
                    remaining = gate.samples_to_skip.load(Ordering::Relaxed);
                    observed_armed = true;
                    count_in_watermark = Some(metadata.capture_frame_start);
                }
                let previous = count_in_watermark.unwrap_or(frame_start);
                let Some(elapsed) = frame_start.checked_sub(previous) else {
                    owned_fault.store(true, Ordering::Release);
                    return;
                };
                let consumed = remaining.min(elapsed);
                remaining -= consumed;
                if remaining == 0 {
                    match previous.checked_add(consumed) {
                        Some(origin) => {
                            capture_origin_frame.get_or_insert(origin);
                        }
                        None => {
                            owned_fault.store(true, Ordering::Release);
                            return;
                        }
                    }
                }
                count_in_watermark = Some(frame_start);
                if let Some(origin) = capture_origin_frame {
                    sink.capture_origin_frame.store(origin, Ordering::Release);
                    if let Some(take_frame) = frame_start.checked_sub(origin) {
                        sink.total_frames.fetch_max(take_frame, Ordering::Release);
                    } else {
                        owned_fault.store(true, Ordering::Release);
                    }
                }
                return;
            }
            if !observed_armed {
                if !gate.armed.load(Ordering::Acquire) {
                    return;
                }
                remaining = gate.samples_to_skip.load(Ordering::Relaxed);
                observed_armed = true;
                count_in_watermark = Some(frame_start);
            }
            source_next_frame = Some(source_end);
            let skipped_frames = remaining.min((input.len() / channels) as u64);
            let retained_offset_frames = skipped_frames;
            let skip_samples = skipped_frames as usize * channels;
            remaining -= skipped_frames;
            count_in_watermark = Some(source_end);
            if skip_samples < input.len() {
                match frame_start.checked_add(skipped_frames) {
                    Some(origin) => {
                        capture_origin_frame.get_or_insert(origin);
                    }
                    None => {
                        owned_fault.store(true, Ordering::Release);
                        return;
                    }
                }
            } else if remaining == 0 {
                match source_end.checked_sub(0) {
                    Some(origin) => {
                        capture_origin_frame.get_or_insert(origin);
                    }
                    None => {
                        owned_fault.store(true, Ordering::Release);
                        return;
                    }
                }
            }
            if let Some(origin) = capture_origin_frame {
                sink.capture_origin_frame.store(origin, Ordering::Release);
            }
            if skip_samples == input.len() {
                return;
            }
            metadata.adc_monotonic_ns = timestamp_ns;
            metadata.timestamp_quality = if timestamp_ns.is_some() {
                capture_clock::TimestampQuality::Adc
            } else {
                capture_clock::TimestampQuality::Unavailable
            };
            metadata.capture_frame_start = frame_start;
            metadata.frames = u32::try_from(input.len() / channels).unwrap_or(u32::MAX);
            metadata.missing_frames_before = missing_frames_before;
            let _ = sink.push_retained_with_metadata(
                &input[skip_samples..],
                &metadata,
                retained_offset_frames,
                capture_origin_frame.unwrap(),
            );
        })
    }

    /// Converts this producer into a callback that discards an exact count-in prefix.
    pub fn into_gated_callback(mut self, mut samples_to_skip: u64) -> crate::RtInputCallback {
        samples_to_skip = samples_to_skip.saturating_mul(self.channels as u64);
        Box::new(move |input| {
            let skipped =
                usize::try_from(samples_to_skip.min(input.len() as u64)).unwrap_or(input.len());
            samples_to_skip = samples_to_skip.saturating_sub(skipped as u64);
            self.push(&input[skipped..]);
        })
    }

    /// Converts this producer into a callback controlled by a shared count-in gate.
    pub fn into_capture_gated_callback(self, gate: AudioCaptureGate) -> crate::RtInputCallback {
        let mut sink = self;
        let channels = sink.channels as u64;
        let mut remaining = 0_u64;
        let mut observed_armed = false;
        Box::new(move |input| {
            if !observed_armed {
                if !gate.armed.load(Ordering::Acquire) {
                    return;
                }
                remaining = gate.samples_to_skip.load(Ordering::Relaxed);
                observed_armed = true;
            }
            let skip = remaining.saturating_mul(channels).min(input.len() as u64) as usize;
            remaining = remaining.saturating_sub((skip as u64) / channels.max(1));
            sink.push(&input[skip..]);
        })
    }
}

/// Service-side disk writer draining the audio capture ring.
pub struct AudioRecordingWriter {
    consumer: Consumer<CapturedAudioFrame>,
    writer: hound::WavWriter<BufWriter<File>>,
    channels: u16,
    samples_written: u64,
    dropped: Arc<AtomicU64>,
    reported_drops: u64,
    peak_bits: Arc<AtomicU32>,
    total_frames: Arc<AtomicU64>,
    shared_capture_origin_frame: Arc<AtomicU64>,
    next_frame: u64,
    path: PathBuf,
    session_id: Option<String>,
    accepted_identity: Option<CaptureIdentity>,
    capture_metadata: Vec<capture_clock::CaptureBlockMetadata>,
    capture_gaps: Vec<capture_clock::CaptureGap>,
    capture_origin_frame: Option<u64>,
    owned_fault: Arc<AtomicBool>,
    stream_error: Arc<AtomicU8>,
    #[cfg(test)]
    fail_drain_after_samples: Option<u64>,
}

impl AudioRecordingWriter {
    /// Creates a bounded input ring and temporary float WAV writer before capture starts.
    pub fn create(
        path: impl AsRef<Path>,
        sample_rate: u32,
        channels: u16,
        ring_samples: usize,
    ) -> Result<(AudioInputSink, Self), RecordingError> {
        if sample_rate == 0 || channels == 0 || channels > 2 || ring_samples == 0 {
            return Err(RecordingError::InvalidConfiguration(
                "sample rate/ring capacity must be non-zero and channels must be mono or stereo",
            ));
        }
        Self::create_inner(path, sample_rate, channels, ring_samples, None)
    }

    /// Creates a writer with immutable session, stream, transport, and device revisions.
    pub fn create_owned(
        path: impl AsRef<Path>,
        sample_rate: u32,
        channels: u16,
        ring_samples: usize,
        session_id: String,
        metadata: &capture_clock::CaptureBlockMetadata,
    ) -> Result<(AudioInputSink, Self), RecordingError> {
        if metadata.validate().is_err()
            || metadata.session_id != session_id
            || metadata.channels != channels
        {
            return Err(RecordingError::InvalidConfiguration(
                "initial capture metadata does not match session",
            ));
        }
        let identity = CaptureIdentity {
            stream_epoch: metadata.stream_epoch,
            transport_epoch: metadata.transport_epoch,
            device_config_revision: metadata.device_config_revision,
            calibration_revision: metadata.calibration_revision,
        };
        Self::create_inner(
            path,
            sample_rate,
            channels,
            ring_samples,
            Some((session_id, identity)),
        )
    }

    fn create_inner(
        path: impl AsRef<Path>,
        sample_rate: u32,
        channels: u16,
        ring_samples: usize,
        owned: Option<(String, CaptureIdentity)>,
    ) -> Result<(AudioInputSink, Self), RecordingError> {
        if sample_rate == 0 || channels == 0 || channels > 2 || ring_samples == 0 {
            return Err(RecordingError::InvalidConfiguration(
                "sample rate/ring capacity must be non-zero and channels must be mono or stereo",
            ));
        }
        let ring_frames = ring_samples / usize::from(channels);
        if ring_frames == 0 {
            return Err(RecordingError::InvalidConfiguration(
                "ring capacity must hold at least one complete frame",
            ));
        }
        let (producer, consumer) = RingBuffer::new(ring_frames);
        let dropped = Arc::new(AtomicU64::new(0));
        let peak_bits = Arc::new(AtomicU32::new(0));
        let captured_samples = Arc::new(AtomicU64::new(0));
        let total_frames = Arc::new(AtomicU64::new(0));
        let capture_origin_frame = Arc::new(AtomicU64::new(u64::MAX));
        let path = path.as_ref().to_path_buf();
        let owned_fault = Arc::new(AtomicBool::new(false));
        let stream_error = Arc::new(AtomicU8::new(NO_STREAM_ERROR));
        let writer = hound::WavWriter::create(
            &path,
            hound::WavSpec {
                channels,
                sample_rate,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )?;
        Ok((
            AudioInputSink {
                producer,
                channels: usize::from(channels),
                next_frame: 0,
                dropped: Arc::clone(&dropped),
                peak_bits: Arc::clone(&peak_bits),
                captured_samples,
                total_frames: Arc::clone(&total_frames),
                capture_origin_frame: Arc::clone(&capture_origin_frame),
                owned_identity: owned.as_ref().map(|(_, identity)| *identity),
                owned_session_id: owned.as_ref().map(|(id, _)| id.clone()),
                owned_fault: Arc::clone(&owned_fault),
                stream_error: Arc::clone(&stream_error),
            },
            Self {
                consumer,
                writer,
                channels,
                samples_written: 0,
                dropped,
                reported_drops: 0,
                peak_bits,
                total_frames,
                shared_capture_origin_frame: capture_origin_frame,
                next_frame: 0,
                path,
                session_id: owned.as_ref().map(|(id, _)| id.clone()),
                accepted_identity: owned.as_ref().map(|(_, identity)| *identity),
                capture_metadata: Vec::new(),
                capture_gaps: Vec::new(),
                capture_origin_frame: None,
                owned_fault,
                stream_error,
                #[cfg(test)]
                fail_drain_after_samples: None,
            },
        ))
    }

    /// Drains all currently available samples to disk on the Service thread.
    pub fn drain(&mut self) -> Result<usize, RecordingError> {
        self.drain_with_observer(|_| {})
    }

    /// Observes each complete frame accepted by the WAV writer (including gap
    /// silence) on the non-RT writer thread. The observer cannot edit the take.
    pub fn drain_with_observer(
        &mut self,
        mut observe: impl FnMut(&[f32]),
    ) -> Result<usize, RecordingError> {
        let mut count = 0;
        while let Ok(frame) = self.consumer.pop() {
            let writer_gap = frame.index.saturating_sub(self.next_frame);
            if writer_gap > 0 {
                let reason = if frame
                    .block
                    .is_some_and(|block| block.missing_frames_before == writer_gap)
                {
                    capture_clock::CaptureGapReason::ExplicitBackendGap
                } else {
                    capture_clock::CaptureGapReason::RingOverrun
                };
                self.capture_gaps.push(capture_clock::CaptureGap {
                    start_frame: self.next_frame,
                    frames: writer_gap,
                    reason,
                });
            }
            if self.session_id.is_some() && frame.identity != self.accepted_identity {
                self.owned_fault.store(true, Ordering::Release);
                return Err(RecordingError::CaptureEpochChanged);
            }
            if let Some(block) = frame.block
                && self
                    .capture_metadata
                    .last()
                    .is_none_or(|last| last.capture_frame_start != block.capture_frame_start)
            {
                if self.capture_origin_frame.is_none() {
                    self.capture_origin_frame = block
                        .capture_frame_start
                        .checked_add(block.retained_offset_frames)
                        .and_then(|source_frame| source_frame.checked_sub(frame.index));
                    if self.capture_origin_frame.is_none() {
                        self.owned_fault.store(true, Ordering::Release);
                        return Err(RecordingError::CaptureEpochChanged);
                    }
                }
                self.capture_metadata
                    .push(capture_clock::CaptureBlockMetadata {
                        session_id: self.session_id.clone().unwrap_or_default(),
                        stream_epoch: block.stream_epoch,
                        transport_epoch: block.transport_epoch,
                        capture_frame_start: block.capture_frame_start,
                        frames: block.frames,
                        channels: block.channels,
                        adc_monotonic_ns: block.adc_monotonic_ns,
                        timestamp_quality: block.timestamp_quality,
                        device_config_revision: block.device_config_revision,
                        calibration_revision: block.calibration_revision,
                        missing_frames_before: block.missing_frames_before,
                        overrun_flags: block.overrun_flags,
                    });
            }
            #[cfg(test)]
            if self
                .fail_drain_after_samples
                .is_some_and(|limit| self.samples_written >= limit)
            {
                self.owned_fault.store(true, Ordering::Release);
                return Err(RecordingError::PartialAudio {
                    path: self.path.clone(),
                    reason: "injected writer failure".to_owned(),
                });
            }
            while self.next_frame < frame.index {
                for _ in 0..self.channels {
                    self.writer.write_sample(0.0_f32).map_err(|error| {
                        self.owned_fault.store(true, Ordering::Release);
                        RecordingError::PartialAudio {
                            path: self.path.clone(),
                            reason: error.to_string(),
                        }
                    })?;
                    count += 1;
                }
                observe(&[0.0; 2][..usize::from(self.channels)]);
                self.next_frame += 1;
            }
            for sample in &frame.samples[..usize::from(self.channels)] {
                self.writer.write_sample(*sample).map_err(|error| {
                    self.owned_fault.store(true, Ordering::Release);
                    RecordingError::PartialAudio {
                        path: self.path.clone(),
                        reason: error.to_string(),
                    }
                })?;
                count += 1;
            }
            observe(&frame.samples[..usize::from(self.channels)]);
            self.next_frame = frame.index.saturating_add(1);
        }
        self.samples_written = self.samples_written.saturating_add(count as u64);
        Ok(count)
    }

    fn partial_evidence_error(
        path: &Path,
        total_frames: u64,
        next_frame: u64,
        capture_origin_frame: Option<u64>,
        metadata: &[capture_clock::CaptureBlockMetadata],
        gaps: &[capture_clock::CaptureGap],
        writer_reason: String,
    ) -> RecordingError {
        let mut gaps = gaps.to_vec();
        if next_frame < total_frames {
            gaps.push(capture_clock::CaptureGap {
                start_frame: next_frame,
                frames: total_frames - next_frame,
                reason: capture_clock::CaptureGapReason::TrailingOverrun,
            });
        }
        let sidecar = path.with_extension("capture.json");
        let evidence = serde_json::json!({
            "recording_state": "partial_writer_failure",
            "transport_epoch_available": false,
            "presentation_map_available": false,
            "gap_metadata_quality": "unavailable_when_callback_metadata_was_not_retained",
            "capture_origin_frame": capture_origin_frame,
            "metadata": metadata,
            "gaps": gaps,
        });
        match serde_json::to_vec_pretty(&evidence) {
            Ok(bytes) => match std::fs::write(&sidecar, bytes) {
                Ok(()) => RecordingError::PartialAudio {
                    path: path.to_path_buf(),
                    reason: format!(
                        "{writer_reason}; capture evidence retained at {}",
                        sidecar.display()
                    ),
                },
                Err(sidecar_error) => RecordingError::PartialAudio {
                    path: path.to_path_buf(),
                    reason: format!(
                        "{writer_reason}; capture evidence persistence failed: {sidecar_error}"
                    ),
                },
            },
            Err(encode_error) => RecordingError::PartialAudio {
                path: path.to_path_buf(),
                reason: format!(
                    "{writer_reason}; capture evidence could not be encoded: {encode_error}"
                ),
            },
        }
    }

    #[cfg(test)]
    fn fail_drain_after_samples(&mut self, samples: u64) {
        self.fail_drain_after_samples = Some(samples);
    }

    /// Returns the current input peak without locking.
    pub fn input_level(&self) -> f32 {
        f32::from_bits(self.peak_bits.load(Ordering::Acquire))
    }

    /// Emits a coalesced overflow event for UI notification.
    pub fn poll_events(&mut self) -> Vec<BackendEvent> {
        let total = self.dropped.load(Ordering::Acquire);
        let delta = total.saturating_sub(self.reported_drops);
        self.reported_drops = total;
        (delta != 0)
            .then_some(BackendEvent::InputOverflow {
                dropped_samples: delta,
            })
            .into_iter()
            .collect()
    }

    /// Finalizes the temporary WAV and returns exact captured frame count and path.
    pub fn finish(self) -> Result<RecordedAudio, RecordingError> {
        Ok(self.finish_owned()?.recording)
    }

    /// Finalizes the temporary WAV and returns it with the retained callback metadata.
    pub fn finish_owned(mut self) -> Result<OwnedRecordedAudio, RecordingError> {
        if self.capture_origin_frame.is_none() {
            let origin = self.shared_capture_origin_frame.load(Ordering::Acquire);
            if origin != u64::MAX {
                self.capture_origin_frame = Some(origin);
            }
        }
        if let Err(error) = self.drain() {
            return Err(Self::partial_evidence_error(
                &self.path,
                self.total_frames.load(Ordering::Acquire),
                self.next_frame,
                self.capture_origin_frame,
                &self.capture_metadata,
                &self.capture_gaps,
                error.to_string(),
            ));
        }
        let metadata_fault = self.owned_fault.load(Ordering::Acquire);
        let stream_error =
            decode_stream_error(self.stream_error.swap(NO_STREAM_ERROR, Ordering::AcqRel))
                .map(|kind| (kind, stream_error_message(kind).to_owned()));
        if metadata_fault || stream_error.is_some() {
            let total_frames = self.total_frames.load(Ordering::Acquire);
            if self.next_frame < total_frames {
                self.capture_gaps.push(capture_clock::CaptureGap {
                    start_frame: self.next_frame,
                    frames: total_frames - self.next_frame,
                    reason: capture_clock::CaptureGapReason::TrailingOverrun,
                });
            }
            let sidecar = self.path.with_extension("capture.json");
            let fault_kind = if metadata_fault {
                "metadata_fault"
            } else {
                "input_stream_error"
            };
            let stream_error_json = stream_error.as_ref().map(|(kind, message)| {
                serde_json::json!({
                    "kind": kind.to_string(),
                    "message": message,
                })
            });
            let evidence = serde_json::json!({
                "recording_state": "uncommittable_partial",
                "fault_kind": fault_kind,
                "stream_error": stream_error_json,
                "transport_epoch_available": false,
                "presentation_map_available": false,
                "gap_metadata_quality": "unavailable_when_callback_metadata_was_not_retained",
                "capture_origin_frame": self.capture_origin_frame,
                "metadata": self.capture_metadata,
                "gaps": self.capture_gaps,
            });
            let build_fault_error = |path: PathBuf| {
                if metadata_fault {
                    RecordingError::OwnedCaptureFault { path }
                } else if let Some((kind, message)) = stream_error.clone() {
                    RecordingError::OwnedCaptureStreamError {
                        kind,
                        message,
                        path,
                    }
                } else {
                    RecordingError::OwnedCaptureFault { path }
                }
            };
            let encoded = serde_json::to_vec_pretty(&evidence)
                .map_err(|_| build_fault_error(self.path.clone()))?;
            std::fs::write(&sidecar, encoded).map_err(|error| RecordingError::PartialAudio {
                path: self.path.clone(),
                reason: format!("capture metadata could not be retained: {error}"),
            })?;
            self.writer
                .finalize()
                .map_err(|error| RecordingError::PartialAudio {
                    path: self.path.clone(),
                    reason: format!(
                        "metadata retained at {} but WAV finalization failed: {error}",
                        sidecar.display()
                    ),
                })?;
            return Err(build_fault_error(self.path));
        }
        let total_frames = self.total_frames.load(Ordering::Acquire);
        if self.next_frame < total_frames {
            self.capture_gaps.push(capture_clock::CaptureGap {
                start_frame: self.next_frame,
                frames: total_frames - self.next_frame,
                reason: capture_clock::CaptureGapReason::TrailingOverrun,
            });
        }
        while self.next_frame < total_frames {
            for _ in 0..self.channels {
                if let Err(error) = self.writer.write_sample(0.0_f32) {
                    return Err(Self::partial_evidence_error(
                        &self.path,
                        total_frames,
                        self.next_frame,
                        self.capture_origin_frame,
                        &self.capture_metadata,
                        &self.capture_gaps,
                        error.to_string(),
                    ));
                }
                self.samples_written = self.samples_written.saturating_add(1);
            }
            self.next_frame += 1;
        }
        if let Err(error) = self.writer.finalize() {
            return Err(Self::partial_evidence_error(
                &self.path,
                total_frames,
                self.next_frame,
                self.capture_origin_frame,
                &self.capture_metadata,
                &self.capture_gaps,
                error.to_string(),
            ));
        }
        let recording = RecordedAudio {
            path: self.path,
            frames: self.samples_written / u64::from(self.channels),
            channels: self.channels,
            dropped_samples: self.dropped.load(Ordering::Acquire),
        };
        Ok(OwnedRecordedAudio {
            recording,
            metadata: self.capture_metadata,
            gaps: self.capture_gaps,
            capture_origin_frame: self.capture_origin_frame,
        })
    }
}

/// Finalized temporary audio capture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedAudio {
    /// Temporary WAV path.
    pub path: PathBuf,
    /// Exact interleaved-frame count.
    pub frames: u64,
    /// Captured channel count.
    pub channels: u16,
    /// Samples lost because the ring was full.
    pub dropped_samples: u64,
}

/// Owned capture result that preserves the legacy audio result and adds timing metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedRecordedAudio {
    /// Legacy WAV result accepted by existing finalization and commit code.
    pub recording: RecordedAudio,
    /// Callback clock and epoch records retained by the non-real-time writer.
    pub metadata: Vec<capture_clock::CaptureBlockMetadata>,
    /// Missing frame intervals inferred from callback indices and final watermark.
    pub gaps: Vec<capture_clock::CaptureGap>,
    /// Original input frame represented by take-relative frame zero.
    pub capture_origin_frame: Option<u64>,
}

/// Stable identifiers and placement used to finalize one audio take.
pub struct AudioRecordingCommit {
    /// Armed destination track.
    pub track: TrackId,
    /// Exact transport sample at which the clip begins.
    pub start_sample: u64,
    /// New content pool identifier.
    pub media_id: MediaId,
    /// New clip identifier.
    pub clip_id: ClipId,
    /// One-based take number used in Command history.
    pub take_number: u32,
}

/// One fixed-size timestamped MIDI message carried through the lock-free ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiInputEvent {
    /// Sample offset from recording start.
    pub sample_offset: u64,
    /// MIDI status byte.
    pub status: u8,
    /// First data byte.
    pub data1: u8,
    /// Second data byte.
    pub data2: u8,
}

/// Lock-free MIDI callback producer.
pub struct MidiInputSink {
    producer: Producer<MidiInputEvent>,
    monitoring: Option<Producer<MidiInputEvent>>,
    monitor_dropped: Arc<AtomicU64>,
    monitor_forward_failures: Arc<AtomicU64>,
    monitor_overflowed: Arc<AtomicBool>,
    last_sample_offset: Option<u64>,
    capture_gate: MidiCaptureGate,
    dropped: Arc<AtomicU64>,
    received_note: Arc<AtomicU32>,
    latest_sample: Arc<AtomicU64>,
}

/// Shared control for MIDI capture timing while monitoring remains active.
#[derive(Clone)]
pub struct MidiCaptureGate {
    enabled: Arc<AtomicBool>,
    origin_sample: Arc<AtomicU64>,
    samples_to_skip: Arc<AtomicU64>,
}

impl MidiCaptureGate {
    /// Creates a disabled gate, used while a MIDI input is armed but not recording.
    pub fn new_disabled() -> Self {
        Self {
            enabled: Arc::new(AtomicBool::new(false)),
            origin_sample: Arc::new(AtomicU64::new(0)),
            samples_to_skip: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Sets the input-clock origin and remaining count-in before enabling capture.
    pub fn arm(&self, origin_sample: u64, samples_to_skip: u64) {
        self.origin_sample.store(origin_sample, Ordering::Relaxed);
        self.samples_to_skip
            .store(samples_to_skip, Ordering::Relaxed);
        self.enabled.store(true, Ordering::Release);
    }

    /// Disables recording retention while keeping live monitoring active.
    pub fn disable(&self) {
        self.enabled.store(false, Ordering::Release);
    }
}

impl Default for MidiCaptureGate {
    fn default() -> Self {
        Self::new_disabled()
    }
}

/// Shared lock-free MIDI activity observation handle.
#[derive(Clone)]
pub struct MidiCaptureMonitor {
    dropped: Arc<AtomicU64>,
    monitor_dropped: Arc<AtomicU64>,
    received_note: Arc<AtomicU32>,
    latest_sample: Arc<AtomicU64>,
    forward_failures: Arc<AtomicU64>,
}

/// Result of forwarding one live MIDI event to the audio service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidiMonitorForwardResult {
    /// The service accepted the event.
    Accepted,
    /// The bounded event queue is temporarily full; retry outside the MIDI callback.
    Retry,
    /// The service is unavailable, so forwarding cannot recover.
    Unavailable,
}

impl MidiCaptureMonitor {
    /// Returns the latest received note-on key.
    pub fn received_note(&self) -> Option<u8> {
        u8::try_from(self.received_note.load(Ordering::Acquire)).ok()
    }
    /// Returns the latest event sample offset.
    pub fn latest_sample(&self) -> u64 {
        self.latest_sample.load(Ordering::Acquire)
    }
    /// Returns dropped MIDI event count.
    pub fn dropped_events(&self) -> u64 {
        self.dropped.load(Ordering::Acquire)
    }
    /// Returns events lost while forwarding live MIDI to the audio service.
    pub fn monitor_dropped_events(&self) -> u64 {
        self.monitor_dropped.load(Ordering::Acquire)
    }
    /// Returns live-monitor events that could not be forwarded to the audio service.
    pub fn forward_failures(&self) -> u64 {
        self.forward_failures.load(Ordering::Acquire)
    }
}

impl MidiInputSink {
    /// Pushes one already timestamped short MIDI message without allocation or locking.
    pub fn push(&mut self, mut event: MidiInputEvent) {
        if !valid_midi_input_event(event) {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            if self.monitoring.is_some() {
                self.monitor_dropped.fetch_add(1, Ordering::Relaxed);
            }
            return;
        }
        if self
            .last_sample_offset
            .is_some_and(|last| event.sample_offset < last)
        {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            if self.monitoring.is_some() {
                self.monitor_dropped.fetch_add(1, Ordering::Relaxed);
            }
            return;
        }
        self.last_sample_offset = Some(event.sample_offset);
        if let Some(monitoring) = &mut self.monitoring {
            if self.monitor_overflowed.load(Ordering::Acquire) {
                self.monitor_dropped.fetch_add(1, Ordering::Relaxed);
            } else if monitoring.push(event).is_err() {
                self.monitor_dropped.fetch_add(1, Ordering::Relaxed);
                self.monitor_overflowed.store(true, Ordering::Release);
            }
        }
        if !self.capture_gate.enabled.load(Ordering::Acquire) {
            return;
        }
        let origin = self.capture_gate.origin_sample.load(Ordering::Relaxed);
        if event.sample_offset < origin {
            return;
        }
        let relative = event.sample_offset - origin;
        let skipped = self.capture_gate.samples_to_skip.load(Ordering::Relaxed);
        if relative < skipped {
            return;
        }
        event.sample_offset = relative - skipped;
        self.latest_sample
            .store(event.sample_offset, Ordering::Release);
        if event.status & 0xf0 == 0x90 && event.data2 != 0 {
            self.received_note
                .store(u32::from(event.data1), Ordering::Release);
        }
        if self.producer.push(event).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Enables or disables recording retention while live monitoring remains active.
    pub fn set_capture_enabled(&mut self, enabled: bool) {
        if enabled {
            self.capture_gate.arm(0, 0);
        } else {
            self.capture_gate.disable();
        }
    }

    /// Returns shared capture timing control before this sink is moved into a callback.
    pub fn capture_gate(&self) -> MidiCaptureGate {
        self.capture_gate.clone()
    }

    /// Discards the recording prefix while retaining live monitor messages.
    pub fn skip_recording_prefix(&mut self, samples: u64) {
        self.capture_gate.arm(0, samples);
    }

    /// Creates an independent bounded monitor queue; the MIDI callback never blocks.
    pub fn live_monitor<F>(&mut self, mut forward: F) -> Result<MidiLiveMonitor, RecordingError>
    where
        F: FnMut(MidiInputEvent) + Send + 'static,
    {
        self.live_monitor_fallible(move |event| {
            forward(event);
            MidiMonitorForwardResult::Accepted
        })
    }

    /// Creates a live-monitor queue with an explicit bounded capacity.
    pub fn live_monitor_with_capacity<F>(
        &mut self,
        capacity: usize,
        mut forward: F,
    ) -> Result<MidiLiveMonitor, RecordingError>
    where
        F: FnMut(MidiInputEvent) + Send + 'static,
    {
        self.live_monitor_fallible_with_capacity(capacity, move |event| {
            forward(event);
            MidiMonitorForwardResult::Accepted
        })
    }

    /// Creates a monitor whose non-RT worker retries temporarily rejected service events.
    pub fn live_monitor_fallible<F>(
        &mut self,
        forward: F,
    ) -> Result<MidiLiveMonitor, RecordingError>
    where
        F: FnMut(MidiInputEvent) -> MidiMonitorForwardResult + Send + 'static,
    {
        self.live_monitor_fallible_inner(4096, None, forward)
    }

    /// Creates a live monitor that schedules events by their sample offsets.
    ///
    /// Use this for timestamped injected MIDI. Hardware MIDI callbacks already
    /// arrive in real time and should use [`Self::live_monitor_fallible`] to
    /// avoid delaying them a second time.
    pub fn live_monitor_fallible_with_sample_rate<F>(
        &mut self,
        sample_rate: u32,
        forward: F,
    ) -> Result<MidiLiveMonitor, RecordingError>
    where
        F: FnMut(MidiInputEvent) -> MidiMonitorForwardResult + Send + 'static,
    {
        if sample_rate == 0 {
            return Err(RecordingError::InvalidConfiguration(
                "MIDI monitor sample rate must be non-zero",
            ));
        }
        self.live_monitor_fallible_at_sample_time(sample_rate, std::time::Instant::now(), forward)
    }

    /// Creates a timestamp-paced monitor anchored to the take's absolute start time.
    ///
    /// Event offsets remain relative to that start, including a nonzero first offset.
    /// Events whose deadlines have passed are forwarded immediately.
    pub fn live_monitor_fallible_at_sample_time<F>(
        &mut self,
        sample_rate: u32,
        started: std::time::Instant,
        forward: F,
    ) -> Result<MidiLiveMonitor, RecordingError>
    where
        F: FnMut(MidiInputEvent) -> MidiMonitorForwardResult + Send + 'static,
    {
        if sample_rate == 0 {
            return Err(RecordingError::InvalidConfiguration(
                "MIDI monitor sample rate must be non-zero",
            ));
        }
        self.live_monitor_fallible_inner(4096, Some((sample_rate, started)), forward)
    }

    /// Creates a fallible live monitor with an explicit bounded queue capacity.
    pub fn live_monitor_fallible_with_capacity<F>(
        &mut self,
        capacity: usize,
        forward: F,
    ) -> Result<MidiLiveMonitor, RecordingError>
    where
        F: FnMut(MidiInputEvent) -> MidiMonitorForwardResult + Send + 'static,
    {
        self.live_monitor_fallible_inner(capacity, None, forward)
    }

    fn live_monitor_fallible_inner<F>(
        &mut self,
        capacity: usize,
        timestamp_schedule: Option<(u32, std::time::Instant)>,
        mut forward: F,
    ) -> Result<MidiLiveMonitor, RecordingError>
    where
        F: FnMut(MidiInputEvent) -> MidiMonitorForwardResult + Send + 'static,
    {
        if capacity == 0 {
            return Err(RecordingError::InvalidConfiguration(
                "MIDI monitor capacity must be non-zero",
            ));
        }
        let (producer, mut consumer) = RingBuffer::new(capacity);
        self.monitoring = Some(producer);
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let dropped = Arc::clone(&self.monitor_dropped);
        let overflowed = Arc::clone(&self.monitor_overflowed);
        let forward_failures = Arc::clone(&self.monitor_forward_failures);
        let worker = std::thread::Builder::new()
            .name("float-midi-monitor".to_owned())
            .spawn(move || {
                let mut held = [[0_u16; 128]; 16];
                let mut sustained = [[0_u16; 128]; 16];
                let mut sustain = [false; 16];
                'monitor: loop {
                    if overflowed.load(Ordering::Acquire) {
                        // Once the bounded queue overflows, discard its stale suffix and
                        // permanently fail closed for this monitor lifetime.
                        discard_queued_monitor_events(&mut consumer, &dropped);
                        release_live_notes(
                            &mut held,
                            &mut sustained,
                            &mut sustain,
                            &mut forward,
                            &forward_failures,
                        );
                        break;
                    }
                    while let Ok(event) = consumer.pop() {
                        if overflowed.load(Ordering::Acquire) {
                            // This event has already left the ring but cannot be
                            // forwarded after fail-closed was requested.
                            dropped.fetch_add(1, Ordering::Relaxed);
                            discard_queued_monitor_events(&mut consumer, &dropped);
                            release_live_notes(
                                &mut held,
                                &mut sustained,
                                &mut sustain,
                                &mut forward,
                                &forward_failures,
                            );
                            break 'monitor;
                        }
                        if !valid_midi_input_event(event) {
                            dropped.fetch_add(1, Ordering::Relaxed);
                            overflowed.store(true, Ordering::Release);
                            forward_failures.fetch_add(1, Ordering::Relaxed);
                            discard_queued_monitor_events(&mut consumer, &dropped);
                            release_live_notes(
                                &mut held,
                                &mut sustained,
                                &mut sustain,
                                &mut forward,
                                &forward_failures,
                            );
                            break 'monitor;
                        }
                        let should_forward =
                            timestamp_schedule.is_none_or(|(sample_rate, started)| {
                                wait_for_midi_sample_offset(
                                    started,
                                    event.sample_offset,
                                    sample_rate,
                                    &worker_stop,
                                    &overflowed,
                                )
                            });
                        if !should_forward {
                            if worker_stop.load(Ordering::Acquire) {
                                break 'monitor;
                            }
                            dropped.fetch_add(1, Ordering::Relaxed);
                            overflowed.store(true, Ordering::Release);
                            forward_failures.fetch_add(1, Ordering::Relaxed);
                            discard_queued_monitor_events(&mut consumer, &dropped);
                            release_live_notes(
                                &mut held,
                                &mut sustained,
                                &mut sustain,
                                &mut forward,
                                &forward_failures,
                            );
                            break 'monitor;
                        }
                        if forward_with_retry(event, &mut forward) {
                            track_live_midi_event(event, &mut held, &mut sustained, &mut sustain);
                        } else {
                            dropped.fetch_add(1, Ordering::Relaxed);
                            overflowed.store(true, Ordering::Release);
                            forward_failures.fetch_add(1, Ordering::Relaxed);
                            discard_queued_monitor_events(&mut consumer, &dropped);
                            release_live_notes(
                                &mut held,
                                &mut sustained,
                                &mut sustain,
                                &mut forward,
                                &forward_failures,
                            );
                            break 'monitor;
                        }
                    }
                    if worker_stop.load(Ordering::Acquire) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                release_live_notes(
                    &mut held,
                    &mut sustained,
                    &mut sustain,
                    &mut forward,
                    &forward_failures,
                );
            })
            .map_err(|_| RecordingError::InvalidConfiguration("could not start MIDI monitor"))?;
        Ok(MidiLiveMonitor {
            stop,
            worker: Some(worker),
        })
    }

    /// Returns a lock-free MIDI activity monitor.
    pub fn monitor(&self) -> MidiCaptureMonitor {
        MidiCaptureMonitor {
            dropped: Arc::clone(&self.dropped),
            monitor_dropped: Arc::clone(&self.monitor_dropped),
            received_note: Arc::clone(&self.received_note),
            latest_sample: Arc::clone(&self.latest_sample),
            forward_failures: Arc::clone(&self.monitor_forward_failures),
        }
    }
}

/// Owns a non-RT live-monitor forwarding thread and releases held notes when stopped.
pub struct MidiLiveMonitor {
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

fn track_live_midi_event(
    event: MidiInputEvent,
    held: &mut [[u16; 128]; 16],
    sustained: &mut [[u16; 128]; 16],
    sustain: &mut [bool; 16],
) {
    if !valid_midi_input_event(event) {
        return;
    }
    let channel = usize::from(event.status & 0x0f);
    match event.status & 0xf0 {
        0x90 if event.data2 != 0 => {
            let count = &mut held[channel][usize::from(event.data1)];
            *count = count.saturating_add(1);
        }
        0x80 | 0x90 => {
            let key = usize::from(event.data1);
            if held[channel][key] != 0 {
                held[channel][key] -= 1;
                if sustain[channel] {
                    sustained[channel][key] = sustained[channel][key].saturating_add(1);
                }
            }
        }
        0xb0 if event.data1 == 64 => {
            let down = event.data2 >= 64;
            if sustain[channel] && !down {
                sustained[channel].fill(0);
            }
            sustain[channel] = down;
        }
        _ => {}
    }
}

fn valid_midi_input_event(event: MidiInputEvent) -> bool {
    (0x80..0xf0).contains(&event.status) && event.data1 <= 127 && event.data2 <= 127
}

fn discard_queued_monitor_events(consumer: &mut Consumer<MidiInputEvent>, dropped: &AtomicU64) {
    let mut count = 0_u64;
    while consumer.pop().is_ok() {
        count = count.saturating_add(1);
    }
    if count != 0 {
        dropped.fetch_add(count, Ordering::Relaxed);
    }
}

fn wait_for_midi_sample_offset(
    started: std::time::Instant,
    sample_offset: u64,
    sample_rate: u32,
    stop: &AtomicBool,
    overflowed: &AtomicBool,
) -> bool {
    let sample_rate = u64::from(sample_rate);
    let seconds = sample_offset / sample_rate;
    let nanos = ((sample_offset % sample_rate) * 1_000_000_000 / sample_rate) as u32;
    let Some(deadline) = started.checked_add(std::time::Duration::new(seconds, nanos)) else {
        return false;
    };
    loop {
        if stop.load(Ordering::Acquire) || overflowed.load(Ordering::Acquire) {
            return false;
        }
        let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
            return true;
        };
        std::thread::sleep(remaining.min(std::time::Duration::from_millis(2)));
    }
}

fn release_live_notes(
    held: &mut [[u16; 128]; 16],
    sustained: &mut [[u16; 128]; 16],
    sustain: &mut [bool; 16],
    forward: &mut impl FnMut(MidiInputEvent) -> MidiMonitorForwardResult,
    failures: &AtomicU64,
) -> bool {
    for (channel, down) in sustain.iter_mut().enumerate() {
        if *down {
            let event = MidiInputEvent {
                sample_offset: 0,
                status: 0xb0 | channel as u8,
                data1: 64,
                data2: 0,
            };
            if !forward_with_retry(event, forward) {
                failures.fetch_add(1, Ordering::Relaxed);
                return false;
            }
            *down = false;
        }
    }
    for channel in 0..16 {
        for key in 0..128 {
            while held[channel][key] != 0 {
                let event = MidiInputEvent {
                    sample_offset: 0,
                    status: 0x80 | channel as u8,
                    data1: key as u8,
                    data2: 0,
                };
                if !forward_with_retry(event, forward) {
                    failures.fetch_add(1, Ordering::Relaxed);
                    return false;
                }
                held[channel][key] -= 1;
            }
            while sustained[channel][key] != 0 {
                let event = MidiInputEvent {
                    sample_offset: 0,
                    status: 0x80 | channel as u8,
                    data1: key as u8,
                    data2: 0,
                };
                if !forward_with_retry(event, forward) {
                    failures.fetch_add(1, Ordering::Relaxed);
                    return false;
                }
                sustained[channel][key] -= 1;
            }
        }
    }
    true
}

const MAX_FORWARD_RETRIES: usize = 25;
const FORWARD_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(2);

fn forward_with_retry(
    event: MidiInputEvent,
    forward: &mut impl FnMut(MidiInputEvent) -> MidiMonitorForwardResult,
) -> bool {
    for attempt in 0..=MAX_FORWARD_RETRIES {
        match forward(event) {
            MidiMonitorForwardResult::Accepted => return true,
            MidiMonitorForwardResult::Unavailable => return false,
            MidiMonitorForwardResult::Retry if attempt < MAX_FORWARD_RETRIES => {
                std::thread::sleep(FORWARD_RETRY_DELAY);
            }
            MidiMonitorForwardResult::Retry => return false,
        }
    }
    false
}

impl Drop for MidiLiveMonitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Owned non-RT MIDI ring consumer, stopped and joined on finish or drop.
pub struct MidiRecordingWriter {
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<Vec<MidiInputEvent>>>,
    dropped: Arc<AtomicU64>,
}

impl MidiRecordingWriter {
    /// Maximum retained events per take, bounding non-RT event storage.
    pub const MAX_RETAINED_EVENTS: usize = 1_000_000;

    /// Creates a bounded MIDI input ring.
    pub fn create(capacity: usize) -> Result<(MidiInputSink, Self), RecordingError> {
        Self::create_with_limit(capacity, Self::MAX_RETAINED_EVENTS)
    }

    /// Creates a bounded MIDI input ring with a per-take retention limit.
    pub fn create_with_limit(
        capacity: usize,
        max_retained_events: usize,
    ) -> Result<(MidiInputSink, Self), RecordingError> {
        if capacity == 0 {
            return Err(RecordingError::InvalidConfiguration(
                "MIDI ring capacity must be non-zero",
            ));
        }
        let (producer, mut consumer) = RingBuffer::new(capacity);
        let dropped = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker_dropped = Arc::clone(&dropped);
        let worker = std::thread::Builder::new()
            .name("midi-recording-writer".to_owned())
            .spawn(move || {
                let mut events = Vec::with_capacity(capacity.min(max_retained_events));
                loop {
                    // A bounded pass guarantees shutdown even if a producer is
                    // still live when this owner is dropped during cancellation.
                    let stopping = worker_stop.load(Ordering::Acquire);
                    for _ in 0..capacity {
                        let Ok(event) = consumer.pop() else { break };
                        if events.len() < max_retained_events {
                            events.push(event);
                        } else {
                            worker_dropped.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    if stopping {
                        return events;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
            })
            .map_err(|_| RecordingError::InvalidConfiguration("could not start MIDI writer"))?;
        let capture_gate = MidiCaptureGate::new_disabled();
        capture_gate.arm(0, 0);
        Ok((
            MidiInputSink {
                producer,
                monitoring: None,
                monitor_dropped: Arc::new(AtomicU64::new(0)),
                monitor_forward_failures: Arc::new(AtomicU64::new(0)),
                monitor_overflowed: Arc::new(AtomicBool::new(false)),
                last_sample_offset: None,
                capture_gate,
                dropped: Arc::clone(&dropped),
                received_note: Arc::new(AtomicU32::new(u32::MAX)),
                latest_sample: Arc::new(AtomicU64::new(0)),
            },
            Self {
                stop,
                worker: Some(worker),
                dropped,
            },
        ))
    }

    /// Stops and joins the consumer, returning events in callback order.
    /// Disconnect the input producer first to retain every event queued at stop.
    pub fn finish(mut self) -> Result<(Vec<MidiInputEvent>, u64), RecordingError> {
        self.stop.store(true, Ordering::Release);
        let events = self
            .worker
            .take()
            .expect("MIDI writer owns its worker")
            .join()
            .map_err(|_| RecordingError::InvalidConfiguration("MIDI writer panicked"))?;
        Ok((events, self.dropped.load(Ordering::Acquire)))
    }
}

impl Drop for MidiRecordingWriter {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// RAII MIDI input connection backed by `midir`.
pub struct MidiInputStream {
    _connection: MidiInputConnection<()>,
    started: std::time::Instant,
    sample_rate: u32,
}

impl MidiInputStream {
    /// Returns callback-clock samples elapsed since this connection opened.
    pub fn elapsed_samples(&self) -> u64 {
        self.started
            .elapsed()
            .as_micros()
            .saturating_mul(u128::from(self.sample_rate))
            .checked_div(1_000_000)
            .unwrap_or(u128::MAX)
            .min(u128::from(u64::MAX)) as u64
    }
}

/// Lists MIDI input ports using stable index-prefixed identifiers.
pub fn enumerate_midi_inputs() -> Result<Vec<(String, String)>, RecordingError> {
    let input = MidiInput::new("Float DAW MIDI input")
        .map_err(|error| RecordingError::Midi(error.to_string()))?;
    input
        .ports()
        .iter()
        .enumerate()
        .map(|(index, port)| {
            let name = input
                .port_name(port)
                .map_err(|error| RecordingError::Midi(error.to_string()))?;
            Ok((format!("midir:{index}"), name))
        })
        .collect()
}

/// Opens a MIDI port and maps midir microsecond timestamps to sample offsets.
pub fn open_midi_input(
    port_index: usize,
    sample_rate: u32,
    mut sink: MidiInputSink,
) -> Result<MidiInputStream, RecordingError> {
    let mut input = MidiInput::new("Float DAW MIDI input")
        .map_err(|error| RecordingError::Midi(error.to_string()))?;
    input.ignore(Ignore::None);
    let ports = input.ports();
    let port = ports
        .get(port_index)
        .ok_or_else(|| RecordingError::Midi("MIDI input port not found".to_owned()))?;
    if sample_rate == 0 {
        return Err(RecordingError::InvalidConfiguration(
            "MIDI sample rate must be non-zero",
        ));
    }
    let started = std::time::Instant::now();
    let callback_started = started;
    let mut backend_origin_us = None;
    let mut elapsed_origin_us = 0;
    let mut last_timestamp_us = 0;
    let connection = input
        .connect(
            port,
            "float-record",
            move |backend_timestamp_us, message, _| {
                let elapsed_us = callback_started
                    .elapsed()
                    .as_micros()
                    .min(u128::from(u64::MAX)) as u64;
                let timestamp_us = normalize_backend_timestamp(
                    backend_timestamp_us,
                    elapsed_us,
                    &mut backend_origin_us,
                    &mut elapsed_origin_us,
                    &mut last_timestamp_us,
                );
                if let Some(event) = short_midi_event(message, timestamp_us, sample_rate) {
                    sink.push(event);
                }
            },
            (),
        )
        .map_err(|error| RecordingError::Midi(error.to_string()))?;
    Ok(MidiInputStream {
        _connection: connection,
        started,
        sample_rate,
    })
}

fn normalize_backend_timestamp(
    backend_timestamp_us: u64,
    connection_elapsed_us: u64,
    backend_origin_us: &mut Option<u64>,
    elapsed_origin_us: &mut u64,
    last_timestamp_us: &mut u64,
) -> u64 {
    let origin = *backend_origin_us.get_or_insert_with(|| {
        *elapsed_origin_us = connection_elapsed_us;
        backend_timestamp_us
    });
    let normalized = elapsed_origin_us.saturating_add(backend_timestamp_us.saturating_sub(origin));
    let normalized = normalized.max(*last_timestamp_us);
    *last_timestamp_us = normalized;
    normalized
}

/// Parses a channel message with timestamps measured from input connection start.
/// System messages and malformed data bytes are excluded from the recording domain.
pub fn short_midi_event(
    message: &[u8],
    timestamp_us: u64,
    sample_rate: u32,
) -> Option<MidiInputEvent> {
    let status = *message.first()?;
    if !(0x80..0xf0).contains(&status) || sample_rate == 0 {
        return None;
    }
    let required = if matches!(status & 0xf0, 0xc0 | 0xd0) {
        2
    } else {
        3
    };
    if message.len() < required || message[1..required].iter().any(|byte| *byte > 127) {
        return None;
    }
    Some(MidiInputEvent {
        sample_offset: timestamp_us.saturating_mul(u64::from(sample_rate)) / 1_000_000,
        status,
        data1: message[1],
        data2: if required == 3 { message[2] } else { 0 },
    })
}

/// Converts timestamped note-on/off messages to sample-accurate musical clip content.
pub fn recorded_midi_content(
    events: &[MidiInputEvent],
    record_start_sample: u64,
    stop_sample_offset: u64,
    tempo_map: &TempoMap,
) -> Result<(BeatTick, MidiClipContent), RecordingError> {
    let start_sample =
        SampleTime::new(i64::try_from(record_start_sample).map_err(|_| RecordingError::MidiTime)?)
            .map_err(|_| RecordingError::MidiTime)?;
    let placement = tempo_map.sample_to_beat(start_sample);
    let mut active: HashMap<(u8, u8), VecDeque<(u64, u8)>> = HashMap::new();
    let mut notes = Vec::new();
    let mut controller_events = Vec::new();
    for event in events {
        let channel = event.status & 0x0f;
        let message = event.status & 0xf0;
        match message {
            0x90 if event.data2 != 0 => {
                active
                    .entry((channel, event.data1))
                    .or_default()
                    .push_back((event.sample_offset, event.data2));
            }
            0x80 | 0x90 => {
                let key = (channel, event.data1);
                let pair = active.get_mut(&key).and_then(VecDeque::pop_front);
                if active.get(&key).is_some_and(VecDeque::is_empty) {
                    active.remove(&key);
                }
                if let Some((on, velocity)) = pair {
                    notes.push(note_from_samples(
                        on,
                        event.sample_offset.max(on + 1),
                        record_start_sample,
                        tempo_map,
                        event.data1,
                        velocity,
                        channel,
                    )?);
                }
            }
            0xb0 => controller_events.push(midi_event_from_samples(
                event.sample_offset,
                record_start_sample,
                tempo_map,
                channel,
                MidiEventKind::ControlChange {
                    controller: event.data1.min(127),
                    value: event.data2.min(127),
                },
            )?),
            0xc0 => controller_events.push(midi_event_from_samples(
                event.sample_offset,
                record_start_sample,
                tempo_map,
                channel,
                MidiEventKind::ProgramChange {
                    program: event.data1.min(127),
                },
            )?),
            0xe0 => controller_events.push(midi_event_from_samples(
                event.sample_offset,
                record_start_sample,
                tempo_map,
                channel,
                MidiEventKind::PitchBend {
                    value: u16::from(event.data1.min(127)) | (u16::from(event.data2.min(127)) << 7),
                },
            )?),
            0xd0 => controller_events.push(midi_event_from_samples(
                event.sample_offset,
                record_start_sample,
                tempo_map,
                channel,
                MidiEventKind::ChannelPressure {
                    value: event.data1.min(127),
                },
            )?),
            _ => {}
        }
    }
    for ((channel, key), queue) in active {
        for (on, velocity) in queue {
            notes.push(note_from_samples(
                on,
                stop_sample_offset.max(on + 1),
                record_start_sample,
                tempo_map,
                key,
                velocity,
                channel,
            )?);
        }
    }
    notes.sort_by_key(|note| (note.start, note.key));
    controller_events.sort_by_key(|event| event.at);
    let stop_absolute = record_start_sample.saturating_add(stop_sample_offset);
    let stop = tempo_map.sample_to_beat(
        SampleTime::new(i64::try_from(stop_absolute).map_err(|_| RecordingError::MidiTime)?)
            .map_err(|_| RecordingError::MidiTime)?,
    );
    let len = BeatTick::new(stop.get().saturating_sub(placement.get()).max(1))
        .map_err(|_| RecordingError::MidiTime)?;
    Ok((
        placement,
        MidiClipContent {
            notes,
            events: controller_events,
            local_start: BeatTick::ZERO,
            local_len: len,
        },
    ))
}

fn midi_event_from_samples(
    offset: u64,
    start: u64,
    tempo_map: &TempoMap,
    channel: u8,
    kind: MidiEventKind,
) -> Result<MidiEvent, RecordingError> {
    let origin = sample_offset_to_tick(0, start, tempo_map)?;
    let at = sample_offset_to_tick(offset, start, tempo_map)?.saturating_sub(origin);
    Ok(MidiEvent {
        at: BeatTick::new(at).map_err(|_| RecordingError::MidiTime)?,
        kind,
        channel,
    })
}

fn sample_offset_to_tick(
    offset: u64,
    start: u64,
    tempo_map: &TempoMap,
) -> Result<i64, RecordingError> {
    let absolute = start.saturating_add(offset);
    let sample = SampleTime::new(i64::try_from(absolute).map_err(|_| RecordingError::MidiTime)?)
        .map_err(|_| RecordingError::MidiTime)?;
    Ok(tempo_map.sample_to_beat(sample).get())
}

fn note_from_samples(
    on: u64,
    off: u64,
    start: u64,
    tempo_map: &TempoMap,
    key: u8,
    velocity: u8,
    channel: u8,
) -> Result<Note, RecordingError> {
    let origin = sample_offset_to_tick(0, start, tempo_map)?;
    let on_tick = sample_offset_to_tick(on, start, tempo_map)?.saturating_sub(origin);
    let off_tick = sample_offset_to_tick(off, start, tempo_map)?.saturating_sub(origin);
    Ok(Note {
        start: BeatTick::new(on_tick).map_err(|_| RecordingError::MidiTime)?,
        len: BeatTick::new(off_tick.saturating_sub(on_tick).max(1))
            .map_err(|_| RecordingError::MidiTime)?,
        key,
        velocity,
        channel,
    })
}

/// Computes metronome count-in samples for a 0–2 bar pre-roll.
pub fn count_in_samples(tempo_map: &TempoMap, numerator: u8, denominator: u8, bars: u8) -> u64 {
    if bars == 0 || denominator == 0 {
        return 0;
    }
    let ticks = i64::from(bars)
        .saturating_mul(i64::from(numerator))
        .saturating_mul(float_core::TICKS_PER_QUARTER)
        .saturating_mul(4)
        / i64::from(denominator);
    tempo_map
        .beat_to_sample(BeatTick::new(ticks).unwrap_or(BeatTick::ZERO))
        .get() as u64
}

/// Computes available count-in frames immediately before a transport position.
///
/// Tempo is integrated over the actual pre-roll span and the meter active at the
/// requested start determines the requested bar length. Near project origin the
/// result is clamped to the available pre-roll, so the input gate stays aligned.
pub fn count_in_samples_at(
    tempo_map: &TempoMap,
    meter_map: &float_core::MeterMap,
    start_sample: u64,
    bars: u8,
) -> Result<u64, RecordingError> {
    if bars == 0 {
        return Ok(0);
    }
    let start = SampleTime::new(i64::try_from(start_sample).map_err(|_| RecordingError::MidiTime)?)
        .map_err(|_| RecordingError::MidiTime)?;
    let start_beat = tempo_map.sample_to_beat(start);
    let signature = meter_map.time_signature_at(start_beat);
    let ticks = i64::from(bars)
        .saturating_mul(i64::from(signature.numerator()))
        .saturating_mul(float_core::TICKS_PER_QUARTER)
        .saturating_mul(4)
        / i64::from(signature.denominator());
    let pre_roll_beat = BeatTick::new(start_beat.get().saturating_sub(ticks).max(0))
        .map_err(|_| RecordingError::MidiTime)?;
    let pre_roll_sample = tempo_map.beat_to_sample(pre_roll_beat).get().max(0) as u64;
    Ok(start_sample.saturating_sub(pre_roll_sample))
}

impl EngineService {
    /// Imports a finalized temporary WAV into CAS and atomically adds asset and clip.
    pub fn commit_recorded_audio(
        &mut self,
        importer: &float_media::MediaImportService,
        recorded: &RecordedAudio,
        commit: AudioRecordingCommit,
        context: ApplyContext,
    ) -> Result<CommitResult, RecordingError> {
        let imported = importer.import_wav(&recorded.path, commit.media_id)?;
        let len = i64::try_from(recorded.frames)
            .map_err(|_| RecordingError::InvalidConfiguration("recording is too long"))?;
        let start =
            SampleTime::new(i64::try_from(commit.start_sample).map_err(|_| {
                RecordingError::InvalidConfiguration("recording start is too large")
            })?)
            .map_err(|_| RecordingError::InvalidConfiguration("recording start is invalid"))?;
        let batch = Batch::new(
            format!("Record Audio {}", commit.take_number),
            vec![
                Command::AddMediaAsset(AddMediaAsset {
                    asset: imported.asset().clone(),
                }),
                Command::AddClip(AddClip {
                    track: commit.track,
                    clip: commit.clip_id,
                    placement: ClipPlacement::Absolute { start },
                    extent: ClipExtent::Samples { len },
                    content: ClipContent::Audio(
                        AudioClipContent::new(
                            commit.media_id,
                            SampleTime::ZERO,
                            len,
                            StretchMode::None,
                        )
                        .map_err(|_| {
                            RecordingError::InvalidConfiguration("recording clip is invalid")
                        })?,
                    ),
                }),
            ],
        );
        Ok(self.apply_imported_media(imported, batch, context)?)
    }

    /// Atomically commits one recorded MIDI clip and its complete note list.
    pub fn commit_recorded_midi(
        &mut self,
        track: TrackId,
        clip_id: ClipId,
        placement: BeatTick,
        content: MidiClipContent,
        take_number: u32,
        context: ApplyContext,
    ) -> Result<CommitResult, RecordingError> {
        let len = content.local_len;
        let batch = Batch::new(
            format!("Record MIDI {take_number}"),
            vec![Command::AddClip(AddClip {
                track,
                clip: clip_id,
                placement: ClipPlacement::Musical { start: placement },
                extent: ClipExtent::Musical { len },
                content: ClipContent::Midi(content),
            })],
        );
        Ok(self.apply_batch(batch, context)?)
    }
}

#[cfg(test)]
mod input_tests {

    use super::*;

    #[test]
    fn owned_count_in_keeps_original_callback_geometry_and_retained_samples() {
        let path =
            std::env::temp_dir().join(format!("float-owned-gate-{}.wav", uuid::Uuid::new_v4()));
        let session = "owned-count-in".to_owned();
        let mut initial = capture_clock::CaptureBlockMetadata::legacy(0, 4, 1);
        initial.session_id = session.clone();
        initial.stream_epoch = 9;
        initial.device_config_revision = 3;
        let (sink, mut writer) =
            AudioRecordingWriter::create_owned(&path, 48_000, 1, 32, session, &initial).unwrap();
        let gate = AudioCaptureGate::new();
        let mut callback = sink.into_owned_capture_gated_callback(initial.clone(), gate.clone());
        gate.arm(2);
        callback(&[0.1, 0.2, 0.3, 0.4], 0, Some(100));
        callback(&[0.5, 0.6, 0.7, 0.8], 4, Some(200));
        callback(&[], 10, None);
        writer.drain().unwrap();
        let owned = writer.finish_owned().unwrap();
        assert_eq!(owned.metadata.len(), 2);
        assert_eq!(
            (
                owned.metadata[0].capture_frame_start,
                owned.metadata[0].frames,
                owned.metadata[0].adc_monotonic_ns
            ),
            (0, 4, Some(100))
        );
        assert_eq!(
            (
                owned.metadata[1].capture_frame_start,
                owned.metadata[1].frames,
                owned.metadata[1].adc_monotonic_ns,
                owned.metadata[1].missing_frames_before
            ),
            (4, 4, Some(200), 0)
        );
        let mut wav = hound::WavReader::open(&path).unwrap();
        let samples: Vec<f32> = wav.samples::<f32>().map(Result::unwrap).collect();
        assert_eq!(samples, [0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.0, 0.0]);
        assert_eq!(owned.capture_origin_frame, Some(2));
        assert_eq!(
            owned.gaps,
            [capture_clock::CaptureGap {
                start_frame: 6,
                frames: 2,
                reason: capture_clock::CaptureGapReason::TrailingOverrun,
            }]
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn owned_capture_records_exact_trailing_gap_after_overflow_and_empty_watermark() {
        let path =
            std::env::temp_dir().join(format!("float-owned-gap-{}.wav", uuid::Uuid::new_v4()));
        let session = "owned-overflow".to_owned();
        let mut initial = capture_clock::CaptureBlockMetadata::legacy(0, 2, 1);
        initial.session_id = session.clone();
        initial.stream_epoch = 11;
        initial.device_config_revision = 2;
        let (sink, mut writer) =
            AudioRecordingWriter::create_owned(&path, 48_000, 1, 2, session, &initial).unwrap();
        let mut callback = sink.into_owned_callback(initial);
        callback(&[0.1, 0.2], 0, Some(500));
        callback(&[0.3, 0.4], 2, Some(600));
        callback(&[], 6, None);
        writer.drain().unwrap();
        let owned = writer.finish_owned().unwrap();
        assert_eq!(
            owned.gaps,
            [capture_clock::CaptureGap {
                start_frame: 2,
                frames: 4,
                reason: capture_clock::CaptureGapReason::TrailingOverrun,
            }]
        );
        assert_eq!(owned.metadata.len(), 1);
        assert_eq!(
            (
                owned.metadata[0].capture_frame_start,
                owned.metadata[0].frames,
                owned.metadata[0].adc_monotonic_ns
            ),
            (0, 2, Some(500))
        );
        let mut wav = hound::WavReader::open(&path).unwrap();
        let samples: Vec<f32> = wav.samples::<f32>().map(Result::unwrap).collect();
        assert_eq!(samples, [0.1, 0.2, 0.0, 0.0, 0.0, 0.0]);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn owned_writer_failure_keeps_partial_wav_and_metadata_sidecar() {
        let path = std::env::temp_dir().join(format!(
            "float-owned-writer-failure-{}.wav",
            uuid::Uuid::new_v4()
        ));
        let session = "owned-writer-failure".to_owned();
        let mut initial = capture_clock::CaptureBlockMetadata::legacy(0, 2, 1);
        initial.session_id = session.clone();
        initial.stream_epoch = 12;
        initial.device_config_revision = 2;
        let (sink, mut writer) =
            AudioRecordingWriter::create_owned(&path, 48_000, 1, 8, session, &initial).unwrap();
        let mut callback = sink.into_owned_callback(initial);
        callback(&[0.2, 0.4], 0, Some(700));
        writer.fail_drain_after_samples(0);
        assert!(writer.drain().is_err());
        let error = writer.finish_owned().unwrap_err();
        assert!(matches!(error, RecordingError::PartialAudio { .. }));
        assert!(path.exists());
        let sidecar = path.with_extension("capture.json");
        let evidence: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&sidecar).unwrap()).unwrap();
        assert_eq!(evidence["recording_state"], "partial_writer_failure");
        assert_eq!(evidence["metadata"][0]["capture_frame_start"], 0);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(sidecar).unwrap();
    }

    #[test]
    fn audio_capture_gate_skips_only_the_remaining_preroll() {
        let path =
            std::env::temp_dir().join(format!("float-recording-gate-{}.wav", uuid::Uuid::new_v4()));
        let (sink, writer) = AudioRecordingWriter::create(&path, 48_000, 1, 8).unwrap();
        let monitor = sink.monitor();
        let gate = AudioCaptureGate::new();
        let mut callback = sink.into_capture_gated_callback(gate.clone());
        callback(&[1.0, 2.0]);
        assert_eq!(monitor.captured_samples(), 0);
        gate.arm(2);
        callback(&[3.0, 4.0, 5.0, 6.0]);
        assert_eq!(monitor.captured_samples(), 2);
        let recorded = writer.finish().unwrap();
        assert_eq!(recorded.frames, 2);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn two_byte_messages_and_system_rejection() {
        assert_eq!(
            short_midi_event(&[0xc0, 42], 500_000, 48_000)
                .unwrap()
                .sample_offset,
            24_000
        );
        assert_eq!(short_midi_event(&[0xd0, 70], 0, 48_000).unwrap().data2, 0);
        assert!(short_midi_event(&[0x90, 60], 0, 48_000).is_none());
        assert!(short_midi_event(&[0xf0, 1, 2], 0, 48_000).is_none());
        assert!(short_midi_event(&[0x90, 128, 60], 0, 48_000).is_none());
    }

    #[test]
    fn backend_timestamps_map_to_connection_elapsed_and_clamp_backwards_values() {
        let (mut backend_origin, mut elapsed_origin, mut last) = (None, 0, 0);
        assert_eq!(
            normalize_backend_timestamp(
                9_000_000,
                240_000,
                &mut backend_origin,
                &mut elapsed_origin,
                &mut last
            ),
            240_000
        );
        assert_eq!(
            normalize_backend_timestamp(
                9_012_000,
                410_000,
                &mut backend_origin,
                &mut elapsed_origin,
                &mut last
            ),
            252_000,
            "backend event intervals must ignore callback scheduling delay"
        );
        assert_eq!(
            normalize_backend_timestamp(
                9_006_000,
                500_000,
                &mut backend_origin,
                &mut elapsed_origin,
                &mut last
            ),
            252_000,
            "backwards backend timestamps must not move the sample clock backwards"
        );
        assert_eq!(
            normalize_backend_timestamp(
                9_020_000,
                600_000,
                &mut backend_origin,
                &mut elapsed_origin,
                &mut last
            ),
            260_000
        );
    }
    #[test]
    fn count_in_discard_preserves_monitor_and_releases_held_notes() {
        let (mut sink, writer) = MidiRecordingWriter::create(16).unwrap();
        sink.skip_recording_prefix(48_000);
        let (tx, rx) = std::sync::mpsc::channel();
        let monitor = sink
            .live_monitor(move |event| {
                let _ = tx.send(event);
            })
            .unwrap();
        sink.push(MidiInputEvent {
            sample_offset: 24_000,
            status: 0x90,
            data1: 60,
            data2: 90,
        });
        sink.push(MidiInputEvent {
            sample_offset: 72_000,
            status: 0xc0,
            data1: 4,
            data2: 0,
        });
        drop(monitor);
        let monitored: Vec<_> = rx.try_iter().collect();
        assert_eq!(monitored.len(), 3);
        assert_eq!(monitored.last().unwrap().status, 0x80);
        let (recorded, dropped) = writer.finish().unwrap();
        assert_eq!(dropped, 0);
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].sample_offset, 24_000);
    }

    #[test]
    fn live_monitor_retries_rejected_note_off_before_advancing_its_ledger() {
        let (mut sink, _writer) = MidiRecordingWriter::create(8).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let rejected_note_offs = Arc::new(AtomicU64::new(0));
        let callback_rejections = Arc::clone(&rejected_note_offs);
        let monitor = sink
            .live_monitor_fallible(move |event| {
                if event.status & 0xf0 == 0x80
                    && callback_rejections.fetch_add(1, Ordering::Relaxed) < 2
                {
                    return MidiMonitorForwardResult::Retry;
                }
                let _ = tx.send(event);
                MidiMonitorForwardResult::Accepted
            })
            .unwrap();
        let activity = sink.monitor();
        sink.push(MidiInputEvent {
            sample_offset: 0,
            status: 0x90,
            data1: 60,
            data2: 100,
        });
        sink.push(MidiInputEvent {
            sample_offset: 10,
            status: 0x80,
            data1: 60,
            data2: 0,
        });
        let on = rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap();
        let off = rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap();
        drop(monitor);

        assert_eq!(on.status & 0xf0, 0x90);
        assert_eq!(off.status & 0xf0, 0x80);
        assert_eq!(rejected_note_offs.load(Ordering::Relaxed), 3);
        assert_eq!(activity.forward_failures(), 0);
        assert!(
            rx.try_recv().is_err(),
            "accepted note-off must clear the held ledger"
        );
    }

    #[test]
    fn unavailable_monitor_forwarding_records_the_drop_and_cleans_up_held_notes() {
        let (mut sink, _writer) = MidiRecordingWriter::create(8).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let monitor = sink
            .live_monitor_fallible(move |event| {
                if event.status & 0xf0 == 0x80 {
                    return MidiMonitorForwardResult::Unavailable;
                }
                let _ = tx.send(event);
                MidiMonitorForwardResult::Accepted
            })
            .unwrap();
        let activity = sink.monitor();
        sink.push(MidiInputEvent {
            sample_offset: 0,
            status: 0x90,
            data1: 62,
            data2: 100,
        });
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(1))
                .unwrap()
                .status,
            0x90
        );
        sink.push(MidiInputEvent {
            sample_offset: 10,
            status: 0x80,
            data1: 62,
            data2: 0,
        });
        drop(monitor);

        assert_eq!(activity.monitor_dropped_events(), 1);
        assert!(activity.forward_failures() >= 2);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn malformed_and_backwards_injected_events_are_counted_without_failing_monitor_closed() {
        let (mut sink, _writer) = MidiRecordingWriter::create(8).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let monitor = sink
            .live_monitor_fallible(move |event| {
                let _ = tx.send(event);
                MidiMonitorForwardResult::Accepted
            })
            .unwrap();
        let activity = sink.monitor();

        sink.push(MidiInputEvent {
            sample_offset: 0,
            status: 0x90,
            data1: 200,
            data2: 100,
        });
        sink.push(MidiInputEvent {
            sample_offset: 10,
            status: 0x90,
            data1: 60,
            data2: 100,
        });
        sink.push(MidiInputEvent {
            sample_offset: 9,
            status: 0x90,
            data1: 61,
            data2: 100,
        });

        let note_on = rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap();
        assert_eq!(note_on.data1, 60);
        drop(monitor);
        let cleanup = rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap();
        assert_eq!(cleanup.status & 0xf0, 0x80);
        assert_eq!(cleanup.data1, 60);
        assert_eq!(activity.dropped_events(), 2);
        assert_eq!(activity.monitor_dropped_events(), 2);
        assert_eq!(activity.forward_failures(), 0);
    }

    #[test]
    fn timestamped_monitor_preserves_take_origin_and_leading_offset() {
        let (mut sink, _writer) = MidiRecordingWriter::create(8).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let started = std::time::Instant::now();
        let monitor = sink
            .live_monitor_fallible_at_sample_time(1_000, started, move |event| {
                let _ = tx.send((std::time::Instant::now(), event));
                MidiMonitorForwardResult::Accepted
            })
            .unwrap();

        // The first event has a nonzero take-relative timestamp. Waiting before
        // enqueueing must not rebase it to its arrival time.
        std::thread::sleep(std::time::Duration::from_millis(20));
        sink.push(MidiInputEvent {
            sample_offset: 40,
            status: 0x90,
            data1: 60,
            data2: 100,
        });
        sink.push(MidiInputEvent {
            sample_offset: 60,
            status: 0x80,
            data1: 60,
            data2: 0,
        });

        let (first_at, first) = rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap();
        let (second_at, second) = rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap();
        drop(monitor);
        assert_eq!(first.status & 0xf0, 0x90);
        assert_eq!(second.status & 0xf0, 0x80);
        // Overdue callbacks can run back-to-back; check both take-relative deadlines.
        assert!(first_at.duration_since(started) >= std::time::Duration::from_millis(35));
        assert!(
            second_at.duration_since(started) >= std::time::Duration::from_millis(55),
            "first_since_started={:?}, second_since_started={:?}, gap={:?}",
            first_at.duration_since(started),
            second_at.duration_since(started),
            second_at.duration_since(first_at)
        );
    }

    #[test]
    fn timestamped_monitor_sends_past_offsets_immediately_and_keeps_future_deadline() {
        let (mut sink, _writer) = MidiRecordingWriter::create(8).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let started = std::time::Instant::now();
        let monitor = sink
            .live_monitor_fallible_at_sample_time(1_000, started, move |event| {
                let _ = tx.send((std::time::Instant::now(), event));
                MidiMonitorForwardResult::Accepted
            })
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(30));
        let queued_at = std::time::Instant::now();
        sink.push(MidiInputEvent {
            sample_offset: 10,
            status: 0x90,
            data1: 60,
            data2: 100,
        });
        sink.push(MidiInputEvent {
            sample_offset: 60,
            status: 0x80,
            data1: 60,
            data2: 0,
        });

        let (first_at, first) = rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap();
        let (second_at, second) = rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap();
        drop(monitor);
        assert_eq!(first.status & 0xf0, 0x90);
        assert_eq!(second.status & 0xf0, 0x80);
        assert!(first_at.duration_since(queued_at) < std::time::Duration::from_millis(20));
        assert!(second_at.duration_since(started) >= std::time::Duration::from_millis(50));
    }

    #[test]
    fn timestamped_monitor_stop_interrupts_far_future_wait_and_releases_note() {
        let (mut sink, _writer) = MidiRecordingWriter::create(8).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let monitor = sink
            .live_monitor_fallible_with_sample_rate(1_000, move |event| {
                let _ = tx.send(event);
                MidiMonitorForwardResult::Accepted
            })
            .unwrap();
        sink.push(MidiInputEvent {
            sample_offset: 0,
            status: 0x90,
            data1: 60,
            data2: 100,
        });
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(1))
                .unwrap()
                .status
                & 0xf0,
            0x90
        );
        sink.push(MidiInputEvent {
            sample_offset: 100_000,
            status: 0x80,
            data1: 60,
            data2: 0,
        });
        std::thread::sleep(std::time::Duration::from_millis(10));

        let stop_started = std::time::Instant::now();
        drop(monitor);
        assert!(stop_started.elapsed() < std::time::Duration::from_millis(250));
        let cleanup = rx
            .recv_timeout(std::time::Duration::from_millis(250))
            .unwrap();
        assert_eq!(cleanup.status & 0xf0, 0x80);
        assert_eq!(cleanup.data1, 60);
    }

    #[test]
    fn midi_writer_continuously_drains_a_small_ring_without_polling() {
        let (mut sink, writer) = MidiRecordingWriter::create_with_limit(4, 32).unwrap();
        for index in 0..12 {
            sink.push(MidiInputEvent {
                sample_offset: index,
                status: 0xb0,
                data1: 1,
                data2: index as u8,
            });
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while sink.producer.slots() != 4 {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the owned writer must drain during capture, without query_state or finish"
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        // Finish must also retain a final queued event after disconnecting input.
        sink.push(MidiInputEvent {
            sample_offset: 12,
            status: 0x80,
            data1: 60,
            data2: 0,
        });
        drop(sink);
        let (events, dropped) = writer.finish().unwrap();
        assert_eq!(
            events
                .iter()
                .map(|event| event.sample_offset)
                .collect::<Vec<_>>(),
            (0..13).collect::<Vec<_>>()
        );
        assert_eq!(dropped, 0);
    }

    #[test]
    fn midi_retention_cap_drops_are_reported_during_continuous_drain() {
        let (mut sink, writer) = MidiRecordingWriter::create_with_limit(2, 5).unwrap();
        let monitor = sink.monitor();
        for index in 0..12 {
            // Waiting for free space distinguishes retention loss from ring overflow.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while sink.producer.slots() != 2 {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            sink.push(MidiInputEvent {
                sample_offset: index,
                status: 0xb0,
                data1: 1,
                data2: index as u8,
            });
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while monitor.dropped_events() != 7 {
            assert!(
                std::time::Instant::now() < deadline,
                "retention drops must be visible before stop"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        drop(sink);
        let (events, dropped) = writer.finish().unwrap();
        assert_eq!(
            events
                .iter()
                .map(|event| event.sample_offset)
                .collect::<Vec<_>>(),
            (0..5).collect::<Vec<_>>()
        );
        assert_eq!(dropped, 7);
        assert_eq!(monitor.monitor_dropped_events(), 0);
    }

    #[test]
    fn midi_callback_allocates_nothing_with_owned_writer_and_live_monitor() {
        let (mut sink, writer) = MidiRecordingWriter::create(4).unwrap();
        let live = sink.live_monitor(|_| {}).unwrap();
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| {
            for index in 0..128 {
                sink.push(MidiInputEvent {
                    sample_offset: index,
                    status: 0xb0,
                    data1: 1,
                    data2: index as u8,
                });
            }
        });
        assert_eq!(assert_no_alloc::violation_count(), 0);
        drop(sink);
        drop(live);
        writer.finish().unwrap();
    }

    #[test]
    fn dropping_midi_writer_joins_worker_with_input_still_alive() {
        let (sink, writer) = MidiRecordingWriter::create(2).unwrap();
        assert!(!sink.producer.is_abandoned());
        drop(writer);
        assert!(
            sink.producer.is_abandoned(),
            "drop must join, not detach, the consumer"
        );
    }

    #[test]
    fn midi_retention_limit_counts_discarded_events() {
        let (mut sink, writer) = MidiRecordingWriter::create_with_limit(8, 2).unwrap();
        for index in 0..5 {
            sink.push(MidiInputEvent {
                sample_offset: index,
                status: 0xb0,
                data1: 1,
                data2: 2,
            });
        }
        let (events, dropped) = writer.finish().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(dropped, 3);
    }

    #[test]
    fn midi_live_monitor_releases_duplicate_sustained_voices_on_overflow() {
        let (mut sink, _writer) = MidiRecordingWriter::create(8).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (resume_tx, resume_rx) = std::sync::mpsc::channel();
        let callback_count = Arc::new(AtomicU64::new(0));
        let callback_count_worker = Arc::clone(&callback_count);
        let monitor = sink
            .live_monitor_with_capacity(2, move |event| {
                let _ = tx.send(event);
                if callback_count_worker.fetch_add(1, Ordering::Relaxed) == 2 {
                    let _ = entered_tx.send(());
                    let _ = resume_rx.recv();
                }
            })
            .unwrap();
        let activity = sink.monitor();
        sink.push(MidiInputEvent {
            sample_offset: 0,
            status: 0x90,
            data1: 60,
            data2: 90,
        });
        rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap();
        sink.push(MidiInputEvent {
            sample_offset: 1,
            status: 0x90,
            data1: 60,
            data2: 90,
        });
        rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap();
        sink.push(MidiInputEvent {
            sample_offset: 2,
            status: 0xb0,
            data1: 64,
            data2: 127,
        });
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap();
        sink.push(MidiInputEvent {
            sample_offset: 3,
            status: 0x80,
            data1: 60,
            data2: 0,
        });
        sink.push(MidiInputEvent {
            sample_offset: 4,
            status: 0x90,
            data1: 61,
            data2: 90,
        });
        sink.push(MidiInputEvent {
            sample_offset: 5,
            status: 0x90,
            data1: 62,
            data2: 90,
        });
        sink.push(MidiInputEvent {
            sample_offset: 6,
            status: 0x90,
            data1: 63,
            data2: 90,
        });
        sink.push(MidiInputEvent {
            sample_offset: 7,
            status: 0x90,
            data1: 64,
            data2: 90,
        });
        resume_tx.send(()).unwrap();
        drop(monitor);
        assert_eq!(activity.monitor_dropped_events(), 5);
        let monitored: Vec<_> = rx.try_iter().collect();
        assert!(
            monitored
                .iter()
                .any(|event| event.status & 0xf0 == 0xb0 && event.data1 == 64 && event.data2 == 0)
        );
        assert_eq!(
            monitored
                .iter()
                .filter(|event| event.status & 0xf0 == 0x80 && event.data1 == 60)
                .count(),
            2,
            "both same-key voices must be released after sustain is reset"
        );
    }
}
