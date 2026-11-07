//! v3.3 §4 preallocated Service-to-RT SetParam event queue.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

use float_core::{InstanceId, TrackId};
use rtrb::{Consumer, Producer, PushError, RingBuffer};
use thiserror::Error;
use uuid::Uuid;

/// v3.3 §4 Phase 0 RT-settable track parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RtTrackParameter {
    /// Track gain in decibels.
    GainDb,
    /// Normalized balance pan in `[-1, 1]`.
    Pan,
}

/// BuiltIn plug-in parameter address carried without heap-owned strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RtPluginParameter {
    /// EQ low shelf gain.
    EqLowGainDb,
    /// EQ mid gain.
    EqMidGainDb,
    /// EQ mid center frequency.
    EqMidFrequencyHz,
    /// EQ high shelf gain.
    EqHighGainDb,
    /// Compressor threshold.
    CompressorThresholdDb,
    /// Compressor ratio.
    CompressorRatio,
    /// Compressor attack.
    CompressorAttackMs,
    /// Compressor release.
    CompressorReleaseMs,
    /// Compressor makeup gain.
    CompressorMakeupGainDb,
    /// Any other registered built-in parameter, addressed by an allocation-free stable code.
    BuiltinParamId(u8),
    /// Backend-neutral CLAP parameter id.
    ClapParamId(u32),
    /// Backend-neutral VST3 parameter id.
    Vst3ParamId(u32),
    /// Backend-neutral Audio Unit parameter id.
    AuParamId(u32),
}

impl RtPluginParameter {
    pub(crate) fn builtin_id(self) -> Option<&'static str> {
        match self {
            Self::EqLowGainDb => Some("low_gain_db"),
            Self::EqMidGainDb => Some("mid_gain_db"),
            Self::EqMidFrequencyHz => Some("mid_frequency_hz"),
            Self::EqHighGainDb => Some("high_gain_db"),
            Self::CompressorThresholdDb => Some("threshold_db"),
            Self::CompressorRatio => Some("ratio"),
            Self::CompressorAttackMs => Some("attack_ms"),
            Self::CompressorReleaseMs => Some("release_ms"),
            Self::CompressorMakeupGainDb => Some("makeup_gain_db"),
            Self::BuiltinParamId(id) => builtin_parameter_name(id),
            Self::ClapParamId(_) | Self::Vst3ParamId(_) | Self::AuParamId(_) => None,
        }
    }

    /// Resolves a registered built-in parameter without retaining a heap-owned string in RT.
    pub fn from_builtin_id(id: &str) -> Option<Self> {
        builtin_parameter_code(id).map(Self::BuiltinParamId)
    }
}

/// Manual-write interaction with an active automation lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutomationWrite {
    /// Begin or update a temporary touch override.
    Touch,
    /// Release touch and resume lane evaluation.
    TouchEnd,
    /// Begin or update a latched override.
    Latch,
    /// End the gesture while retaining the latched value.
    LatchEnd,
    /// Suspend lane evaluation at the supplied manual value.
    Suspend,
    /// Resume lane evaluation.
    Resume,
    /// Apply a committed project parameter without changing automation write state.
    Commit,
}

/// v3.3 §4 minimal Phase 0 processor event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RtEvent {
    /// Set one track parameter at a block-local sample.
    SetParam {
        /// Direct compiled-track target.
        track: TrackId,
        /// Parameter to update.
        parameter: RtTrackParameter,
        /// New finite value.
        value: f64,
        /// Optional touch, latch, or suspend behavior for an active track lane.
        write: Option<AutomationWrite>,
    },
    /// Set one BuiltIn parameter at a block-local sample.
    SetPluginParam {
        /// Stable effect instance target.
        instance: InstanceId,
        /// Allocation-free BuiltIn parameter address.
        parameter: RtPluginParameter,
        /// Display-domain parameter value.
        value: f64,
        /// Touch, latch, or suspend behavior.
        write: AutomationWrite,
    },
    /// Audition one exact instrument instance inside the audio callback.
    InstrumentNote {
        /// Stable instrument instance target.
        instance: InstanceId,
        /// Seven-bit MIDI key.
        note: u8,
        /// Seven-bit velocity; zero releases the audition note.
        velocity: u8,
    },
    /// A short channel message preserving the input channel and program selection.
    MidiChannelMessage {
        /// Direct compiled-track target.
        track: TrackId,
        /// MIDI channel status byte.
        status: u8,
        /// First seven-bit data byte.
        data1: u8,
        /// Second seven-bit data byte, zero for two-byte messages.
        data2: u8,
    },
    /// MIDI note-on at a block-local sample.
    NoteOn {
        /// Direct compiled-track target.
        track: TrackId,
        /// MIDI key number.
        key: u8,
        /// MIDI note-on velocity.
        velocity: u8,
    },
    /// MIDI note-off at a block-local sample.
    NoteOff {
        /// Direct compiled-track target.
        track: TrackId,
        /// MIDI key number.
        key: u8,
    },
    /// Fourteen-bit MIDI pitch bend for one track.
    PitchBend {
        /// Direct compiled-track target.
        track: TrackId,
        /// Bend value in `0..=16383`, centered at 8192.
        value: u16,
    },
    /// Seven-bit MIDI control change for one track.
    ControlChange {
        /// Direct compiled-track target.
        track: TrackId,
        /// Controller number.
        controller: u8,
        /// Controller value.
        value: u8,
    },
    /// Seven-bit MIDI channel pressure for one track.
    ChannelPressure {
        /// Direct compiled-track target.
        track: TrackId,
        /// Pressure value.
        value: u8,
    },
}

/// v3.3 §4 event already converted to a callback-local offset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockEvent {
    /// Offset satisfying `0 <= sample_offset < block_frames`.
    pub sample_offset: u32,
    /// Event applied before rendering that sample.
    pub event: RtEvent,
}

/// Service-side event positioned on the absolute project timeline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScheduledEvent {
    /// Absolute project sample at which the event takes effect.
    pub absolute_sample: u64,
    /// Event payload.
    pub event: RtEvent,
}

/// Converts events in one half-open callback block to block-local offsets.
///
/// Events before or after the block are left for another block. Input order is
/// preserved for events at the same sample.
pub fn scheduled_events_for_block(
    block_start: u64,
    block_frames: u32,
    events: &[ScheduledEvent],
) -> Vec<BlockEvent> {
    let block_end = block_start.saturating_add(u64::from(block_frames));
    events
        .iter()
        .filter(|event| (block_start..block_end).contains(&event.absolute_sample))
        .map(|event| BlockEvent {
            sample_offset: u32::try_from(event.absolute_sample - block_start)
                .expect("offset is bounded by block_frames"),
            event: event.event,
        })
        .collect()
}

/// Errors raised before an event enters the fixed-capacity SPSC queue.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum EventQueueError {
    /// Parameter events are unavailable in the strict supported profile.
    #[error("parameter events are unsupported in the strict supported profile")]
    UnsupportedProfile,
    /// The event offset was outside the destination block.
    #[error("sample offset {sample_offset} is outside block length {block_frames}")]
    OffsetOutOfRange {
        /// Rejected offset.
        sample_offset: u32,
        /// Destination block length.
        block_frames: u32,
    },
    /// A SetParam value was non-finite or outside its typed range.
    #[error("invalid SetParam value {value} for {parameter:?}")]
    InvalidValue {
        /// Parameter being changed.
        parameter: RtTrackParameter,
        /// Rejected value.
        value: f64,
    },
    /// A plug-in parameter event contained a non-finite value.
    #[error("invalid plug-in parameter value {value}")]
    InvalidPluginValue {
        /// Rejected value.
        value: f64,
    },
    /// The live MIDI payload is not a supported seven-bit channel message.
    #[error("invalid live MIDI channel message")]
    InvalidMidiMessage,
    /// Every preallocated per-parameter overflow mailbox was assigned.
    #[error("RT event overflow mailboxes are exhausted")]
    OverflowMailboxesExhausted,
}

/// Sender-private identity shadow, not a copy or scan of consumer-owned payloads.
/// MIDI without an exact instance retains the prior conservative global fence.
#[derive(Clone, Copy)]
enum PendingControlTarget {
    None,
    Instance(InstanceId),
    All,
}

impl PendingControlTarget {
    fn of(event: RtEvent) -> Self {
        match event {
            RtEvent::SetParam { .. } => Self::None,
            RtEvent::SetPluginParam { instance, .. } | RtEvent::InstrumentNote { instance, .. } => {
                Self::Instance(instance)
            }
            _ => Self::All,
        }
    }
    fn affects(self, instance: InstanceId) -> bool {
        matches!(self, Self::All) || matches!(self, Self::Instance(target) if target == instance)
    }
}

/// Service-side producer for v3.3 §4 block events.
pub struct RtEventSender {
    producer: Producer<BlockEvent>,
    strict_supported_profile: bool,
    fifo_targets: Box<[PendingControlTarget]>,
    fifo_next: usize,
    overflow: Arc<[LatestSetParamSlot]>,
    overflow_generation: Arc<AtomicU64>,
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RtEventSenderSnapshot {
    pub(crate) fifo_occupied: usize,
    fifo_next: usize,
    fifo_targets: Vec<(u8, Option<InstanceId>)>,
    overflow_generation: u64,
    overflow: Vec<OverflowSlotSnapshot>,
}

#[cfg(test)]
#[derive(Clone, Debug, PartialEq)]
struct OverflowSlotSnapshot {
    acknowledged: u64,
    state: u8,
    sequence: u64,
    sample_offset: u32,
    target_high: u64,
    target_low: u64,
    event_kind: u8,
    parameter: u64,
    write: u8,
    value_bits: u64,
}

impl RtEventSender {
    // The caller must ensure no callback executes during these loads.
    #[cfg(test)]
    pub(crate) fn snapshot_for_test(&self) -> RtEventSenderSnapshot {
        RtEventSenderSnapshot {
            fifo_occupied: self.fifo_targets.len() - self.producer.slots(),
            fifo_next: self.fifo_next,
            fifo_targets: self
                .fifo_targets
                .iter()
                .map(|target| match target {
                    PendingControlTarget::None => (0, None),
                    PendingControlTarget::Instance(instance) => (1, Some(*instance)),
                    PendingControlTarget::All => (2, None),
                })
                .collect(),
            overflow_generation: self.overflow_generation.load(Ordering::Acquire),
            overflow: self
                .overflow
                .iter()
                .map(|slot| OverflowSlotSnapshot {
                    acknowledged: slot.acknowledged.load(Ordering::Acquire),
                    state: slot.state.load(Ordering::Acquire),
                    sequence: slot.sequence.load(Ordering::Acquire),
                    sample_offset: slot.sample_offset.load(Ordering::Relaxed),
                    target_high: slot.target_high.load(Ordering::Relaxed),
                    target_low: slot.target_low.load(Ordering::Relaxed),
                    event_kind: slot.event_kind.load(Ordering::Relaxed),
                    parameter: slot.parameter.load(Ordering::Relaxed),
                    write: slot.write.load(Ordering::Relaxed),
                    value_bits: slot.value_bits.load(Ordering::Relaxed),
                })
                .collect(),
        }
    }

    /// Enqueues one validated event for the next callback block.
    pub fn send(&mut self, block_frames: u32, event: BlockEvent) -> Result<(), EventQueueError> {
        if self.strict_supported_profile
            && matches!(
                event.event,
                RtEvent::SetParam { .. } | RtEvent::SetPluginParam { .. }
            )
        {
            return Err(EventQueueError::UnsupportedProfile);
        }
        self.send_validated(block_frames, event)
    }

    // Crate-private: Music Service has already checked the compiled target,
    // active lane, catalog range and fixed latency boundary. Public raw send
    // remains closed for semantic profiles.
    pub(crate) fn send_validated(
        &mut self,
        block_frames: u32,
        event: BlockEvent,
    ) -> Result<(), EventQueueError> {
        if event.sample_offset >= block_frames {
            return Err(EventQueueError::OffsetOutOfRange {
                sample_offset: event.sample_offset,
                block_frames,
            });
        }
        if let RtEvent::MidiChannelMessage {
            status,
            data1,
            data2,
            ..
        } = event.event
            && (!matches!(status & 0xf0, 0x80 | 0x90 | 0xb0 | 0xc0 | 0xd0 | 0xe0)
                || data1 > 127
                || data2 > 127)
        {
            return Err(EventQueueError::InvalidMidiMessage);
        }
        if let RtEvent::InstrumentNote { note, velocity, .. } = event.event
            && (note > 127 || velocity > 127)
        {
            return Err(EventQueueError::InvalidMidiMessage);
        }
        match event.event {
            RtEvent::SetParam {
                parameter,
                value,
                write,
                ..
            } if !value.is_finite()
                || (parameter == RtTrackParameter::GainDb
                    && !matches!(
                        write,
                        Some(
                            AutomationWrite::TouchEnd
                                | AutomationWrite::Resume
                                | AutomationWrite::LatchEnd
                        )
                    )
                    && !float_core::is_track_gain_db_valid(value))
                || (parameter == RtTrackParameter::Pan && !(-1.0..=1.0).contains(&value)) =>
            {
                return Err(EventQueueError::InvalidValue { parameter, value });
            }
            RtEvent::SetParam { .. } => {}
            RtEvent::SetPluginParam { value, .. } if !value.is_finite() => {
                return Err(EventQueueError::InvalidPluginValue { value });
            }
            RtEvent::SetPluginParam { .. } => {}
            RtEvent::InstrumentNote { .. }
            | RtEvent::NoteOn { .. }
            | RtEvent::NoteOff { .. }
            | RtEvent::PitchBend { .. }
            | RtEvent::ControlChange { .. }
            | RtEvent::MidiChannelMessage { .. }
            | RtEvent::ChannelPressure { .. } => {}
        }
        match self.producer.push(event) {
            Ok(()) => {
                self.fifo_targets[self.fifo_next] = PendingControlTarget::of(event.event);
                self.fifo_next = (self.fifo_next + 1) % self.fifo_targets.len();
                Ok(())
            }
            Err(PushError::Full(event)) => {
                if matches!(
                    event.event,
                    RtEvent::InstrumentNote { .. }
                        | RtEvent::NoteOn { .. }
                        | RtEvent::NoteOff { .. }
                        | RtEvent::PitchBend { .. }
                        | RtEvent::ControlChange { .. }
                        | RtEvent::MidiChannelMessage { .. }
                        | RtEvent::ChannelPressure { .. }
                ) {
                    return Err(EventQueueError::OverflowMailboxesExhausted);
                }
                publish_overflow(&self.overflow, event)?;
                self.overflow_generation.fetch_add(1, Ordering::Release);
                Ok(())
            }
        }
    }

    pub(crate) fn restrict_parameter_events(&mut self) {
        self.strict_supported_profile = true;
    }

    /// Preflights an ordered commit without using overflow mailboxes. Older
    /// coalesced writes must drain first, or they could override this commit.
    pub(crate) fn can_send_committed_batch(&self, count: usize) -> bool {
        self.available_slots() >= count
            && (count == 0
                || self.overflow.iter().all(|slot| {
                    slot.sequence.load(Ordering::Acquire)
                        == slot.acknowledged.load(Ordering::Acquire)
                }))
    }

    /// Whether the FIFO and all coalesced parameter mailboxes have been consumed.
    /// Callers capturing vendor state must also exclude an active callback.
    pub(crate) fn is_empty(&self) -> bool {
        self.producer.slots() == self.producer.buffer().capacity()
            && self.overflow.iter().all(|slot| {
                slot.sequence.load(Ordering::Acquire) == slot.acknowledged.load(Ordering::Acquire)
            })
    }

    /// Exact accepted FIFO/overflow membership for this instance. This is only
    /// the host queue fence: backend acceptance is NOT successful DSP application.
    /// The caller must additionally exclude callbacks and validate backend receipts.
    pub(crate) fn has_pending_for(&self, instance: InstanceId) -> bool {
        if self.is_empty() {
            return false;
        }
        let capacity = self.fifo_targets.len();
        // slots() acquires the consumer head. A stale head only overestimates
        // occupancy. Only this producer writes the shadow or advances fifo_next;
        // consumed cells cannot be reused until rtrb releases them.
        let occupied = capacity - self.producer.slots();
        (0..occupied).any(|distance| {
            self.fifo_targets[(self.fifo_next + capacity - 1 - distance) % capacity]
                .affects(instance)
        }) || self.overflow.iter().any(|slot| {
            slot.state.load(Ordering::Acquire) == 2
                && slot.event_kind.load(Ordering::Relaxed) == 1
                && slot.target_high.load(Ordering::Relaxed)
                    == (instance.as_uuid().as_u128() >> 64) as u64
                && slot.target_low.load(Ordering::Relaxed) == instance.as_uuid().as_u128() as u64
                && slot.sequence.load(Ordering::Acquire)
                    != slot.acknowledged.load(Ordering::Acquire)
        })
    }

    /// Returns currently available queue slots.
    pub fn available_slots(&self) -> usize {
        self.producer.slots()
    }
}

pub(crate) struct RtEventReceiver {
    consumer: Consumer<BlockEvent>,
    overflow: Arc<[LatestSetParamSlot]>,
    overflow_generation: Arc<AtomicU64>,
    overflow_cache: Option<(usize, u64, BlockEvent)>,
    consumed_overflow_sequences: Vec<u64>,
    observed_overflow_generation: u64,
    overflow_scan_needed: bool,
    expired_fifo: usize,
    expired_overflow_sequences: Vec<u64>,
}

impl RtEventReceiver {
    // Called once after the whole callback, not after each internal graph
    // chunk. Retained controls have missed their admitted callback; replay them
    // at zero next time, even if that callback is shorter. Snapshot each
    // mailbox sequence so a concurrent newer overwrite is not aged with it.
    pub(crate) fn finish_callback(&mut self) {
        self.expired_fifo = self.consumer.slots();
        for (expired, slot) in self
            .expired_overflow_sequences
            .iter_mut()
            .zip(self.overflow.iter())
        {
            *expired = slot.sequence.load(Ordering::Acquire);
        }
        self.overflow_cache = None;
        self.overflow_scan_needed = true;
    }

    fn queued_head(&self) -> Option<BlockEvent> {
        self.consumer.peek().copied().ok().map(|mut event| {
            if self.expired_fifo != 0 {
                event.sample_offset = 0;
            }
            event
        })
    }

    fn expired_overflow_precedes_refill(&self) -> bool {
        self.expired_fifo == 0
            && self.overflow_cache.is_some_and(|(slot, sequence, _)| {
                sequence <= self.expired_overflow_sequences[slot]
            })
    }

    pub(crate) fn peek(&mut self) -> Option<BlockEvent> {
        self.refresh_overflow_cache();
        let queued = self.queued_head();
        match (queued, self.overflow_cache.map(|(_, _, event)| event)) {
            (Some(queued), Some(overflow))
                if overflow.sample_offset < queued.sample_offset
                    || self.expired_overflow_precedes_refill() =>
            {
                Some(overflow)
            }
            (Some(queued), _) => Some(queued),
            (None, overflow) => overflow,
        }
    }

    pub(crate) fn pop(&mut self) -> Option<BlockEvent> {
        self.refresh_overflow_cache();
        let queued = self.queued_head();
        let use_overflow = match (queued, self.overflow_cache.map(|(_, _, event)| event)) {
            (Some(queued), Some(overflow)) => {
                overflow.sample_offset < queued.sample_offset
                    || self.expired_overflow_precedes_refill()
            }
            (None, Some(_)) => true,
            _ => false,
        };
        if use_overflow {
            let (slot, sequence, event) = self
                .overflow_cache
                .take()
                .expect("overflow cache must exist");
            self.consumed_overflow_sequences[slot] = sequence;
            self.overflow[slot]
                .acknowledged
                .store(sequence, Ordering::Release);
            self.overflow_scan_needed = true;
            Some(event)
        } else {
            self.consumer.pop().ok().map(|mut event| {
                if self.expired_fifo != 0 {
                    self.expired_fifo -= 1;
                    event.sample_offset = 0;
                }
                event
            })
        }
    }

    fn refresh_overflow_cache(&mut self) {
        let generation = self.overflow_generation.load(Ordering::Acquire);
        if generation != self.observed_overflow_generation {
            self.observed_overflow_generation = generation;
            self.overflow_cache = None;
            self.overflow_scan_needed = true;
        }
        if self.overflow_cache.is_some() || !self.overflow_scan_needed {
            return;
        }
        self.overflow_cache = self
            .overflow
            .iter()
            .enumerate()
            .filter_map(|(slot, mailbox)| {
                mailbox
                    .load_after(self.consumed_overflow_sequences[slot])
                    .map(|(sequence, mut event)| {
                        if sequence <= self.expired_overflow_sequences[slot] {
                            event.sample_offset = 0;
                        }
                        (slot, sequence, event)
                    })
            })
            .min_by_key(|(_, _, event)| event.sample_offset);
        if self.overflow_cache.is_none() {
            self.overflow_scan_needed = false;
        }
    }
}

pub(crate) fn event_queue(capacity: usize) -> (RtEventSender, RtEventReceiver) {
    let capacity = capacity.max(1);
    let (producer, consumer) = RingBuffer::new(capacity);
    let overflow: Arc<[LatestSetParamSlot]> = (0..capacity)
        .map(|_| LatestSetParamSlot::new())
        .collect::<Vec<_>>()
        .into();
    let overflow_generation = Arc::new(AtomicU64::new(0));
    (
        RtEventSender {
            producer,
            strict_supported_profile: false,
            fifo_targets: vec![PendingControlTarget::None; capacity].into_boxed_slice(),
            fifo_next: 0,
            overflow: Arc::clone(&overflow),
            overflow_generation: Arc::clone(&overflow_generation),
        },
        RtEventReceiver {
            consumer,
            overflow,
            overflow_generation,
            overflow_cache: None,
            consumed_overflow_sequences: vec![0; capacity],
            observed_overflow_generation: 0,
            overflow_scan_needed: false,
            expired_fifo: 0,
            expired_overflow_sequences: vec![0; capacity],
        },
    )
}

struct LatestSetParamSlot {
    acknowledged: AtomicU64,
    state: AtomicU8,
    sequence: AtomicU64,
    sample_offset: AtomicU32,
    target_high: AtomicU64,
    target_low: AtomicU64,
    event_kind: AtomicU8,
    parameter: AtomicU64,
    write: AtomicU8,
    value_bits: AtomicU64,
}

impl LatestSetParamSlot {
    const fn new() -> Self {
        Self {
            acknowledged: AtomicU64::new(0),
            state: AtomicU8::new(0),
            sequence: AtomicU64::new(0),
            sample_offset: AtomicU32::new(0),
            target_high: AtomicU64::new(0),
            target_low: AtomicU64::new(0),
            event_kind: AtomicU8::new(0),
            parameter: AtomicU64::new(0),
            write: AtomicU8::new(0),
            value_bits: AtomicU64::new(0),
        }
    }

    fn matches(&self, key: OverflowKey) -> bool {
        self.state.load(Ordering::Acquire) == 2
            && self.target_high.load(Ordering::Relaxed) == (key.target >> 64) as u64
            && self.target_low.load(Ordering::Relaxed) == key.target as u64
            && self.event_kind.load(Ordering::Relaxed) == key.event_kind
            && self.parameter.load(Ordering::Relaxed) == key.parameter
    }

    fn try_claim(&self, key: OverflowKey) -> bool {
        if self
            .state
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        self.target_high
            .store((key.target >> 64) as u64, Ordering::Relaxed);
        self.target_low.store(key.target as u64, Ordering::Relaxed);
        self.event_kind.store(key.event_kind, Ordering::Relaxed);
        self.parameter.store(key.parameter, Ordering::Relaxed);
        self.state.store(2, Ordering::Release);
        true
    }

    fn publish(&self, event: BlockEvent) {
        let (value, write) = match event.event {
            RtEvent::SetParam { value, write, .. } => (value, write.map_or(u8::MAX, write_code)),
            RtEvent::SetPluginParam { value, write, .. } => (value, write_code(write)),
            RtEvent::InstrumentNote { .. }
            | RtEvent::NoteOn { .. }
            | RtEvent::NoteOff { .. }
            | RtEvent::PitchBend { .. }
            | RtEvent::ControlChange { .. }
            | RtEvent::MidiChannelMessage { .. }
            | RtEvent::ChannelPressure { .. } => return,
        };
        self.sequence.fetch_add(1, Ordering::AcqRel);
        self.sample_offset
            .store(event.sample_offset, Ordering::Relaxed);
        self.value_bits.store(value.to_bits(), Ordering::Relaxed);
        self.write.store(write, Ordering::Relaxed);
        self.sequence.fetch_add(1, Ordering::Release);
    }

    fn load_after(&self, consumed_sequence: u64) -> Option<(u64, BlockEvent)> {
        if self.state.load(Ordering::Acquire) != 2 {
            return None;
        }
        let before = self.sequence.load(Ordering::Acquire);
        if before == 0 || before == consumed_sequence || !before.is_multiple_of(2) {
            return None;
        }
        let sample_offset = self.sample_offset.load(Ordering::Relaxed);
        let target_high = self.target_high.load(Ordering::Relaxed);
        let target_low = self.target_low.load(Ordering::Relaxed);
        let event_kind = self.event_kind.load(Ordering::Relaxed);
        let parameter = self.parameter.load(Ordering::Relaxed);
        let write = self.write.load(Ordering::Relaxed);
        let value_bits = self.value_bits.load(Ordering::Relaxed);
        let after = self.sequence.load(Ordering::Acquire);
        if before != after || !after.is_multiple_of(2) {
            return None;
        }
        let target = ((target_high as u128) << 64) | target_low as u128;
        let event = if event_kind == 0 {
            RtEvent::SetParam {
                track: TrackId::from_uuid(Uuid::from_u128(target)),
                parameter: if parameter == 0 {
                    RtTrackParameter::GainDb
                } else {
                    RtTrackParameter::Pan
                },
                value: f64::from_bits(value_bits),
                write: if write == u8::MAX {
                    None
                } else {
                    Some(write_from_code(write)?)
                },
            }
        } else {
            RtEvent::SetPluginParam {
                instance: InstanceId::from_uuid(Uuid::from_u128(target)),
                parameter: plugin_parameter_from_code(parameter)?,
                value: f64::from_bits(value_bits),
                write: write_from_code(write)?,
            }
        };
        Some((
            after,
            BlockEvent {
                sample_offset,
                event,
            },
        ))
    }
}

#[derive(Clone, Copy)]
struct OverflowKey {
    target: u128,
    event_kind: u8,
    parameter: u64,
}

fn overflow_key(event: BlockEvent) -> Option<OverflowKey> {
    match event.event {
        RtEvent::SetParam {
            track, parameter, ..
        } => Some(OverflowKey {
            target: track.as_uuid().as_u128(),
            event_kind: 0,
            parameter: match parameter {
                RtTrackParameter::GainDb => 0,
                RtTrackParameter::Pan => 1,
            },
        }),
        RtEvent::SetPluginParam {
            instance,
            parameter,
            ..
        } => Some(OverflowKey {
            target: instance.as_uuid().as_u128(),
            event_kind: 1,
            parameter: plugin_parameter_code(parameter),
        }),
        RtEvent::InstrumentNote { .. }
        | RtEvent::NoteOn { .. }
        | RtEvent::NoteOff { .. }
        | RtEvent::PitchBend { .. }
        | RtEvent::ControlChange { .. }
        | RtEvent::MidiChannelMessage { .. }
        | RtEvent::ChannelPressure { .. } => None,
    }
}

fn publish_overflow(
    mailboxes: &[LatestSetParamSlot],
    event: BlockEvent,
) -> Result<(), EventQueueError> {
    let Some(key) = overflow_key(event) else {
        return Err(EventQueueError::OverflowMailboxesExhausted);
    };
    if let Some(mailbox) = mailboxes.iter().find(|mailbox| mailbox.matches(key)) {
        mailbox.publish(event);
        return Ok(());
    }
    if let Some(mailbox) = mailboxes.iter().find(|mailbox| mailbox.try_claim(key)) {
        mailbox.publish(event);
        return Ok(());
    }
    Err(EventQueueError::OverflowMailboxesExhausted)
}

const BUILTIN_PARAMETER_NAMESPACE: u64 = 0;
const CLAP_PARAMETER_NAMESPACE: u64 = 1_u64 << 32;
const VST3_PARAMETER_NAMESPACE: u64 = 2_u64 << 32;
const GENERIC_BUILTIN_PARAMETER_NAMESPACE: u64 = 3_u64 << 32;
const AU_PARAMETER_NAMESPACE: u64 = 4_u64 << 32;

const fn plugin_parameter_code(parameter: RtPluginParameter) -> u64 {
    match parameter {
        RtPluginParameter::EqLowGainDb => BUILTIN_PARAMETER_NAMESPACE,
        RtPluginParameter::EqMidGainDb => BUILTIN_PARAMETER_NAMESPACE + 1,
        RtPluginParameter::EqMidFrequencyHz => BUILTIN_PARAMETER_NAMESPACE + 2,
        RtPluginParameter::EqHighGainDb => BUILTIN_PARAMETER_NAMESPACE + 3,
        RtPluginParameter::CompressorThresholdDb => BUILTIN_PARAMETER_NAMESPACE + 4,
        RtPluginParameter::CompressorRatio => BUILTIN_PARAMETER_NAMESPACE + 5,
        RtPluginParameter::CompressorAttackMs => BUILTIN_PARAMETER_NAMESPACE + 6,
        RtPluginParameter::CompressorReleaseMs => BUILTIN_PARAMETER_NAMESPACE + 7,
        RtPluginParameter::CompressorMakeupGainDb => BUILTIN_PARAMETER_NAMESPACE + 8,
        RtPluginParameter::BuiltinParamId(id) => GENERIC_BUILTIN_PARAMETER_NAMESPACE | id as u64,
        RtPluginParameter::ClapParamId(id) => CLAP_PARAMETER_NAMESPACE | id as u64,
        RtPluginParameter::Vst3ParamId(id) => VST3_PARAMETER_NAMESPACE | id as u64,
        RtPluginParameter::AuParamId(id) => AU_PARAMETER_NAMESPACE | id as u64,
    }
}

fn plugin_parameter_from_code(code: u64) -> Option<RtPluginParameter> {
    match code >> 32 {
        1 => Some(RtPluginParameter::ClapParamId(code as u32)),
        2 => Some(RtPluginParameter::Vst3ParamId(code as u32)),
        4 => Some(RtPluginParameter::AuParamId(code as u32)),
        3 => u8::try_from(code as u32).ok().and_then(|id| {
            builtin_parameter_name(id).map(|_| RtPluginParameter::BuiltinParamId(id))
        }),
        _ => match code {
            0 => Some(RtPluginParameter::EqLowGainDb),
            1 => Some(RtPluginParameter::EqMidGainDb),
            2 => Some(RtPluginParameter::EqMidFrequencyHz),
            3 => Some(RtPluginParameter::EqHighGainDb),
            4 => Some(RtPluginParameter::CompressorThresholdDb),
            5 => Some(RtPluginParameter::CompressorRatio),
            6 => Some(RtPluginParameter::CompressorAttackMs),
            7 => Some(RtPluginParameter::CompressorReleaseMs),
            8 => Some(RtPluginParameter::CompressorMakeupGainDb),
            _ => None,
        },
    }
}

const fn write_code(write: AutomationWrite) -> u8 {
    match write {
        AutomationWrite::Touch => 0,
        AutomationWrite::TouchEnd => 1,
        AutomationWrite::Latch => 2,
        AutomationWrite::LatchEnd => 3,
        AutomationWrite::Suspend => 4,
        AutomationWrite::Resume => 5,
        AutomationWrite::Commit => 6,
    }
}

const fn write_from_code(code: u8) -> Option<AutomationWrite> {
    match code {
        0 => Some(AutomationWrite::Touch),
        1 => Some(AutomationWrite::TouchEnd),
        2 => Some(AutomationWrite::Latch),
        3 => Some(AutomationWrite::LatchEnd),
        4 => Some(AutomationWrite::Suspend),
        5 => Some(AutomationWrite::Resume),
        6 => Some(AutomationWrite::Commit),
        _ => None,
    }
}

fn builtin_parameter_code(id: &str) -> Option<u8> {
    Some(match id {
        "low_gain_db" => 0,
        "mid_gain_db" => 1,
        "mid_frequency_hz" => 2,
        "high_gain_db" => 3,
        "threshold_db" => 4,
        "ratio" => 5,
        "attack_ms" => 6,
        "release_ms" => 7,
        "makeup_gain_db" => 8,
        "time_ms" => 9,
        "sync" => 10,
        "division" => 11,
        "feedback" => 12,
        "ping_pong" => 13,
        "damping_hz" => 14,
        "mix" => 15,
        "predelay_ms" => 16,
        "room_size" => 17,
        "damping" => 18,
        "width" => 19,
        "ceiling_db" => 20,
        "lookahead_ms" => 21,
        "drive_db" => 22,
        "output_trim_db" => 23,
        "rate_hz" => 24,
        "depth_ms" => 25,
        "voices" => 26,
        "hold_ms" => 27,
        "waveform" => 28,
        "decay_ms" => 29,
        "sustain" => 30,
        "filter_cutoff_hz" => 31,
        "filter_resonance" => 32,
        "filter_env_amount" => 33,
        "velocity_sensitivity" => 34,
        "gain_db" => 35,
        "kick_tune" => 36,
        "kick_decay_ms" => 37,
        "kick_tone" => 38,
        "kick_gain_db" => 39,
        "kick_pan" => 40,
        "snare_tune" => 41,
        "snare_decay_ms" => 42,
        "snare_tone" => 43,
        "snare_gain_db" => 44,
        "snare_pan" => 45,
        "clap_tune" => 46,
        "clap_decay_ms" => 47,
        "clap_tone" => 48,
        "clap_gain_db" => 49,
        "clap_pan" => 50,
        "closed_hat_tune" => 51,
        "closed_hat_decay_ms" => 52,
        "closed_hat_tone" => 53,
        "closed_hat_gain_db" => 54,
        "closed_hat_pan" => 55,
        "open_hat_tune" => 56,
        "open_hat_decay_ms" => 57,
        "open_hat_tone" => 58,
        "open_hat_gain_db" => 59,
        "open_hat_pan" => 60,
        "low_tom_tune" => 61,
        "low_tom_decay_ms" => 62,
        "low_tom_tone" => 63,
        "low_tom_gain_db" => 64,
        "low_tom_pan" => 65,
        "mid_tom_tune" => 66,
        "mid_tom_decay_ms" => 67,
        "mid_tom_tone" => 68,
        "mid_tom_gain_db" => 69,
        "mid_tom_pan" => 70,
        "high_tom_tune" => 71,
        "high_tom_decay_ms" => 72,
        "high_tom_tone" => 73,
        "high_tom_gain_db" => 74,
        "high_tom_pan" => 75,
        "zone1_root_note" => 76,
        "zone1_low_note" => 77,
        "zone1_high_note" => 78,
        "zone1_tune" => 79,
        "zone1_gain_db" => 80,
        "zone1_pan" => 81,
        "zone1_loop" => 82,
        "zone2_root_note" => 83,
        "zone2_low_note" => 84,
        "zone2_high_note" => 85,
        "zone2_tune" => 86,
        "zone2_gain_db" => 87,
        "zone2_pan" => 88,
        "zone2_loop" => 89,
        "zone3_root_note" => 90,
        "zone3_low_note" => 91,
        "zone3_high_note" => 92,
        "zone3_tune" => 93,
        "zone3_gain_db" => 94,
        "zone3_pan" => 95,
        "zone3_loop" => 96,
        "zone4_root_note" => 97,
        "zone4_low_note" => 98,
        "zone4_high_note" => 99,
        "zone4_tune" => 100,
        "zone4_gain_db" => 101,
        "zone4_pan" => 102,
        "zone4_loop" => 103,
        "zone5_root_note" => 104,
        "zone5_low_note" => 105,
        "zone5_high_note" => 106,
        "zone5_tune" => 107,
        "zone5_gain_db" => 108,
        "zone5_pan" => 109,
        "zone5_loop" => 110,
        "zone6_root_note" => 111,
        "zone6_low_note" => 112,
        "zone6_high_note" => 113,
        "zone6_tune" => 114,
        "zone6_gain_db" => 115,
        "zone6_pan" => 116,
        "zone6_loop" => 117,
        "zone7_root_note" => 118,
        "zone7_low_note" => 119,
        "zone7_high_note" => 120,
        "zone7_tune" => 121,
        "zone7_gain_db" => 122,
        "zone7_pan" => 123,
        "zone7_loop" => 124,
        "zone8_root_note" => 125,
        "zone8_low_note" => 126,
        "zone8_high_note" => 127,
        "zone8_tune" => 128,
        "zone8_gain_db" => 129,
        "zone8_pan" => 130,
        "zone8_loop" => 131,
        "mode" => 132,
        "input_gain_db" => 133,
        "output_gain_db" => 134,
        _ => return None,
    })
}

const fn builtin_parameter_name(id: u8) -> Option<&'static str> {
    match id {
        0 => Some("low_gain_db"),
        1 => Some("mid_gain_db"),
        2 => Some("mid_frequency_hz"),
        3 => Some("high_gain_db"),
        4 => Some("threshold_db"),
        5 => Some("ratio"),
        6 => Some("attack_ms"),
        7 => Some("release_ms"),
        8 => Some("makeup_gain_db"),
        9 => Some("time_ms"),
        10 => Some("sync"),
        11 => Some("division"),
        12 => Some("feedback"),
        13 => Some("ping_pong"),
        14 => Some("damping_hz"),
        15 => Some("mix"),
        16 => Some("predelay_ms"),
        17 => Some("room_size"),
        18 => Some("damping"),
        19 => Some("width"),
        20 => Some("ceiling_db"),
        21 => Some("lookahead_ms"),
        22 => Some("drive_db"),
        23 => Some("output_trim_db"),
        24 => Some("rate_hz"),
        25 => Some("depth_ms"),
        26 => Some("voices"),
        27 => Some("hold_ms"),
        28 => Some("waveform"),
        29 => Some("decay_ms"),
        30 => Some("sustain"),
        31 => Some("filter_cutoff_hz"),
        32 => Some("filter_resonance"),
        33 => Some("filter_env_amount"),
        34 => Some("velocity_sensitivity"),
        35 => Some("gain_db"),
        36 => Some("kick_tune"),
        37 => Some("kick_decay_ms"),
        38 => Some("kick_tone"),
        39 => Some("kick_gain_db"),
        40 => Some("kick_pan"),
        41 => Some("snare_tune"),
        42 => Some("snare_decay_ms"),
        43 => Some("snare_tone"),
        44 => Some("snare_gain_db"),
        45 => Some("snare_pan"),
        46 => Some("clap_tune"),
        47 => Some("clap_decay_ms"),
        48 => Some("clap_tone"),
        49 => Some("clap_gain_db"),
        50 => Some("clap_pan"),
        51 => Some("closed_hat_tune"),
        52 => Some("closed_hat_decay_ms"),
        53 => Some("closed_hat_tone"),
        54 => Some("closed_hat_gain_db"),
        55 => Some("closed_hat_pan"),
        56 => Some("open_hat_tune"),
        57 => Some("open_hat_decay_ms"),
        58 => Some("open_hat_tone"),
        59 => Some("open_hat_gain_db"),
        60 => Some("open_hat_pan"),
        61 => Some("low_tom_tune"),
        62 => Some("low_tom_decay_ms"),
        63 => Some("low_tom_tone"),
        64 => Some("low_tom_gain_db"),
        65 => Some("low_tom_pan"),
        66 => Some("mid_tom_tune"),
        67 => Some("mid_tom_decay_ms"),
        68 => Some("mid_tom_tone"),
        69 => Some("mid_tom_gain_db"),
        70 => Some("mid_tom_pan"),
        71 => Some("high_tom_tune"),
        72 => Some("high_tom_decay_ms"),
        73 => Some("high_tom_tone"),
        74 => Some("high_tom_gain_db"),
        75 => Some("high_tom_pan"),
        76 => Some("zone1_root_note"),
        77 => Some("zone1_low_note"),
        78 => Some("zone1_high_note"),
        79 => Some("zone1_tune"),
        80 => Some("zone1_gain_db"),
        81 => Some("zone1_pan"),
        82 => Some("zone1_loop"),
        83 => Some("zone2_root_note"),
        84 => Some("zone2_low_note"),
        85 => Some("zone2_high_note"),
        86 => Some("zone2_tune"),
        87 => Some("zone2_gain_db"),
        88 => Some("zone2_pan"),
        89 => Some("zone2_loop"),
        90 => Some("zone3_root_note"),
        91 => Some("zone3_low_note"),
        92 => Some("zone3_high_note"),
        93 => Some("zone3_tune"),
        94 => Some("zone3_gain_db"),
        95 => Some("zone3_pan"),
        96 => Some("zone3_loop"),
        97 => Some("zone4_root_note"),
        98 => Some("zone4_low_note"),
        99 => Some("zone4_high_note"),
        100 => Some("zone4_tune"),
        101 => Some("zone4_gain_db"),
        102 => Some("zone4_pan"),
        103 => Some("zone4_loop"),
        104 => Some("zone5_root_note"),
        105 => Some("zone5_low_note"),
        106 => Some("zone5_high_note"),
        107 => Some("zone5_tune"),
        108 => Some("zone5_gain_db"),
        109 => Some("zone5_pan"),
        110 => Some("zone5_loop"),
        111 => Some("zone6_root_note"),
        112 => Some("zone6_low_note"),
        113 => Some("zone6_high_note"),
        114 => Some("zone6_tune"),
        115 => Some("zone6_gain_db"),
        116 => Some("zone6_pan"),
        117 => Some("zone6_loop"),
        118 => Some("zone7_root_note"),
        119 => Some("zone7_low_note"),
        120 => Some("zone7_high_note"),
        121 => Some("zone7_tune"),
        122 => Some("zone7_gain_db"),
        123 => Some("zone7_pan"),
        124 => Some("zone7_loop"),
        125 => Some("zone8_root_note"),
        126 => Some("zone8_low_note"),
        127 => Some("zone8_high_note"),
        128 => Some("zone8_tune"),
        129 => Some("zone8_gain_db"),
        130 => Some("zone8_pan"),
        131 => Some("zone8_loop"),
        132 => Some("mode"),
        133 => Some("input_gain_db"),
        134 => Some("output_gain_db"),
        _ => None,
    }
}

#[cfg(test)]
mod builtin_parameter_tests {
    use super::*;

    #[test]
    fn track_gain_events_validate_new_values_but_allow_release_values() {
        let (mut sender, _receiver) = event_queue(16);
        let track = TrackId::from_uuid(Uuid::from_u128(19));
        for write in [
            None,
            Some(AutomationWrite::Touch),
            Some(AutomationWrite::Latch),
            Some(AutomationWrite::Suspend),
            Some(AutomationWrite::Commit),
        ] {
            let event = BlockEvent {
                sample_offset: 0,
                event: RtEvent::SetParam {
                    track,
                    parameter: RtTrackParameter::GainDb,
                    value: 9.0,
                    write,
                },
            };
            assert!(matches!(
                sender.send(1, event),
                Err(EventQueueError::InvalidValue { .. })
            ));
        }
        for write in [
            AutomationWrite::TouchEnd,
            AutomationWrite::Resume,
            AutomationWrite::LatchEnd,
        ] {
            sender
                .send(
                    1,
                    BlockEvent {
                        sample_offset: 0,
                        event: RtEvent::SetParam {
                            track,
                            parameter: RtTrackParameter::GainDb,
                            value: 12.0,
                            write: Some(write),
                        },
                    },
                )
                .unwrap();
        }
        let plugin_gain = RtPluginParameter::from_builtin_id("gain_db").unwrap();
        sender
            .send(
                1,
                BlockEvent {
                    sample_offset: 0,
                    event: RtEvent::SetPluginParam {
                        instance: InstanceId::from_uuid(Uuid::from_u128(20)),
                        parameter: plugin_gain,
                        value: 9.0,
                        write: AutomationWrite::Commit,
                    },
                },
            )
            .unwrap();
    }

    #[test]
    fn live_channel_messages_validate_and_fail_explicitly_on_queue_overflow() {
        let (mut sender, _receiver) = event_queue(1);
        let track = TrackId::from_uuid(Uuid::from_u128(17));
        let event = |status, data1, data2| BlockEvent {
            sample_offset: 0,
            event: RtEvent::MidiChannelMessage {
                track,
                status,
                data1,
                data2,
            },
        };
        assert_eq!(
            sender.send(1, event(0xf8, 0, 0)),
            Err(EventQueueError::InvalidMidiMessage)
        );
        assert_eq!(
            sender.send(1, event(0x99, 128, 0)),
            Err(EventQueueError::InvalidMidiMessage)
        );
        sender.send(1, event(0xc9, 7, 0)).unwrap();
        assert_eq!(
            sender.send(1, event(0x89, 60, 0)),
            Err(EventQueueError::OverflowMailboxesExhausted)
        );
    }

    #[test]
    fn every_registered_builtin_parameter_round_trips_through_the_rt_code() {
        for code in 0..=131 {
            let name = builtin_parameter_name(code).expect("registered code");
            let parameter = RtPluginParameter::from_builtin_id(name).expect("registered name");
            assert_eq!(parameter.builtin_id(), Some(name));
            assert_eq!(
                plugin_parameter_from_code(plugin_parameter_code(parameter)),
                Some(parameter)
            );
        }
        assert!(RtPluginParameter::from_builtin_id("unknown").is_none());
        for parameter in [
            RtPluginParameter::ClapParamId(17),
            RtPluginParameter::Vst3ParamId(23),
            RtPluginParameter::AuParamId(41),
        ] {
            assert_eq!(
                plugin_parameter_from_code(plugin_parameter_code(parameter)),
                Some(parameter)
            );
        }
    }
}

#[cfg(test)]
mod capture_queue_tests {
    use super::*;

    #[test]
    fn capture_waits_for_fifo_and_latest_coalesced_value() {
        let (mut sender, mut receiver) = event_queue(1);
        let event = |value| BlockEvent {
            sample_offset: 0,
            event: RtEvent::SetPluginParam {
                instance: InstanceId::from_uuid(Uuid::from_u128(1)),
                parameter: RtPluginParameter::ClapParamId(0),
                value,
                write: AutomationWrite::Commit,
            },
        };
        assert!(sender.is_empty());
        sender.send(1, event(1.0)).unwrap();
        sender.send(1, event(2.0)).unwrap();
        assert!(!sender.is_empty());
        assert_eq!(receiver.pop(), Some(event(1.0)));
        assert!(!sender.is_empty());
        assert!(
            !sender.can_send_committed_batch(1),
            "older overflow must not override a later FIFO commit"
        );
        // Replace an overflow value after the FIFO drains. The older value's
        // acknowledgement must not hide the new pending write.
        sender.send(1, event(3.0)).unwrap();
        sender.send(1, event(4.0)).unwrap();
        assert_eq!(receiver.pop(), Some(event(3.0)));
        assert!(!sender.is_empty());
        assert_eq!(receiver.pop(), Some(event(4.0)));
        assert!(sender.is_empty());
        assert!(sender.can_send_committed_batch(1));
    }
}

#[cfg(test)]
#[path = "event_callback_backlog_tests.rs"]
mod callback_backlog_tests;

#[cfg(test)]
mod pending_capture_identity_tests {
    use super::*;
    fn instance(value: u128) -> InstanceId {
        InstanceId::from_uuid(Uuid::from_u128(value))
    }
    fn event(instance: InstanceId, offset: u32, value: f64) -> BlockEvent {
        BlockEvent {
            sample_offset: offset,
            event: RtEvent::SetPluginParam {
                instance,
                parameter: RtPluginParameter::Vst3ParamId(0),
                value,
                write: AutomationWrite::Touch,
            },
        }
    }
    #[test]
    fn sender_shadow_tracks_fifo_wrap_and_overwritten_overflow_by_instance() {
        let (mut sender, mut receiver) = event_queue(2);
        let a = instance(1);
        let b = instance(2);
        let c = instance(3);
        sender.send(8, event(a, 0, 0.1)).unwrap();
        sender.send(8, event(b, 1, 0.2)).unwrap();
        sender.send(8, event(a, 0, 0.3)).unwrap();
        sender.send(8, event(a, 0, 0.4)).unwrap();
        assert!(sender.has_pending_for(a));
        assert!(sender.has_pending_for(b));
        assert!(!sender.has_pending_for(c));
        assert_eq!(receiver.pop(), Some(event(a, 0, 0.1)));
        assert!(sender.has_pending_for(a));
        assert_eq!(receiver.pop(), Some(event(a, 0, 0.4)));
        assert!(!sender.has_pending_for(a));
        assert!(sender.has_pending_for(b));
        assert_eq!(receiver.pop(), Some(event(b, 1, 0.2)));
        assert!(!sender.has_pending_for(b));
        for step in 0..40 {
            let id = if step % 2 == 0 { a } else { b };
            sender.send(8, event(id, 0, 0.5)).unwrap();
            assert!(sender.has_pending_for(id));
            assert!(!sender.has_pending_for(c));
            receiver.pop().unwrap();
            assert!(!sender.has_pending_for(a));
            assert!(!sender.has_pending_for(b));
        }
        assert!(sender.send(8, event(a, 0, f64::NAN)).is_err());
        assert!(!sender.has_pending_for(a));
    }
}

#[cfg(test)]
mod sender_snapshot_calibration {
    use super::event_queue;

    #[test]
    fn sequence_and_acknowledgement_changes_are_observable() {
        let (sender, _receiver) = event_queue(1);
        let original = sender.snapshot_for_test();
        let mut changed = original.clone();
        changed.overflow[0].sequence += 2;
        changed.overflow[0].acknowledged += 2;
        assert_ne!(changed, original);
        assert_eq!(sender.snapshot_for_test(), original);
    }
}
