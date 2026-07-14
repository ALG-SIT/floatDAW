//! Real-time-safe audio and MIDI input capture plus Service-side recording finalization.

use std::collections::HashMap;
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use float_core::{
    AddClip, AddMediaAsset, ApplyContext, AudioClipContent, Batch, BeatTick, ClipContent,
    ClipExtent, ClipId, ClipPlacement, Command, CommitResult, MediaId, MidiClipContent, Note,
    SampleTime, StretchMode, TempoMap, TrackId,
};
use midir::{Ignore, MidiInput, MidiInputConnection};
use rtrb::{Consumer, Producer, RingBuffer};
use thiserror::Error;

use crate::{BackendEvent, EngineService, EngineServiceError};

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
}

/// Runtime capture status exposed to the UI.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RecordingStatus {
    /// Whether capture is currently running.
    pub recording: bool,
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
    /// Total samples dropped by a full input ring.
    pub dropped_samples: u64,
    /// Count-in length in bars (0, 1, or 2).
    pub count_in_bars: u8,
}

/// Lock-free producer owned exclusively by the audio input callback.
pub struct AudioInputSink {
    producer: Producer<f32>,
    dropped: Arc<AtomicU64>,
    peak_bits: Arc<AtomicU32>,
    captured_samples: Arc<AtomicU64>,
}

/// Shared lock-free observation handle for live input UI.
#[derive(Clone)]
pub struct AudioCaptureMonitor {
    dropped: Arc<AtomicU64>,
    peak_bits: Arc<AtomicU32>,
    captured_samples: Arc<AtomicU64>,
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
}

impl AudioInputSink {
    /// Pushes one callback buffer without allocating or locking.
    pub fn push(&mut self, input: &[f32]) {
        let mut peak = 0.0_f32;
        let mut dropped = 0_u64;
        for &sample in input {
            peak = peak.max(sample.abs());
            if self.producer.push(sample).is_err() {
                dropped = dropped.saturating_add(1);
            } else {
                self.captured_samples.fetch_add(1, Ordering::Relaxed);
            }
        }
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
        }
    }

    /// Converts this producer into the backend's RT callback.
    pub fn into_callback(mut self) -> crate::RtInputCallback {
        Box::new(move |input| self.push(input))
    }

    /// Converts this producer into a callback that discards an exact count-in prefix.
    pub fn into_gated_callback(mut self, mut samples_to_skip: u64) -> crate::RtInputCallback {
        Box::new(move |input| {
            let skipped =
                usize::try_from(samples_to_skip.min(input.len() as u64)).unwrap_or(input.len());
            samples_to_skip = samples_to_skip.saturating_sub(skipped as u64);
            self.push(&input[skipped..]);
        })
    }
}

/// Service-side disk writer draining the audio capture ring.
pub struct AudioRecordingWriter {
    consumer: Consumer<f32>,
    writer: hound::WavWriter<BufWriter<File>>,
    channels: u16,
    samples_written: u64,
    dropped: Arc<AtomicU64>,
    reported_drops: u64,
    peak_bits: Arc<AtomicU32>,
    path: PathBuf,
}

impl AudioRecordingWriter {
    /// Creates a bounded input ring and temporary float WAV writer before capture starts.
    pub fn create(
        path: impl AsRef<Path>,
        sample_rate: u32,
        channels: u16,
        ring_samples: usize,
    ) -> Result<(AudioInputSink, Self), RecordingError> {
        if sample_rate == 0 || channels == 0 || ring_samples == 0 {
            return Err(RecordingError::InvalidConfiguration(
                "sample rate, channels, and ring capacity must be non-zero",
            ));
        }
        let (producer, consumer) = RingBuffer::new(ring_samples);
        let dropped = Arc::new(AtomicU64::new(0));
        let peak_bits = Arc::new(AtomicU32::new(0));
        let captured_samples = Arc::new(AtomicU64::new(0));
        let path = path.as_ref().to_path_buf();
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
                dropped: Arc::clone(&dropped),
                peak_bits: Arc::clone(&peak_bits),
                captured_samples,
            },
            Self {
                consumer,
                writer,
                channels,
                samples_written: 0,
                dropped,
                reported_drops: 0,
                peak_bits,
                path,
            },
        ))
    }

    /// Drains all currently available samples to disk on the Service thread.
    pub fn drain(&mut self) -> Result<usize, RecordingError> {
        let mut count = 0;
        while let Ok(sample) = self.consumer.pop() {
            self.writer.write_sample(sample)?;
            count += 1;
        }
        self.samples_written = self.samples_written.saturating_add(count as u64);
        Ok(count)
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
    pub fn finish(mut self) -> Result<RecordedAudio, RecordingError> {
        self.drain()?;
        self.writer.finalize()?;
        Ok(RecordedAudio {
            path: self.path,
            frames: self.samples_written / u64::from(self.channels),
            channels: self.channels,
            dropped_samples: self.dropped.load(Ordering::Acquire),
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
    dropped: Arc<AtomicU64>,
    received_note: Arc<AtomicU32>,
    latest_sample: Arc<AtomicU64>,
}

/// Shared lock-free MIDI activity observation handle.
#[derive(Clone)]
pub struct MidiCaptureMonitor {
    dropped: Arc<AtomicU64>,
    received_note: Arc<AtomicU32>,
    latest_sample: Arc<AtomicU64>,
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
}

impl MidiInputSink {
    /// Pushes one already timestamped short MIDI message without allocation or locking.
    pub fn push(&mut self, event: MidiInputEvent) {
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

    /// Returns a lock-free MIDI activity monitor.
    pub fn monitor(&self) -> MidiCaptureMonitor {
        MidiCaptureMonitor {
            dropped: Arc::clone(&self.dropped),
            received_note: Arc::clone(&self.received_note),
            latest_sample: Arc::clone(&self.latest_sample),
        }
    }
}

/// Service-side MIDI ring consumer.
pub struct MidiRecordingWriter {
    consumer: Consumer<MidiInputEvent>,
    events: Vec<MidiInputEvent>,
    dropped: Arc<AtomicU64>,
}

impl MidiRecordingWriter {
    /// Creates a bounded MIDI input ring.
    pub fn create(capacity: usize) -> Result<(MidiInputSink, Self), RecordingError> {
        if capacity == 0 {
            return Err(RecordingError::InvalidConfiguration(
                "MIDI ring capacity must be non-zero",
            ));
        }
        let (producer, consumer) = RingBuffer::new(capacity);
        let dropped = Arc::new(AtomicU64::new(0));
        Ok((
            MidiInputSink {
                producer,
                dropped: Arc::clone(&dropped),
                received_note: Arc::new(AtomicU32::new(u32::MAX)),
                latest_sample: Arc::new(AtomicU64::new(0)),
            },
            Self {
                consumer,
                events: Vec::with_capacity(capacity),
                dropped,
            },
        ))
    }

    /// Drains received events outside the MIDI callback.
    pub fn drain(&mut self) {
        while let Ok(event) = self.consumer.pop() {
            self.events.push(event);
        }
    }

    /// Finishes capture and returns events in callback order.
    pub fn finish(mut self) -> (Vec<MidiInputEvent>, u64) {
        self.drain();
        (self.events, self.dropped.load(Ordering::Acquire))
    }
}

/// RAII MIDI input connection backed by `midir`.
pub struct MidiInputStream {
    _connection: MidiInputConnection<()>,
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
    let connection = input
        .connect(
            port,
            "float-record",
            move |timestamp_us, message, _| {
                if message.len() >= 3 {
                    sink.push(MidiInputEvent {
                        sample_offset: timestamp_us.saturating_mul(u64::from(sample_rate))
                            / 1_000_000,
                        status: message[0],
                        data1: message[1],
                        data2: message[2],
                    });
                }
            },
            (),
        )
        .map_err(|error| RecordingError::Midi(error.to_string()))?;
    Ok(MidiInputStream {
        _connection: connection,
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
    let mut active: HashMap<(u8, u8), (u64, u8)> = HashMap::new();
    let mut notes = Vec::new();
    for event in events {
        let channel = event.status & 0x0f;
        match event.status & 0xf0 {
            0x90 if event.data2 != 0 => {
                active.insert((channel, event.data1), (event.sample_offset, event.data2));
            }
            0x80 | 0x90 => {
                if let Some((on, velocity)) = active.remove(&(channel, event.data1)) {
                    notes.push(note_from_samples(
                        on,
                        event.sample_offset.max(on + 1),
                        record_start_sample,
                        tempo_map,
                        event.data1,
                        velocity,
                    )?);
                }
            }
            _ => {}
        }
    }
    for ((_, key), (on, velocity)) in active {
        notes.push(note_from_samples(
            on,
            stop_sample_offset.max(on + 1),
            record_start_sample,
            tempo_map,
            key,
            velocity,
        )?);
    }
    notes.sort_by_key(|note| (note.start, note.key));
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
            events: Vec::new(),
            local_start: BeatTick::ZERO,
            local_len: len,
        },
    ))
}

fn note_from_samples(
    on: u64,
    off: u64,
    start: u64,
    tempo_map: &TempoMap,
    key: u8,
    velocity: u8,
) -> Result<Note, RecordingError> {
    let to_tick = |offset: u64| -> Result<i64, RecordingError> {
        let absolute = start.saturating_add(offset);
        let sample =
            SampleTime::new(i64::try_from(absolute).map_err(|_| RecordingError::MidiTime)?)
                .map_err(|_| RecordingError::MidiTime)?;
        Ok(tempo_map.sample_to_beat(sample).get())
    };
    let origin = to_tick(0)?;
    let on_tick = to_tick(on)?.saturating_sub(origin);
    let off_tick = to_tick(off)?.saturating_sub(origin);
    Ok(Note {
        start: BeatTick::new(on_tick).map_err(|_| RecordingError::MidiTime)?,
        len: BeatTick::new(off_tick.saturating_sub(on_tick).max(1))
            .map_err(|_| RecordingError::MidiTime)?,
        key,
        velocity,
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
