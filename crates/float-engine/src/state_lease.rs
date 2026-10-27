//! Group-scoped, nonblocking authority for synchronous DSP and core worker jobs.
//!
//! Graph pools retain the same lease across adoption. One guard may be loaned to
//! workers on disjoint tracks, and must remain alive until every loaned job completes,
//! even after the callback deadline. This lease does not qualify asynchronous
//! foreign-helper completion or quiescence; helpers require their own bounded barrier.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Shared nonblocking authority for one graph pool's DSP state.
#[derive(Default)]
pub(crate) struct StateLease {
    held: AtomicBool,
}

impl StateLease {
    pub(crate) fn try_acquire(self: &Arc<Self>) -> Option<StateLeaseGuard> {
        self.held
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| StateLeaseGuard {
                lease: Arc::clone(self),
            })
    }

    pub(crate) fn is_quiescent(&self) -> bool {
        !self.held.load(Ordering::Acquire)
    }
}

/// Keeps the graph's DSP state leased until all synchronous work using it completes.
pub(crate) struct StateLeaseGuard {
    lease: Arc<StateLease>,
}

impl Drop for StateLeaseGuard {
    fn drop(&mut self) {
        self.lease.held.store(false, Ordering::Release);
    }
}
