//! Runtime-only transport ownership; transport is not a project Command.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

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
        self.shared.seek_epoch.fetch_add(1, Ordering::AcqRel);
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

    /// Sets whether MIDI notes active at a discontinuous start are chased.
    pub fn set_note_chase_enabled(&self, enabled: bool) {
        self.shared
            .note_chase_enabled
            .store(enabled, Ordering::Release);
    }

    /// Returns whether MIDI note chase is enabled.
    pub fn note_chase_enabled(&self) -> bool {
        self.shared.note_chase_enabled.load(Ordering::Acquire)
    }

    /// Sets whether the metronome click is enabled.
    pub fn set_metronome_enabled(&self, enabled: bool) {
        self.shared
            .metronome_enabled
            .store(enabled, Ordering::Release);
    }

    /// Returns whether the metronome click is enabled.
    pub fn is_metronome_enabled(&self) -> bool {
        self.shared.metronome_enabled.load(Ordering::Acquire)
    }

    /// Sets the metronome click volume (typically 0.0 to 1.0).
    pub fn set_metronome_volume(&self, volume: f32) {
        self.shared
            .metronome_volume
            .store(volume.to_bits(), Ordering::Release);
    }

    /// Returns the metronome click volume.
    pub fn metronome_volume(&self) -> f32 {
        f32::from_bits(self.shared.metronome_volume.load(Ordering::Acquire))
    }
}

#[derive(Debug)]
pub(crate) struct TransportState {
    playing: AtomicBool,
    position: AtomicU64,
    seek_epoch: AtomicU64,
    loop_enabled: AtomicBool,
    loop_start: AtomicU64,
    loop_end: AtomicU64,
    note_chase_enabled: AtomicBool,
    pub(crate) metronome_enabled: AtomicBool,
    pub(crate) metronome_volume: AtomicU32,
}

impl TransportState {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            playing: AtomicBool::new(false),
            position: AtomicU64::new(0),
            seek_epoch: AtomicU64::new(0),
            loop_enabled: AtomicBool::new(false),
            loop_start: AtomicU64::new(0),
            loop_end: AtomicU64::new(0),
            note_chase_enabled: AtomicBool::new(true),
            metronome_enabled: AtomicBool::new(false),
            metronome_volume: AtomicU32::new(0.5f32.to_bits()),
        })
    }

    pub(crate) fn playing(&self) -> bool {
        self.playing.load(Ordering::Acquire)
    }

    pub(crate) fn position(&self) -> u64 {
        self.position.load(Ordering::Acquire)
    }

    pub(crate) fn seek_epoch(&self) -> u64 {
        self.seek_epoch.load(Ordering::Acquire)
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

    pub(crate) fn note_chase_enabled(&self) -> bool {
        self.note_chase_enabled.load(Ordering::Acquire)
    }

    pub(crate) fn metronome_enabled(&self) -> bool {
        self.metronome_enabled.load(Ordering::Acquire)
    }

    pub(crate) fn metronome_volume(&self) -> f32 {
        f32::from_bits(self.metronome_volume.load(Ordering::Acquire))
    }

    /// Publishes the position reached by one callback that started at `from`.
    ///
    /// A Service-side seek stores a new position while the callback renders. A
    /// plain store here overwrote it with `from + frames`, silently dropping the
    /// seek, so the advance only lands if the position is still `from`.
    pub(crate) fn advance_from(&self, from: u64, position: u64) -> bool {
        self.position
            .compare_exchange(from, position, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seek_during_a_callback_is_not_overwritten_by_the_advance() {
        let (control, state) = transport_pair();
        control.seek(1_000);
        let callback_start = state.position();
        // The Service seeks while the RT callback is still rendering.
        control.seek(48_000);
        assert!(!state.advance_from(callback_start, callback_start + 128));
        assert_eq!(control.position(), 48_000);

        let callback_start = state.position();
        assert!(state.advance_from(callback_start, callback_start + 128));
        assert_eq!(control.position(), 48_128);
    }
}
