//! Runtime-only transport ownership; transport is not a project Command.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// v3 §5 Service-side Play/Stop/Seek control.
#[derive(Clone, Debug)]
pub struct TransportControl {
    shared: Arc<TransportState>,
}

impl TransportControl {
    /// Starts timeline advancement from the current position.
    pub fn play(&self) {
        self.shared.playing.store(true, Ordering::Release);
    }

    /// Stops advancement while preserving the current position.
    pub fn stop(&self) {
        self.shared.playing.store(false, Ordering::Release);
    }

    /// Moves the RT timeline position to an absolute project sample.
    pub fn seek(&self, sample: u64) {
        self.shared.position.store(sample, Ordering::Release);
    }

    /// Returns whether RT is currently advancing.
    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Acquire)
    }

    /// Returns the latest RT-published timeline position.
    pub fn position(&self) -> u64 {
        self.shared.position.load(Ordering::Acquire)
    }
}

#[derive(Debug)]
pub(crate) struct TransportState {
    playing: AtomicBool,
    position: AtomicU64,
}

impl TransportState {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            playing: AtomicBool::new(false),
            position: AtomicU64::new(0),
        })
    }

    pub(crate) fn playing(&self) -> bool {
        self.playing.load(Ordering::Acquire)
    }

    pub(crate) fn position(&self) -> u64 {
        self.position.load(Ordering::Acquire)
    }

    pub(crate) fn advance_to(&self, position: u64) {
        self.position.store(position, Ordering::Release);
    }
}

pub(crate) fn transport_pair() -> (TransportControl, Arc<TransportState>) {
    let shared = TransportState::new();
    (
        TransportControl {
            shared: Arc::clone(&shared),
        },
        shared,
    )
}
