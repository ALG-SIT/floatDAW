//! Bounded mapping from monotonic render frames to signed project timeline time.
//!
//! The map preserves loop wraps: a delayed node reads the timeline position
//! belonging to the render frame that entered its latency, even after the
//! transport has wrapped to an earlier project position.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};

const CAPACITY: usize = 131_072;

/// Largest input lag retained when each render chunk is published before processing.
/// A chunk of `block_frames` can overwrite the oldest history while a delayed node
/// is still reading it, so the lag plus the full chunk must fit in the ring.
pub(crate) const fn maximum_retained_lag(block_frames: usize) -> u32 {
    CAPACITY.saturating_sub(block_frames) as u32
}

pub(crate) const fn allocated_bytes() -> usize {
    CAPACITY
        * (4 * std::mem::size_of::<AtomicU64>()
            + std::mem::size_of::<AtomicI64>()
            + 3 * std::mem::size_of::<AtomicU32>())
        + 3 * std::mem::size_of::<AtomicU64>()
        + 3 * std::mem::size_of::<AtomicI64>()
        + 2 * std::mem::size_of::<AtomicBool>()
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MusicalSnapshot {
    pub beat: f64,
    pub tempo: f64,
    pub signature_numerator: u32,
    pub signature_denominator: u32,
    pub flags: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct TransportSnapshot {
    pub timeline_sample: i64,
    pub musical: MusicalSnapshot,
    pub loop_iteration: u64,
}

/// Fixed-capacity, allocation-free transport history shared by compiled nodes.
pub(crate) struct TransportMap {
    cursor: AtomicU64,
    epoch: AtomicU64,
    stamps: Box<[AtomicU64]>,
    timeline: Box<[AtomicI64]>,
    beat_bits: Box<[AtomicU64]>,
    tempo_bits: Box<[AtomicU64]>,
    signature: Box<[[AtomicU32; 2]]>,
    flags: Box<[AtomicU32]>,
    loop_iteration: Box<[AtomicU64]>,
    previous_timeline: AtomicI64,
    current_loop_iteration: AtomicU64,
    epoch_origin_timeline: AtomicI64,
    origin_initialized: AtomicBool,
    stopped_context: AtomicBool,
    stopped_timeline: AtomicI64,
}

impl TransportMap {
    pub(crate) fn new() -> Self {
        Self {
            cursor: AtomicU64::new(0),
            epoch: AtomicU64::new(0),
            stamps: (0..CAPACITY).map(|_| AtomicU64::new(0)).collect(),
            timeline: (0..CAPACITY).map(|_| AtomicI64::new(0)).collect(),
            beat_bits: (0..CAPACITY).map(|_| AtomicU64::new(0)).collect(),
            tempo_bits: (0..CAPACITY)
                .map(|_| AtomicU64::new(120.0_f64.to_bits()))
                .collect(),
            signature: (0..CAPACITY)
                .map(|_| [AtomicU32::new(4), AtomicU32::new(4)])
                .collect(),
            flags: (0..CAPACITY).map(|_| AtomicU32::new(0)).collect(),
            loop_iteration: (0..CAPACITY).map(|_| AtomicU64::new(0)).collect(),
            previous_timeline: AtomicI64::new(i64::MIN),
            current_loop_iteration: AtomicU64::new(0),
            epoch_origin_timeline: AtomicI64::new(0),
            origin_initialized: AtomicBool::new(false),
            stopped_context: AtomicBool::new(false),
            stopped_timeline: AtomicI64::new(0),
        }
    }

    /// Records a chunk before its nodes process it and returns its render-frame base.
    #[cfg(test)]
    pub(crate) fn record(
        &self,
        timeline_start: i64,
        frames: usize,
        epoch: u64,
        playing: bool,
    ) -> u64 {
        self.record_with_context(timeline_start, frames, epoch, playing, false, |_| {
            MusicalSnapshot::default()
        })
    }

    pub(crate) fn record_with_context(
        &self,
        timeline_start: i64,
        frames: usize,
        epoch: u64,
        playing: bool,
        loop_enabled: bool,
        mut snapshot_at: impl FnMut(i64) -> MusicalSnapshot,
    ) -> u64 {
        let epoch_changed = self.epoch.swap(epoch, Ordering::AcqRel) != epoch;
        let first_record = !self.origin_initialized.swap(true, Ordering::AcqRel);
        if epoch_changed || first_record {
            self.cursor.store(0, Ordering::Release);
            self.previous_timeline.store(i64::MIN, Ordering::Release);
            self.current_loop_iteration.store(0, Ordering::Release);
            self.epoch_origin_timeline
                .store(timeline_start, Ordering::Release);
        }
        if !playing {
            // Stopped transport is an audition context, not advancing timeline history.
            // Publish a constant signed position for delayed node lookups.
            let base = self.cursor.load(Ordering::Acquire);
            self.previous_timeline.store(i64::MIN, Ordering::Release);
            self.stopped_timeline
                .store(timeline_start, Ordering::Release);
            self.stopped_context.store(true, Ordering::Release);
            for offset in 0..frames {
                let render_frame = base + offset as u64;
                let slot = render_frame as usize % CAPACITY;
                self.store_snapshot(
                    slot,
                    render_frame,
                    timeline_start,
                    snapshot_at(timeline_start),
                    0,
                );
                self.stamps[slot].store(render_frame.wrapping_add(1), Ordering::Release);
            }
            return base;
        }
        self.stopped_context.store(false, Ordering::Release);
        let base = self.cursor.fetch_add(frames as u64, Ordering::AcqRel);
        for offset in 0..frames {
            let render_frame = base + offset as u64;
            let slot = render_frame as usize % CAPACITY;
            let timeline = timeline_start.saturating_add(offset as i64);
            let previous = self.previous_timeline.swap(timeline, Ordering::AcqRel);
            if loop_enabled && previous != i64::MIN && timeline < previous {
                self.current_loop_iteration.fetch_add(1, Ordering::AcqRel);
            }
            let iteration = self.current_loop_iteration.load(Ordering::Acquire);
            self.store_snapshot(
                slot,
                render_frame,
                timeline,
                snapshot_at(timeline),
                iteration,
            );
            self.stamps[slot].store(render_frame.wrapping_add(1), Ordering::Release);
        }
        base
    }

    fn store_snapshot(
        &self,
        slot: usize,
        _render_frame: u64,
        timeline: i64,
        musical: MusicalSnapshot,
        loop_iteration: u64,
    ) {
        self.timeline[slot].store(timeline, Ordering::Relaxed);
        self.beat_bits[slot].store(musical.beat.to_bits(), Ordering::Relaxed);
        self.tempo_bits[slot].store(musical.tempo.to_bits(), Ordering::Relaxed);
        self.signature[slot][0].store(musical.signature_numerator, Ordering::Relaxed);
        self.signature[slot][1].store(musical.signature_denominator, Ordering::Relaxed);
        self.flags[slot].store(musical.flags, Ordering::Relaxed);
        self.loop_iteration[slot].store(loop_iteration, Ordering::Relaxed);
    }

    /// Returns the signed project time for a node's input frame, if retained.
    pub(crate) fn lookup(&self, render_frame: u64, lag: u32) -> Option<i64> {
        let frame = render_frame.checked_sub(u64::from(lag))?;
        let slot = frame as usize % CAPACITY;
        (self.stamps[slot].load(Ordering::Acquire) == frame.wrapping_add(1))
            .then(|| self.timeline[slot].load(Ordering::Relaxed))
    }

    pub(crate) fn lookup_context(&self, render_frame: u64, lag: u32) -> Option<TransportSnapshot> {
        let frame = render_frame.checked_sub(u64::from(lag))?;
        let slot = frame as usize % CAPACITY;
        if self.stamps[slot].load(Ordering::Acquire) != frame.wrapping_add(1) {
            return None;
        }
        Some(TransportSnapshot {
            timeline_sample: self.timeline[slot].load(Ordering::Relaxed),
            musical: MusicalSnapshot {
                beat: f64::from_bits(self.beat_bits[slot].load(Ordering::Relaxed)),
                tempo: f64::from_bits(self.tempo_bits[slot].load(Ordering::Relaxed)),
                signature_numerator: self.signature[slot][0].load(Ordering::Relaxed),
                signature_denominator: self.signature[slot][1].load(Ordering::Relaxed),
                flags: self.flags[slot].load(Ordering::Relaxed),
            },
            loop_iteration: self.loop_iteration[slot].load(Ordering::Relaxed),
        })
    }

    pub(crate) fn signed_projection(timeline_sample: i64, lag: u32) -> i64 {
        timeline_sample.saturating_sub(i64::from(lag))
    }

    /// Projects only pre-session input positions from this transport epoch's origin.
    /// Missing retained history after rendering has begun remains distinguishable.
    pub(crate) fn preroll_projection(&self, render_frame: u64, lag: u32) -> Option<i64> {
        if render_frame >= u64::from(lag) {
            return None;
        }
        if self.stopped_context.load(Ordering::Acquire) {
            return Some(self.stopped_timeline.load(Ordering::Acquire));
        }
        let signed_offset = i64::try_from(render_frame)
            .unwrap_or(i64::MAX)
            .saturating_sub(i64::from(lag));
        Some(
            self.epoch_origin_timeline
                .load(Ordering::Acquire)
                .saturating_add(signed_offset),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{MusicalSnapshot, TransportMap};

    #[test]
    fn signed_history_preserves_loop_wrap_for_delayed_frames() {
        let map = TransportMap::new();
        let base = map.record(0, 64, 0, true);
        assert_eq!(map.lookup(base + 63, 128), None);
        let base = map.record(0, 64, 0, true);
        assert_eq!(map.lookup(base, 1), Some(63));
        assert_eq!(map.lookup(base + 63, 64), Some(63));
        let base = map.record(0, 64, 0, true);
        assert_eq!(map.lookup(base, 64), Some(0));
    }

    #[test]
    fn signed_project_positions_are_retained() {
        let map = TransportMap::new();
        let base = map.record(-32, 64, 0, true);
        assert_eq!(map.lookup(base + 32, 0), Some(0));
        assert_eq!(map.lookup(base + 31, 0), Some(-1));
    }

    #[test]
    fn explicit_seek_epoch_discards_same_position_history_and_stop_does_not_advance() {
        let map = TransportMap::new();
        let first = map.record(0, 64, 4, true);
        assert_eq!(map.lookup(first + 63, 0), Some(63));
        let stopped = map.record(12, 64, 4, false);
        assert_eq!(stopped, first + 64);
        assert_eq!(map.lookup(stopped + 63, 0), Some(12));
        let seek = map.record(0, 64, 5, true);
        assert_eq!(seek, 0);
        assert_eq!(map.lookup(seek + 63, 0), Some(63));
        assert_eq!(TransportMap::signed_projection(0, 128), -128);
    }

    #[test]
    fn preroll_projection_uses_epoch_origin_and_preserves_stopped_context() {
        let map = TransportMap::new();
        map.record(1_000, 64, 3, true);
        assert_eq!(map.preroll_projection(64, 224), Some(840));
        assert_eq!(map.preroll_projection(64, 64), None);

        map.record(-32, 64, 4, true);
        assert_eq!(map.preroll_projection(0, 8), Some(-40));

        map.record(12, 64, 5, false);
        assert_eq!(map.preroll_projection(0, 8), Some(12));
        assert_eq!(map.lookup(63, 8), Some(12));
    }

    #[test]
    fn rich_history_keeps_loop_context_and_signed_content_for_delayed_nodes() {
        let map = TransportMap::new();
        let snapshot = |sample: i64| MusicalSnapshot {
            beat: sample as f64 / 960_000.0,
            tempo: if sample < 24 { 120.0 } else { 60.0 },
            signature_numerator: 4,
            signature_denominator: 4,
            flags: 1 | if sample >= 24 { 2 } else { 0 },
        };
        let first = map.record_with_context(0, 64, 7, true, true, snapshot);
        let before_wrap = map.lookup_context(first + 63, 0).unwrap();
        assert_eq!(before_wrap.loop_iteration, 0);
        assert_eq!(before_wrap.musical.tempo, 60.0);
        let second = map.record_with_context(0, 64, 7, true, true, snapshot);
        let delayed = map.lookup_context(second + 4, 4).unwrap();
        assert_eq!(delayed.timeline_sample, 0);
        assert_eq!(delayed.loop_iteration, 1);
        assert_eq!(delayed.musical.tempo, 120.0);

        let third = map.record_with_context(-32, 64, 8, true, true, snapshot);
        let preroll = map.lookup_context(third + 7, 0).unwrap();
        assert_eq!(preroll.timeline_sample, -25);
        assert_eq!(preroll.musical.flags, 1);
        assert_eq!(preroll.musical.tempo, 120.0);
    }
}
