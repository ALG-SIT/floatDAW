//! Pre-allocated building blocks for block-staged plug-in chains (task 0089).
//!
//! A sandboxed plug-in hands back the output of the *previous* process call, so
//! its output count per call equals the frame count of the call before. The
//! graph keeps latency constant regardless of how a render is chunked by pushing
//! each returned block into a [`LatencyFifo`] pre-filled with `block_frames`
//! zeros and popping exactly the frames the current call needs. Every structure
//! here is sized at graph compilation; the render path only stores and loads
//! atomics, so it neither allocates nor locks.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use float_core::TrackKind;

use crate::GraphCompileError;

/// Allocates one channel of zeroed atomic samples outside the RT path.
pub(crate) fn atomic_channel(frames: usize) -> Vec<AtomicU32> {
    (0..frames).map(|_| AtomicU32::new(0)).collect()
}

/// Loads one sample from an atomic channel. Scratch channels are written and
/// consumed by a single render invocation; atomics only make the graph `Sync`.
pub(crate) fn load(channel: &[AtomicU32], frame: usize) -> f32 {
    f32::from_bits(channel[frame].load(Ordering::Relaxed))
}

/// Stores one sample into an atomic channel.
pub(crate) fn store(channel: &[AtomicU32], frame: usize, value: f32) {
    channel[frame].store(value.to_bits(), Ordering::Relaxed);
}

/// Fixed-delay single-channel FIFO between a sandbox and the graph.
///
/// With a pre-fill of `delay` zeros and at most `delay` frames popped per call,
/// pushing each call's returned block and popping the current call's frames
/// delays the stream by exactly `delay` frames for any chunking.
pub(crate) struct LatencyFifo {
    samples: Vec<AtomicU32>,
    read: AtomicUsize,
    len: AtomicUsize,
}

impl LatencyFifo {
    /// Creates a FIFO holding `delay` zeros with room for one more block.
    pub(crate) fn new(delay: usize) -> Self {
        let capacity = delay.saturating_mul(2).max(1);
        Self {
            samples: atomic_channel(capacity),
            read: AtomicUsize::new(0),
            len: AtomicUsize::new(delay),
        }
    }

    /// Number of bytes owned by this FIFO's sample allocation.
    pub(crate) fn allocated_bytes(&self) -> usize {
        self.samples
            .len()
            .saturating_mul(std::mem::size_of::<AtomicU32>())
    }

    /// Clears history without changing the running FIFO clock.
    pub(crate) fn clear_samples(&self) {
        for sample in &self.samples {
            sample.store(0, Ordering::Relaxed);
        }
    }

    /// Clears stored samples and retains the remaining fixed delay after a gap.
    /// `delay` is the graph's fixed block delay. `priming_frames` is the
    /// remaining zero prefix after accounting for the prior-block contribution,
    /// not the rejected interval length.
    pub(crate) fn clear_after_gap(&self, delay: usize, priming_frames: usize) {
        for sample in &self.samples {
            sample.store(0, Ordering::Relaxed);
        }
        self.read.store(0, Ordering::Relaxed);
        self.len.store(
            priming_frames.min(delay).min(self.samples.len()),
            Ordering::Relaxed,
        );
    }

    /// Appends one sample. A full FIFO drops the oldest sample so the render
    /// path never grows; this only happens if a caller violates the contract.
    pub(crate) fn push(&self, value: f32) {
        let capacity = self.samples.len();
        let len = self.len.load(Ordering::Relaxed);
        let read = self.read.load(Ordering::Relaxed);
        if len == capacity {
            self.read.store((read + 1) % capacity, Ordering::Relaxed);
            store(&self.samples, (read + len) % capacity, value);
            return;
        }
        store(&self.samples, (read + len) % capacity, value);
        self.len.store(len + 1, Ordering::Relaxed);
    }

    /// Removes the oldest sample, or returns silence when empty.
    pub(crate) fn pop(&self) -> f32 {
        let len = self.len.load(Ordering::Relaxed);
        if len == 0 {
            return 0.0;
        }
        let read = self.read.load(Ordering::Relaxed);
        let value = load(&self.samples, read);
        self.read
            .store((read + 1) % self.samples.len(), Ordering::Relaxed);
        self.len.store(len - 1, Ordering::Relaxed);
        value
    }
}

/// Stereo delay line for one plug-in bus route, with a runtime-adjustable delay.
pub(crate) struct RouteDelay {
    left: Vec<AtomicU32>,
    right: Vec<AtomicU32>,
    cursor: AtomicUsize,
    delay: AtomicU32,
}

impl RouteDelay {
    /// Largest delay a route can compensate, in frames.
    pub(crate) const MAX_DELAY_FRAMES: usize = 1 << 16;

    /// Allocates a delay line sized for `max_delay` frames.
    pub(crate) fn new(max_delay: usize) -> Self {
        let capacity = max_delay.min(Self::MAX_DELAY_FRAMES) + 1;
        Self {
            left: atomic_channel(capacity),
            right: atomic_channel(capacity),
            cursor: AtomicUsize::new(0),
            delay: AtomicU32::new(0),
        }
    }

    /// Number of bytes owned by the two sample rings.
    pub(crate) fn allocated_bytes(&self) -> usize {
        self.left
            .len()
            .checked_add(self.right.len())
            .and_then(|samples| samples.checked_mul(std::mem::size_of::<AtomicU32>()))
            .unwrap_or(usize::MAX)
    }

    /// Sets the delay, clamped to the allocated capacity.
    pub(crate) fn set_delay(&self, delay: u32) {
        let limit = (self.left.len() - 1) as u32;
        self.delay.store(delay.min(limit), Ordering::Release);
    }

    /// Current delay in frames.
    pub(crate) fn delay(&self) -> u32 {
        self.delay.load(Ordering::Acquire)
    }

    /// Whether [`Self::copy_compatible_history_from`] would accept `source`.
    ///
    /// Reads only capacities and delays, so a caller can validate every pair
    /// before it writes any history.
    pub(crate) fn history_compatible_with(&self, source: &Self) -> bool {
        let capacity = self.left.len();
        capacity == source.left.len()
            && self.right.len() == source.right.len()
            && capacity == self.right.len()
            && self.delay.load(Ordering::Acquire) == source.delay.load(Ordering::Acquire)
    }

    /// Copies the active history from a compatible route in O(active delay).
    ///
    /// The caller must hold exclusive, coherent rendering leases for both routes
    /// and ensure source workers are quiescent. Atomic fields alone do not provide
    /// a coherent snapshot during concurrent rendering.
    pub(crate) fn copy_compatible_history_from(&self, source: &Self) -> bool {
        if !self.history_compatible_with(source) {
            return false;
        }
        let capacity = self.left.len();
        let delay = self.delay.load(Ordering::Acquire) as usize;
        let cursor = source.cursor.load(Ordering::Relaxed);
        let start = (cursor + capacity - delay) % capacity;
        for offset in 0..delay {
            let index = (start + offset) % capacity;
            self.left[index].store(
                source.left[index].load(Ordering::Relaxed),
                Ordering::Relaxed,
            );
            self.right[index].store(
                source.right[index].load(Ordering::Relaxed),
                Ordering::Relaxed,
            );
        }
        self.cursor.store(cursor, Ordering::Relaxed);
        true
    }

    /// Silences the samples the next `delay` reads would return, in O(active delay).
    ///
    /// The clock is unchanged, and a route without delay is not touched.
    pub(crate) fn clear_pending(&self) {
        let capacity = self.left.len();
        let delay = self.delay() as usize;
        let start = self.cursor.load(Ordering::Relaxed) + capacity - delay;
        for offset in 0..delay {
            let index = (start + offset) % capacity;
            store(&self.left, index, 0.0);
            store(&self.right, index, 0.0);
        }
    }

    /// Returns the samples the next `delay` reads will return, oldest first.
    #[cfg(test)]
    pub(crate) fn pending_history_bits_for_test(&self) -> Vec<(u32, u32)> {
        let capacity = self.left.len();
        let delay = self.delay() as usize;
        let cursor = self.cursor.load(Ordering::Relaxed);
        let start = (cursor + capacity - delay) % capacity;
        (0..delay)
            .map(|offset| {
                let index = (start + offset) % capacity;
                (
                    self.left[index].load(Ordering::Relaxed),
                    self.right[index].load(Ordering::Relaxed),
                )
            })
            .collect()
    }

    /// Whether every stored sample is zero and the cursor is at its origin.
    #[cfg(test)]
    pub(crate) fn is_pristine_for_test(&self) -> bool {
        self.cursor.load(Ordering::Relaxed) == 0
            && self
                .left
                .iter()
                .chain(&self.right)
                .all(|sample| sample.load(Ordering::Relaxed) == 0)
    }

    /// Writes one frame and returns the frame written `delay` frames earlier.
    pub(crate) fn process(&self, left: f32, right: f32) -> (f32, f32) {
        let capacity = self.left.len();
        let cursor = self.cursor.load(Ordering::Relaxed);
        store(&self.left, cursor, left);
        store(&self.right, cursor, right);
        let delay = self.delay.load(Ordering::Acquire) as usize;
        let read = (cursor + capacity - delay) % capacity;
        self.cursor
            .store((cursor + 1) % capacity, Ordering::Relaxed);
        (load(&self.left, read), load(&self.right, read))
    }
}

/// Orders every mixable track so that each routing source renders before its
/// destination. `edges` are enabled `(source, destination)` track indices.
///
/// Audio and MIDI tracks without incoming edges keep their relative order, so a
/// project without plug-in routes renders tracks in the same sequence as before.
/// A cycle is rejected rather than broken arbitrarily.
pub(crate) fn plan_track_order(
    kinds: &[TrackKind],
    edges: &[(usize, usize)],
) -> Result<Vec<usize>, GraphCompileError> {
    let routed =
        |kind: TrackKind| matches!(kind, TrackKind::Audio | TrackKind::Midi | TrackKind::Bus);
    let nodes = kinds
        .iter()
        .enumerate()
        .filter_map(|(index, kind)| routed(*kind).then_some(index))
        .collect::<Vec<_>>();
    let mut indegree = vec![0_usize; kinds.len()];
    for &(source, destination) in edges {
        if source == destination {
            return Err(GraphCompileError::RoutingCycle);
        }
        if routed(kinds[source]) && routed(kinds[destination]) {
            indegree[destination] += 1;
        }
    }
    let mut order = Vec::with_capacity(nodes.len());
    let mut emitted = vec![false; kinds.len()];
    while order.len() < nodes.len() {
        let Some(next) = nodes
            .iter()
            .copied()
            .find(|&node| !emitted[node] && indegree[node] == 0)
        else {
            return Err(GraphCompileError::RoutingCycle);
        };
        emitted[next] = true;
        order.push(next);
        for &(source, destination) in edges {
            if source == next && routed(kinds[destination]) {
                indegree[destination] -= 1;
            }
        }
    }
    Ok(order)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_delay_clear_pending_silences_old_frames_and_keeps_the_delay() {
        const DELAY: u32 = 5;
        // More frames than the ring holds, so the pending range also wraps.
        for before in [3, 8, 11, 40] {
            let route = RouteDelay::new(7);
            route.set_delay(DELAY);
            for n in 0..before {
                route.process(1.0 + n as f32, -1.0 - n as f32);
            }
            route.clear_pending();
            for n in 0..20_u32 {
                let expected = n.checked_sub(DELAY).map_or(0.0, |n| 100.0 + n as f32);
                let got = route.process(100.0 + n as f32, -100.0 - n as f32);
                assert_eq!(got, (expected, -expected), "before={before} n={n}");
            }
        }
    }

    #[test]
    fn fifo_delay_is_constant_for_any_chunking() {
        const DELAY: usize = 8;
        let input = (1..=64).map(|value| value as f32).collect::<Vec<_>>();
        for chunks in [
            vec![8; 8],
            vec![3, 5, 8, 1, 7, 8, 8, 8, 8, 8],
            vec![1; 64],
            vec![8, 2, 6, 8, 4, 4, 8, 8, 8, 8],
        ] {
            let fifo = LatencyFifo::new(DELAY);
            let mut previous: &[f32] = &[];
            let mut offset = 0;
            let mut output = Vec::new();
            for frames in chunks {
                // A sandbox returns the previous call's block on this call.
                for &sample in previous {
                    fifo.push(sample);
                }
                previous = &input[offset..offset + frames];
                offset += frames;
                output.extend((0..frames).map(|_| fifo.pop()));
            }
            assert_eq!(output.len(), 64);
            assert!(output[..DELAY].iter().all(|sample| *sample == 0.0));
            assert_eq!(&output[DELAY..], &input[..64 - DELAY]);
        }
    }

    #[test]
    fn fifo_recovery_preserves_delay_when_returned_block_is_shorter_than_callback() {
        const DELAY: usize = 128;
        let fifo = LatencyFifo::new(DELAY);
        // On the first resumed call, a 64-frame refusal means the child can
        // return only 64 frames while the host requests 96.
        fifo.clear_after_gap(DELAY, DELAY - 64);
        for sample in 1..=64 {
            fifo.push(sample as f32);
        }
        let first = (0..96).map(|_| fifo.pop()).collect::<Vec<_>>();
        assert_eq!(first.iter().filter(|sample| **sample == 0.0).count(), 64);
        assert_eq!(
            &first[64..],
            &(1..=32).map(|n| n as f32).collect::<Vec<_>>()
        );
        for sample in 65..=160 {
            fifo.push(sample as f32);
        }
        let second = (0..96).map(|_| fifo.pop()).collect::<Vec<_>>();
        assert_eq!(second, (33..=128).map(|n| n as f32).collect::<Vec<_>>());
    }

    #[test]
    fn fifo_gap_rebases_against_independent_time_indexed_reference() {
        const DELAY: usize = 7;
        let fifo = LatencyFifo::new(DELAY);
        let mut source_clock = 0_usize;
        let mut previous_return = Vec::new();
        let mut resume_origin = 0_usize;
        let schedule = [
            (true, 3),
            (true, 5),
            (false, 2),
            (true, 2),
            (true, 4),
            (false, 4),
            (false, 1),
            (true, 1),
            (true, 6),
            (true, 3),
            (false, 3),
            (true, 2),
            (true, 5),
            (true, 4),
            (true, 1),
            (true, 6),
        ];
        for (step, (valid, frames)) in schedule.into_iter().enumerate() {
            if !valid {
                fifo.clear_after_gap(DELAY, DELAY.saturating_sub(frames));
                previous_return = vec![0.0; frames];
                source_clock += frames;
                resume_origin = source_clock;
                continue;
            }
            for &sample in &previous_return {
                fifo.push(sample);
            }
            let input_start = source_clock;
            let mut expected = Vec::with_capacity(frames);
            for _ in 0..frames {
                let frame = source_clock;
                expected.push(if frame >= resume_origin + DELAY {
                    (frame - DELAY + 1) as f32
                } else {
                    0.0
                });
                source_clock += 1;
            }
            let actual = (0..frames).map(|_| fifo.pop()).collect::<Vec<_>>();
            assert_eq!(actual, expected, "valid step {step}");
            previous_return = (0..frames)
                .map(|offset| (input_start + offset + 1) as f32)
                .collect();
        }
    }

    #[test]
    fn route_delay_reads_back_after_configured_frames_and_clamps() {
        let route = RouteDelay::new(4);
        route.set_delay(2);
        let outputs = (1..=5)
            .map(|value| route.process(value as f32, -(value as f32)))
            .collect::<Vec<_>>();
        assert_eq!(
            outputs,
            vec![
                (0.0, 0.0),
                (0.0, 0.0),
                (1.0, -1.0),
                (2.0, -2.0),
                (3.0, -3.0)
            ]
        );
        route.set_delay(1_000);
        assert_eq!(route.delay(), 4);
    }

    fn m1_bus_fader_pdc_history_input(frame: usize) -> (f32, f32) {
        ((frame as f32 + 1.0) * 0.25, -((frame as f32 + 3.0) * 0.5))
    }

    fn m1_bus_fader_pdc_history_snapshot(route: &RouteDelay) -> (Vec<u32>, Vec<u32>, usize, u32) {
        (
            route
                .left
                .iter()
                .map(|x| x.load(Ordering::Relaxed))
                .collect(),
            route
                .right
                .iter()
                .map(|x| x.load(Ordering::Relaxed))
                .collect(),
            route.cursor.load(Ordering::Relaxed),
            route.delay(),
        )
    }

    #[test]
    fn m1_bus_fader_pdc_history_continues_across_wraps_and_delay_limits() {
        for (max_delay, delay) in [
            (4, 0),
            (4, 1),
            (4, 4),
            (RouteDelay::MAX_DELAY_FRAMES, RouteDelay::MAX_DELAY_FRAMES),
        ] {
            let source = RouteDelay::new(max_delay);
            let target = RouteDelay::new(max_delay);
            source.set_delay(delay as u32);
            target.set_delay(delay as u32);
            let capacity = max_delay + 1;
            let prefix = capacity * 2 + capacity / 2;
            for frame in 0..prefix {
                let (left, right) = m1_bus_fader_pdc_history_input(frame);
                source.process(left, right);
                target.process(-left, -right);
            }
            let before_source = m1_bus_fader_pdc_history_snapshot(&source);
            let before_target = m1_bus_fader_pdc_history_snapshot(&target);
            assert!(target.copy_compatible_history_from(&source));
            assert_eq!(m1_bus_fader_pdc_history_snapshot(&source), before_source);
            let after = m1_bus_fader_pdc_history_snapshot(&target);
            assert_eq!(after.0.len(), capacity);
            assert_eq!(after.1.len(), capacity);
            assert_eq!(after.2, before_source.2);
            assert_eq!(after.3, delay as u32);
            for index in 0..capacity {
                let start = (before_source.2 + capacity - delay) % capacity;
                let in_history = (index + capacity - start) % capacity < delay;
                assert_eq!(
                    after.0[index],
                    if in_history {
                        before_source.0[index]
                    } else {
                        before_target.0[index]
                    }
                );
                assert_eq!(
                    after.1[index],
                    if in_history {
                        before_source.1[index]
                    } else {
                        before_target.1[index]
                    }
                );
            }
            for frame in prefix..prefix + capacity * 3 {
                let input = m1_bus_fader_pdc_history_input(frame);
                let expected = m1_bus_fader_pdc_history_input(frame - delay);
                let actual = target.process(input.0, input.1);
                let continued = source.process(input.0, input.1);
                assert_eq!(
                    (actual.0.to_bits(), actual.1.to_bits()),
                    (expected.0.to_bits(), expected.1.to_bits())
                );
                assert_eq!(
                    (actual.0.to_bits(), actual.1.to_bits()),
                    (continued.0.to_bits(), continued.1.to_bits())
                );
            }
            let source_before = m1_bus_fader_pdc_history_snapshot(&source);
            for frame in 0..capacity * 2 {
                let input = m1_bus_fader_pdc_history_input(frame);
                target.process(-input.0, input.1 * 2.0);
            }
            assert_eq!(m1_bus_fader_pdc_history_snapshot(&source), source_before);
        }
    }

    #[test]
    fn m1_bus_fader_pdc_history_rejects_incompatible_without_mutation() {
        for (source_capacity, source_delay) in [(5, 2), (4, 1)] {
            let source = RouteDelay::new(source_capacity);
            let target = RouteDelay::new(4);
            let control = RouteDelay::new(4);
            source.set_delay(source_delay);
            target.set_delay(2);
            control.set_delay(2);
            for frame in 0..13 {
                let input = m1_bus_fader_pdc_history_input(frame);
                source.process(-input.0, input.1);
                target.process(input.0, input.1);
                control.process(input.0, input.1);
            }
            let before = m1_bus_fader_pdc_history_snapshot(&target);
            assert!(!target.copy_compatible_history_from(&source));
            assert_eq!(m1_bus_fader_pdc_history_snapshot(&target), before);
            for frame in 13..33 {
                let input = m1_bus_fader_pdc_history_input(frame);
                let actual = target.process(input.0, input.1);
                let expected = control.process(input.0, input.1);
                assert_eq!(
                    (actual.0.to_bits(), actual.1.to_bits()),
                    (expected.0.to_bits(), expected.1.to_bits())
                );
            }
        }
    }

    #[test]
    fn track_order_places_route_sources_first_and_rejects_cycles() {
        let kinds = [
            TrackKind::Audio,
            TrackKind::Audio,
            TrackKind::Bus,
            TrackKind::Master,
        ];
        assert_eq!(plan_track_order(&kinds, &[]).unwrap(), vec![0, 1, 2]);
        assert_eq!(
            plan_track_order(&kinds, &[(1, 0), (0, 2)]).unwrap(),
            vec![1, 0, 2]
        );
        assert_eq!(
            plan_track_order(&kinds, &[(0, 1), (1, 0)]),
            Err(GraphCompileError::RoutingCycle)
        );
    }
}
