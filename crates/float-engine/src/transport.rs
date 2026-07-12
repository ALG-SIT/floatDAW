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

    /// Sets the runtime transport loop region.
    pub fn set_loop(&self, enabled: bool, start_sample: u64, end_sample: u64) {
        self.shared.set_loop(enabled, start_sample, end_sample);
    }

    /// Returns whether RT is currently advancing.
    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Acquire)
    }

    /// Returns the latest RT-published timeline position.
    pub fn position(&self) -> u64 {
        self.shared.position.load(Ordering::Acquire)
    }

    /// Returns whether loop playback is enabled.
    pub fn loop_enabled(&self) -> bool {
        self.shared.loop_enabled.load(Ordering::Acquire)
    }

    /// Returns the loop start sample.
    pub fn loop_start(&self) -> u64 {
        self.shared.loop_start.load(Ordering::Acquire)
    }

    /// Returns the loop end sample.
    pub fn loop_end(&self) -> u64 {
        self.shared.loop_end.load(Ordering::Acquire)
    }
}

#[derive(Debug)]
pub(crate) struct TransportState {
    playing: AtomicBool,
    position: AtomicU64,
    loop_enabled: AtomicBool,
    loop_start: AtomicU64,
    loop_end: AtomicU64,
}

impl TransportState {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            playing: AtomicBool::new(false),
            position: AtomicU64::new(0),
            loop_enabled: AtomicBool::new(false),
            loop_start: AtomicU64::new(0),
            loop_end: AtomicU64::new(0),
        })
    }

    pub(crate) fn playing(&self) -> bool {
        self.playing.load(Ordering::Acquire)
    }

    pub(crate) fn position(&self) -> u64 {
        self.position.load(Ordering::Acquire)
    }

    pub(crate) fn loop_enabled(&self) -> bool {
        self.loop_enabled.load(Ordering::Acquire)
    }

    pub(crate) fn loop_start(&self) -> u64 {
        self.loop_start.load(Ordering::Acquire)
    }

    pub(crate) fn loop_end(&self) -> u64 {
        self.loop_end.load(Ordering::Acquire)
    }

    pub(crate) fn advance_to(&self, position: u64) {
        self.position.store(position, Ordering::Release);
    }

    pub(crate) fn set_loop(&self, enabled: bool, start: u64, end: u64) {
        self.loop_enabled.store(enabled, Ordering::Release);
        self.loop_start.store(start, Ordering::Release);
        self.loop_end.store(end, Ordering::Release);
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
