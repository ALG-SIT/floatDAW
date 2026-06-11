//! v3.3 §4 preallocated Service-to-RT SetParam event queue.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

use float_core::TrackId;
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
        }
        match self.producer.push(event) {
            Ok(()) => Ok(()),
            Err(PushError::Full(event)) => {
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
    track_high: AtomicU64,
    track_low: AtomicU64,
    parameter: AtomicU8,
    value_bits: AtomicU64,
}

impl LatestSetParamSlot {
    const fn new() -> Self {
        Self {
            state: AtomicU8::new(0),
            sequence: AtomicU64::new(0),
            sample_offset: AtomicU32::new(0),
            track_high: AtomicU64::new(0),
            track_low: AtomicU64::new(0),
            parameter: AtomicU8::new(0),
            value_bits: AtomicU64::new(0),
        }
    }

    fn matches(&self, track: u128, parameter: RtTrackParameter) -> bool {
        self.state.load(Ordering::Acquire) == 2
            && self.track_high.load(Ordering::Relaxed) == (track >> 64) as u64
            && self.track_low.load(Ordering::Relaxed) == track as u64
            && self.parameter.load(Ordering::Relaxed)
                == match parameter {
                    RtTrackParameter::GainDb => 0,
                    RtTrackParameter::Pan => 1,
                }
    }

    fn try_claim(&self, track: u128, parameter: RtTrackParameter) -> bool {
        if self
            .state
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        self.track_high
            .store((track >> 64) as u64, Ordering::Relaxed);
        self.track_low.store(track as u64, Ordering::Relaxed);
        self.parameter.store(
            match parameter {
                RtTrackParameter::GainDb => 0,
                RtTrackParameter::Pan => 1,
            },
            Ordering::Relaxed,
        );
        self.state.store(2, Ordering::Release);
        true
    }

    fn publish(&self, event: BlockEvent) {
        let RtEvent::SetParam { value, .. } = event.event;
        self.sequence.fetch_add(1, Ordering::AcqRel);
        self.sample_offset
            .store(event.sample_offset, Ordering::Relaxed);
        self.value_bits.store(value.to_bits(), Ordering::Relaxed);
        self.sequence.fetch_add(1, Ordering::Release);
    }

    fn load_after(&self, consumed_sequence: u64) -> Option<(u64, BlockEvent)> {
        if self.state.load(Ordering::Acquire) != 2 {
            return None;
        }
        let before = self.sequence.load(Ordering::Acquire);
        if before == 0 || before == consumed_sequence || before % 2 != 0 {
            return None;
        }
        let sample_offset = self.sample_offset.load(Ordering::Relaxed);
        let track_high = self.track_high.load(Ordering::Relaxed);
        let track_low = self.track_low.load(Ordering::Relaxed);
        let parameter = self.parameter.load(Ordering::Relaxed);
        let value_bits = self.value_bits.load(Ordering::Relaxed);
        let after = self.sequence.load(Ordering::Acquire);
        if before != after || after % 2 != 0 {
            return None;
        }
        let track = ((track_high as u128) << 64) | track_low as u128;
        Some((
            after,
            BlockEvent {
                sample_offset,
                event: RtEvent::SetParam {
                    track: TrackId::from_uuid(Uuid::from_u128(track)),
                    parameter: if parameter == 0 {
                        RtTrackParameter::GainDb
                    } else {
                        RtTrackParameter::Pan
                    },
                    value: f64::from_bits(value_bits),
                },
            },
        ))
    }
}

fn publish_overflow(
    mailboxes: &[LatestSetParamSlot],
    event: BlockEvent,
) -> Result<(), EventQueueError> {
    let RtEvent::SetParam {
        track, parameter, ..
    } = event.event;
    let track = track.as_uuid().as_u128();
    if let Some(mailbox) = mailboxes
        .iter()
        .find(|mailbox| mailbox.matches(track, parameter))
    {
        mailbox.publish(event);
        return Ok(());
    }
    if let Some(mailbox) = mailboxes
        .iter()
        .find(|mailbox| mailbox.try_claim(track, parameter))
    {
        mailbox.publish(event);
        return Ok(());
    }
    Err(EventQueueError::OverflowMailboxesExhausted)
}
