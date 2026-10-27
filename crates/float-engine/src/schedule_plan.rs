//! Static track partitioning and callback-relative worker adoption budgets.

use std::ops::Range;

/// Source of the callback and downstream time estimates used by a worker budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetProvenance {
    /// Chosen conservatively by configuration.
    Configured,
    /// Measured on the target workload and hardware profile.
    Measured,
}

/// Callback time reserved for worker completion and required downstream work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallbackBudget {
    /// Total callback budget from callback start, in nanoseconds.
    pub callback_ns: u64,
    /// Mandatory Master, mix, fallback, SRC, conversion, and safety reserve in nanoseconds.
    pub downstream_reserve_ns: u64,
    /// Latest worker adoption offset from callback start, in nanoseconds.
    pub adoption_window_ns: u64,
    /// How the budget was selected.
    pub provenance: BudgetProvenance,
}

impl CallbackBudget {
    /// Validates a callback budget and reserves time for all mandatory downstream work.
    pub fn new(
        callback_ns: u64,
        downstream_reserve_ns: u64,
        provenance: BudgetProvenance,
    ) -> Option<Self> {
        let adoption_window_ns = callback_ns.checked_sub(downstream_reserve_ns)?;
        if callback_ns == 0 || downstream_reserve_ns == 0 || adoption_window_ns == 0 {
            return None;
        }
        Some(Self {
            callback_ns,
            downstream_reserve_ns,
            adoption_window_ns,
            provenance,
        })
    }

    /// Returns whether a completed worker result may still be adopted.
    pub const fn may_adopt_at(self, now_ns: u64, callback_start_ns: u64) -> bool {
        match callback_start_ns.checked_add(self.adoption_window_ns) {
            Some(deadline_ns) => now_ns < deadline_ns,
            None => false,
        }
    }
}

/// Coarse contiguous track work assigned to the prestarted workers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SchedulePlan {
    workers: usize,
    serial_track_threshold: usize,
}

impl SchedulePlan {
    /// Creates a fixed worker partition profile.
    pub const fn new(workers: usize, serial_track_threshold: usize) -> Option<Self> {
        if workers == 0 {
            return None;
        }
        Some(Self {
            workers,
            serial_track_threshold,
        })
    }

    /// Returns whether the graph should use the serial path for this profile.
    pub const fn should_render_serially(self, track_count: usize) -> bool {
        track_count <= self.serial_track_threshold
    }

    /// Returns one worker's contiguous track range for this block.
    pub fn track_range(self, worker_index: usize, track_count: usize) -> Option<Range<usize>> {
        if worker_index >= self.workers {
            return None;
        }
        let base = track_count / self.workers;
        let remainder = track_count % self.workers;
        let start = worker_index
            .checked_mul(base)?
            .checked_add(worker_index.min(remainder))?;
        let length = base + usize::from(worker_index < remainder);
        let end = start.checked_add(length)?;
        Some(start..end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m4_budget_reserves_downstream_and_rejects_exhaustion() {
        let budget = CallbackBudget::new(10_000, 3_000, BudgetProvenance::Measured).unwrap();
        assert_eq!(budget.adoption_window_ns, 7_000);
        assert!(!budget.may_adopt_at(7_000, 0));
        assert!(!budget.may_adopt_at(7_001, 0));
        assert!(budget.may_adopt_at(6_999, 0));
        assert!(CallbackBudget::new(3_000, 3_000, BudgetProvenance::Configured).is_none());
        assert!(CallbackBudget::new(5_000, 6_000, BudgetProvenance::Configured).is_none());
        assert!(!budget.may_adopt_at(0, u64::MAX));
    }

    #[test]
    fn m4_plan_assigns_balanced_contiguous_ranges_and_small_graph_serial_mode() {
        let plan = SchedulePlan::new(2, 2).unwrap();
        assert_eq!(plan.track_range(0, 5), Some(0..3));
        assert_eq!(plan.track_range(1, 5), Some(3..5));
        assert!(plan.should_render_serially(2));
        assert!(!plan.should_render_serially(3));
    }
}
