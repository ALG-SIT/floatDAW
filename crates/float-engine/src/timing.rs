//! Allocation-free callback timing aggregation.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

const TIMING_CAPACITY: usize = 4_096;

/// Meaning of the values in a callback timing summary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CallbackTimingKind {
    /// Time spent processing a callback on the audio thread.
    #[default]
    ProcessingDuration,
    /// Time between callback arrivals as measured by the audio backend.
    ArrivalInterval,
}

/// Control-side summary of callback durations or backend-native arrival intervals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CallbackTimingSummary {
    /// Whether values measure RT processing time or callback arrival spacing.
    pub kind: CallbackTimingKind,
    /// Monotonic number of measurements recorded, including measurements evicted from the ring.
    pub total_measurement_count: u64,
    /// Median callback timing measurement in nanoseconds.
    pub median_ns: u64,
    /// 99th percentile callback timing measurement in nanoseconds.
    pub p99_ns: u64,
    /// Maximum callback timing measurement in nanoseconds.
    pub max_ns: u64,
    /// Number of measurements larger than the configured callback deadline.
    pub xrun_count: u64,
    /// Number of retained measurements represented by this summary.
    pub sample_count: usize,
}

struct CallbackTimingInner {
    intervals: Box<[AtomicU64]>,
    write_index: AtomicUsize,
    measurement_sequence: AtomicU64,
    previous_timestamp_ns: AtomicU64,
    xrun_count: AtomicU64,
    kind: CallbackTimingKind,
}

/// Cloneable RT-side probe backed by a fixed-capacity atomic ring.
#[derive(Clone)]
pub struct CallbackTimingProbe {
    inner: Arc<CallbackTimingInner>,
}

impl Default for CallbackTimingProbe {
    fn default() -> Self {
        Self::new()
    }
}

impl CallbackTimingProbe {
    /// Allocates the fixed ring before callback delivery begins.
    pub fn new() -> Self {
        Self::with_kind(CallbackTimingKind::ProcessingDuration)
    }

    /// Allocates a probe for backend callback arrival intervals.
    pub fn new_arrival_intervals() -> Self {
        Self::with_kind(CallbackTimingKind::ArrivalInterval)
    }

    fn with_kind(kind: CallbackTimingKind) -> Self {
        Self {
            inner: Arc::new(CallbackTimingInner {
                intervals: (0..TIMING_CAPACITY).map(|_| AtomicU64::new(0)).collect(),
                write_index: AtomicUsize::new(0),
                measurement_sequence: AtomicU64::new(0),
                previous_timestamp_ns: AtomicU64::new(0),
                xrun_count: AtomicU64::new(0),
                kind,
            }),
        }
    }

    /// Records one backend-native callback invocation timestamp without allocation or locking.
    ///
    /// Arrival intervals fluctuate around one period even when every callback
    /// completes. Only an interval spanning at least two periods proves that
    /// an entire scheduled callback period was missed.
    pub fn record_timestamp(&self, timestamp_ns: u64, deadline_ns: u64) {
        let previous = self
            .inner
            .previous_timestamp_ns
            .swap(timestamp_ns, Ordering::Relaxed);
        if previous == 0 || timestamp_ns < previous {
            return;
        }
        let interval_ns = timestamp_ns - previous;
        let skipped_period = deadline_ns > 0 && interval_ns >= deadline_ns.saturating_mul(2);
        self.record_sample(interval_ns, skipped_period);
    }

    /// Records one already-measured callback duration or interval without allocation or locking.
    pub(crate) fn record_measurement(&self, measured_ns: u64, deadline_ns: u64) {
        self.record_sample(measured_ns, deadline_ns > 0 && measured_ns > deadline_ns);
    }

    fn record_sample(&self, measured_ns: u64, xrun: bool) {
        let index = self.inner.write_index.fetch_add(1, Ordering::Relaxed);
        self.inner.intervals[index % TIMING_CAPACITY].store(measured_ns, Ordering::Release);
        self.inner
            .measurement_sequence
            .fetch_add(1, Ordering::Release);
        if xrun {
            self.inner.xrun_count.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Aggregates a stable control-side percentile snapshot.
    pub fn summary(&self) -> CallbackTimingSummary {
        let written = self.inner.write_index.load(Ordering::Acquire);
        let measurement_sequence = self.inner.measurement_sequence.load(Ordering::Acquire);
        let count = written.min(TIMING_CAPACITY);
        if count == 0 {
            return CallbackTimingSummary {
                kind: self.inner.kind,
                total_measurement_count: measurement_sequence,
                xrun_count: self.inner.xrun_count.load(Ordering::Acquire),
                ..CallbackTimingSummary::default()
            };
        }
        let mut values = self
            .inner
            .intervals
            .iter()
            .take(count)
            .map(|value| value.load(Ordering::Acquire))
            .filter(|value| *value > 0)
            .collect::<Vec<_>>();
        values.sort_unstable();
        let sample_count = values.len();
        if sample_count == 0 {
            return CallbackTimingSummary {
                kind: self.inner.kind,
                total_measurement_count: measurement_sequence,
                xrun_count: self.inner.xrun_count.load(Ordering::Acquire),
                ..CallbackTimingSummary::default()
            };
        }
        let percentile = |numerator: usize| {
            let index = (sample_count - 1).saturating_mul(numerator) / 100;
            values[index]
        };
        CallbackTimingSummary {
            kind: self.inner.kind,
            total_measurement_count: measurement_sequence,
            median_ns: percentile(50),
            p99_ns: percentile(99),
            max_ns: values[sample_count - 1],
            xrun_count: self.inner.xrun_count.load(Ordering::Acquire),
            sample_count,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_timestamps_report_percentiles_and_xruns() {
        let probe = CallbackTimingProbe::new();
        for timestamp in [1_000, 2_000, 3_100, 4_100, 7_200] {
            probe.record_timestamp(timestamp, 1_500);
        }
        let summary = probe.summary();
        assert_eq!(summary.sample_count, 4);
        assert_eq!(summary.total_measurement_count, 4);
        assert_eq!(summary.median_ns, 1_000);
        assert_eq!(summary.p99_ns, 1_100);
        assert_eq!(summary.max_ns, 3_100);
        assert_eq!(summary.xrun_count, 1);
    }

    #[test]
    fn measurement_sequence_advances_after_retained_ring_is_full() {
        let probe = CallbackTimingProbe::new_arrival_intervals();
        for timestamp in 1..=(TIMING_CAPACITY as u64 + 10) {
            probe.record_timestamp(timestamp * 10, 100);
        }

        let summary = probe.summary();
        assert_eq!(summary.kind, CallbackTimingKind::ArrivalInterval);
        assert_eq!(summary.sample_count, TIMING_CAPACITY);
        assert_eq!(summary.total_measurement_count, TIMING_CAPACITY as u64 + 9);
    }

    #[test]
    fn arrival_jitter_above_one_period_is_not_a_processing_xrun() {
        let probe = CallbackTimingProbe::new();
        probe.record_timestamp(1_000_000, 1_000_000);
        probe.record_timestamp(2_000_001, 1_000_000);
        assert_eq!(probe.summary().xrun_count, 0);
        probe.record_measurement(1_000_001, 1_000_000);
        assert_eq!(probe.summary().xrun_count, 1);
    }
}
