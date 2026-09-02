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
            Self::ClapParamId(_) | Self::Vst3ParamId(_) => None,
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
    /// Every preallocated per-parameter overflow mailbox was assigned.
    #[error("RT event overflow mailboxes are exhausted")]
    OverflowMailboxesExhausted,
}

/// Service-side producer for v3.3 §4 block events.
pub struct RtEventSender {
    producer: Producer<BlockEvent>,
    overflow: Arc<[LatestSetParamSlot]>,
    overflow_generation: Arc<AtomicU64>,
}

impl RtEventSender {
    /// Enqueues one validated event for the next callback block.
    pub fn send(&mut self, block_frames: u32, event: BlockEvent) -> Result<(), EventQueueError> {
        if event.sample_offset >= block_frames {
            return Err(EventQueueError::OffsetOutOfRange {
                sample_offset: event.sample_offset,
                block_frames,
            });
        }
        match event.event {
            RtEvent::SetParam {
                parameter, value, ..
            } if !value.is_finite()
                || (parameter == RtTrackParameter::Pan && !(-1.0..=1.0).contains(&value)) =>
            {
                return Err(EventQueueError::InvalidValue { parameter, value });
            }
            RtEvent::SetParam { .. } => {}
            RtEvent::SetPluginParam { value, .. } if !value.is_finite() => {
                return Err(EventQueueError::InvalidPluginValue { value });
            }
            RtEvent::SetPluginParam { .. } => {}
            RtEvent::NoteOn { .. }
            | RtEvent::NoteOff { .. }
            | RtEvent::PitchBend { .. }
            | RtEvent::ControlChange { .. }
            | RtEvent::ChannelPressure { .. } => {}
        }
        match self.producer.push(event) {
            Ok(()) => Ok(()),
            Err(PushError::Full(event)) => {
                if matches!(
                    event.event,
                    RtEvent::NoteOn { .. }
                        | RtEvent::NoteOff { .. }
                        | RtEvent::PitchBend { .. }
                        | RtEvent::ControlChange { .. }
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
}

impl RtEventReceiver {
    pub(crate) fn peek(&mut self) -> Option<BlockEvent> {
        self.refresh_overflow_cache();
        let queued = self.consumer.peek().copied().ok();
        match (queued, self.overflow_cache.map(|(_, _, event)| event)) {
            (Some(queued), Some(overflow)) if overflow.sample_offset < queued.sample_offset => {
                Some(overflow)
            }
            (Some(queued), _) => Some(queued),
            (None, overflow) => overflow,
        }
    }

    pub(crate) fn pop(&mut self) -> Option<BlockEvent> {
        self.refresh_overflow_cache();
        let queued = self.consumer.peek().copied().ok();
        let use_overflow = match (queued, self.overflow_cache.map(|(_, _, event)| event)) {
            (Some(queued), Some(overflow)) => overflow.sample_offset < queued.sample_offset,
            (None, Some(_)) => true,
            _ => false,
        };
        if use_overflow {
            let (slot, sequence, event) = self
                .overflow_cache
                .take()
                .expect("overflow cache must exist");
            self.consumed_overflow_sequences[slot] = sequence;
            self.overflow_scan_needed = true;
            Some(event)
        } else {
            self.consumer.pop().ok()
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
                    .map(|(sequence, event)| (slot, sequence, event))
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
        },
    )
}

struct LatestSetParamSlot {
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
            RtEvent::NoteOn { .. }
            | RtEvent::NoteOff { .. }
            | RtEvent::PitchBend { .. }
            | RtEvent::ControlChange { .. }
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
        RtEvent::NoteOn { .. }
        | RtEvent::NoteOff { .. }
        | RtEvent::PitchBend { .. }
        | RtEvent::ControlChange { .. }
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
    }
}

fn plugin_parameter_from_code(code: u64) -> Option<RtPluginParameter> {
    match code >> 32 {
        1 => Some(RtPluginParameter::ClapParamId(code as u32)),
        2 => Some(RtPluginParameter::Vst3ParamId(code as u32)),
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
        _ => None,
    }
}

#[cfg(test)]
mod builtin_parameter_tests {
    use super::*;

    #[test]
    fn every_registered_builtin_parameter_round_trips_through_the_rt_code() {
        for code in 0..=35 {
            let name = builtin_parameter_name(code).expect("registered code");
            let parameter = RtPluginParameter::from_builtin_id(name).expect("registered name");
            assert_eq!(parameter.builtin_id(), Some(name));
            assert_eq!(
                plugin_parameter_from_code(plugin_parameter_code(parameter)),
                Some(parameter)
            );
        }
        assert!(RtPluginParameter::from_builtin_id("unknown").is_none());
    }
}
