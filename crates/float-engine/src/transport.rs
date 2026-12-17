//! Runtime-only transport ownership; transport is not a project Command.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

const PLAYING: u8 = 1;
const CAPTURING_PLUGIN_STATE: u8 = 2;
const RECORDING: u8 = 4;
const HANDOFF_FROZEN: u8 = 8;
const SEEKING: u8 = 16;
const SETTING_LOOP: u8 = 32;
const LINEAR_AUDIO: u8 = 64;

/// Reserves live recording against stopped-only plug-in state capture.
/// Dropping the guard ends only the recording reservation, preserving Play/Stop.
pub struct RecordingGuard {
    transport: TransportControl,
}

impl RecordingGuard {
    /// Reserve a linear timeline before computing audio preroll or opening input.
    /// MIDI recording keeps the normal loop and transport behavior.
    pub fn reserve_linear_audio(&self) -> bool {
        if self
            .transport
            .update_activity(|state| {
                (state & (SEEKING | LINEAR_AUDIO) == 0).then_some(state | LINEAR_AUDIO)
            })
            .is_err()
        {
            return false;
        }
        // Invalidate a callback that already chose to wrap, without seeking or
        // losing a position that was published before we acquired the claim.
        self.transport.publish_position(None);
        true
    }

    /// Start accompaniment under this reservation.
    pub fn play(&self) -> bool {
        self.transport.play_inner(true)
    }

    /// Stop accompaniment after input stops or on startup rollback.
    pub fn stop(&self) {
        self.transport.stop_inner(true);
    }

    /// Position the transport for preroll or startup rollback.
    pub fn seek(&self, sample: u64) -> bool {
        self.transport.seek_inner(sample, true)
    }
}

impl Drop for RecordingGuard {
    fn drop(&mut self) {
        self.transport
            .shared
            .activity
            .fetch_and(!(RECORDING | LINEAR_AUDIO), Ordering::AcqRel);
    }
}

pub(crate) struct PluginStateCaptureGuard {
    transport: TransportControl,
}

impl Drop for PluginStateCaptureGuard {
    fn drop(&mut self) {
        // Releasing capture never starts or resumes playback.
        self.transport
            .shared
            .activity
            .fetch_and(!CAPTURING_PLUGIN_STATE, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod toggle_tests {
    use super::*;

    #[test]
    fn two_rapid_toggles_are_play_then_stop() {
        let (transport, _) = transport_pair();
        assert_eq!(transport.toggle_play(), Some(true));
        assert!(transport.is_playing());
        assert_eq!(transport.toggle_play(), Some(false));
        assert!(!transport.is_playing());
    }

    #[test]
    fn concurrent_toggles_and_other_writers_are_linearizable() {
        // Four togglers race an external stop()-writer. Every toggle is one compare-exchange that flips the
        // PLAYING bit, so each toggler's result must equal the bit it replaced, negated. Linearizable
        // invariant: (successful starts) - (toggle stops) - (external stops that stopped a playing
        // transport) equals the final playing bit, with no lost or doubled step.
        let (transport, _) = transport_pair();
        let starts = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let toggle_stops = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let running = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let mut togglers = Vec::new();
        for _ in 0..4 {
            let (t, starts, stops) = (
                transport.clone(),
                Arc::clone(&starts),
                Arc::clone(&toggle_stops),
            );
            togglers.push(std::thread::spawn(move || {
                for _ in 0..5_000 {
                    match t.toggle_play() {
                        Some(true) => starts.fetch_add(1, Ordering::Relaxed),
                        Some(false) => stops.fetch_add(1, Ordering::Relaxed),
                        None => unreachable!("no capture or handoff is active"),
                    };
                }
            }));
        }
        let (other, flag) = (transport.clone(), Arc::clone(&running));
        let writer = std::thread::spawn(move || {
            while flag.load(Ordering::Relaxed) {
                other.stop();
            }
        });
        for t in togglers {
            t.join().unwrap();
        }
        running.store(false, Ordering::Relaxed);
        writer.join().unwrap();
        let (starts, toggle_stops) = (
            starts.load(Ordering::Relaxed),
            toggle_stops.load(Ordering::Relaxed),
        );
        assert_eq!(
            starts + toggle_stops,
            20_000,
            "every toggle succeeded as exactly one atomic step"
        );
        // stop_epoch advances exactly once per real playing->stopped transition (toggle or external stop).
        let epoch = transport.shared.stop_epoch.load(Ordering::Acquire);
        let playing = u64::from(transport.is_playing());
        assert_eq!(
            starts,
            epoch + playing,
            "each start ends in exactly one stop transition (or is still playing)"
        );
        assert!(
            epoch >= toggle_stops.min(epoch),
            "toggle stops are a subset of all stop transitions"
        );
    }

    #[test]
    fn start_is_refused_while_state_capture_owns_the_stopped_transport() {
        let (transport, _) = transport_pair();
        let capture = transport.begin_plugin_state_capture().unwrap();
        assert_eq!(transport.toggle_play(), None, "same refusal as play()");
        assert!(!transport.is_playing());
        drop(capture);
        assert_eq!(transport.toggle_play(), Some(true));
        assert_eq!(
            transport.toggle_play(),
            Some(false),
            "stopping is never blocked"
        );
    }
}

#[cfg(test)]
mod capture_tests {
    use super::*;

    #[test]
    fn racing_play_and_capture_have_only_one_reservation_owner() {
        let (transport, _) = transport_pair();
        let barrier = Arc::new(std::sync::Barrier::new(3));
        let play_transport = transport.clone();
        let play_barrier = Arc::clone(&barrier);
        let play = std::thread::spawn(move || {
            play_barrier.wait();
            let started = play_transport.play();
            play_barrier.wait();
            started
        });
        let capture_barrier = Arc::clone(&barrier);
        let capture = std::thread::spawn(move || {
            capture_barrier.wait();
            let guard = transport.begin_plugin_state_capture();
            let captured = guard.is_some();
            // Keep capture reserved until the racing Play has also completed.
            capture_barrier.wait();
            drop(guard);
            captured
        });
        barrier.wait();
        barrier.wait();
        assert_ne!(play.join().unwrap(), capture.join().unwrap());
    }

    #[test]
    fn stopped_capture_excludes_play_and_stop_does_not_unlock_it() {
        let (transport, _) = transport_pair();
        let capture = transport.begin_plugin_state_capture().unwrap();
        assert!(transport.plugin_state_capture_active());
        assert!(!transport.play());
        transport.stop();
        assert!(transport.begin_plugin_state_capture().is_none());
        assert!(!transport.play());
        drop(capture);
        assert!(!transport.is_playing());
        assert!(transport.play());
    }

    #[test]
    fn capture_does_not_stop_an_existing_play_request() {
        let (transport, _) = transport_pair();
        assert!(transport.play());
        assert!(transport.begin_plugin_state_capture().is_none());
        assert!(transport.is_playing());
    }

    #[test]
    fn stop_epoch_preserves_a_stop_play_edge_between_audio_callbacks() {
        let (transport, state) = transport_pair();
        assert!(transport.play());
        transport.stop();
        assert!(transport.play());
        assert!(transport.is_playing());
        assert_eq!(state.stop_epoch(), 1);
        transport.stop();
        assert_eq!(state.stop_epoch(), 2);
        transport.stop();
        assert_eq!(state.stop_epoch(), 2);
    }

    #[test]
    fn linear_audio_owns_transport_until_guard_drop() {
        let (transport, state) = transport_pair();
        assert!(transport.play());
        assert!(transport.seek(900));
        let old_callback = state.position_snapshot();
        let guard = transport.begin_recording().unwrap();
        assert!(guard.reserve_linear_audio());
        state.advance_if_unchanged(old_callback, 0);
        assert_eq!(transport.position(), 900);
        assert!(state.linear_audio());
        assert_eq!(transport.toggle_play(), Some(true));
        transport.stop();
        assert!(transport.is_playing());
        assert!(!transport.seek(0));
        assert_eq!(state.stop_epoch(), 0);
        guard.stop();
        assert!(!transport.is_playing());
        assert_eq!(transport.toggle_play(), Some(false));
        drop(guard);
        assert!(!state.linear_audio());
        let _midi = transport.begin_recording().unwrap();
        assert!(!state.linear_audio());
        assert_eq!(transport.toggle_play(), Some(true));
        assert!(transport.try_stop());
    }

    #[test]
    fn recording_excludes_capture_even_before_play_and_after_stop() {
        let (transport, state) = transport_pair();
        let recording = transport.begin_recording().unwrap();
        assert!(!transport.is_playing());
        assert!(transport.is_recording());
        assert!(state.recording());
        assert!(transport.begin_recording().is_none());
        assert!(transport.begin_plugin_state_capture().is_none());
        assert!(transport.play());
        transport.stop();
        assert!(transport.begin_plugin_state_capture().is_none());
        drop(recording);
        assert!(!state.recording());
        let capture = transport.begin_plugin_state_capture().unwrap();
        assert!(transport.begin_recording().is_none());
        drop(capture);
        assert!(transport.begin_recording().is_some());
    }

    #[test]
    fn handoff_freeze_stops_play_blocks_new_transport_and_recording_but_allows_final_capture() {
        let (transport, state) = transport_pair();
        assert!(transport.play());
        assert!(transport.begin_handoff_freeze());
        assert!(!transport.is_playing());
        assert!(!transport.play());
        assert!(transport.begin_recording().is_none());
        assert!(!transport.seek(1234));
        assert_eq!(transport.position(), 0);

        let capture = transport
            .begin_plugin_state_capture()
            .expect("final handoff save may capture while editing is frozen");
        assert!(transport.plugin_state_capture_active());
        drop(capture);
        transport.stop();
        assert!(state.stop_epoch() > 0);

        transport.end_handoff_freeze();
        assert!(transport.seek(1234));
        assert_eq!(transport.position(), 1234);
        assert!(transport.play());
    }

    #[test]
    fn handoff_freeze_fails_closed_while_a_transport_mutation_is_in_flight() {
        let (transport, _) = transport_pair();
        transport
            .shared
            .activity
            .fetch_or(SEEKING, Ordering::AcqRel);
        assert!(!transport.begin_handoff_freeze());
        transport
            .shared
            .activity
            .fetch_and(!SEEKING, Ordering::AcqRel);

        transport
            .shared
            .activity
            .fetch_or(SETTING_LOOP, Ordering::AcqRel);
        assert!(!transport.begin_handoff_freeze());
        transport
            .shared
            .activity
            .fetch_and(!SETTING_LOOP, Ordering::AcqRel);
        assert!(transport.begin_handoff_freeze());
        transport.end_handoff_freeze();
    }

    #[test]
    fn loop_snapshot_keeps_last_complete_region_during_publication() {
        let (transport, state) = transport_pair();
        transport.set_loop(true, 100, 200);
        let previous = state.loop_region_or((false, 0, 0));
        state.publish_loop(false, 1000, 2000, || {
            assert_eq!(state.loop_region_or(previous), previous);
        });
        assert_eq!(state.loop_region_or(previous), (false, 1000, 2000));
        state.publish_loop(true, 3000, 4000, || {
            assert_eq!(
                state.loop_region_or((false, 1000, 2000)),
                (false, 1000, 2000)
            );
        });
        assert_eq!(state.loop_region_or(previous), (true, 3000, 4000));
    }

    #[test]
    fn same_position_seek_wins_over_in_flight_callback() {
        let (transport, state) = transport_pair();
        assert!(transport.seek(100));
        let callback_position = state.position_snapshot();
        assert!(transport.seek(100));
        state.advance_if_unchanged(callback_position, 356);
        assert_eq!(transport.position(), 100);
    }

    #[test]
    fn aba_seek_wins_over_in_flight_callback() {
        let (transport, state) = transport_pair();
        assert!(transport.seek(100));
        let callback_position = state.position_snapshot();
        transport.stop();
        assert!(transport.seek(200));
        assert!(transport.seek(100));
        assert!(transport.play());
        state.advance_if_unchanged(callback_position, 356);
        assert_eq!(transport.position(), 100);
    }

    #[test]
    fn seek_during_callback_wins_over_old_position_publication() {
        let (transport, state) = transport_pair();
        transport.seek(100);
        let callback_position = state.position_snapshot();
        transport.seek(200_000);
        state.advance_if_unchanged(callback_position, 356);
        assert_eq!(transport.position(), 200_000);
        state.advance_if_unchanged(state.position_snapshot(), 200_256);
        assert_eq!(transport.position(), 200_256);
    }
}

/// v3 §5 Service-side Play/Stop/Seek control.
#[derive(Clone, Debug)]
pub struct TransportControl {
    shared: Arc<TransportState>,
}

impl TransportControl {
    // Equivalent CAS loop to atomic fetch_update, which Rust 1.99 deprecates.
    // Keep AcqRel/Acquire ordering and the Rust 1.89 minimum without requiring
    // the newly named try_update API. The closure may run again after a race.
    fn update_activity(&self, update: impl Fn(u8) -> Option<u8>) -> Result<u8, u8> {
        let mut state = self.shared.activity.load(Ordering::Acquire);
        loop {
            let next = update(state).ok_or(state)?;
            match self.shared.activity.compare_exchange_weak(
                state,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(previous) => return Ok(previous),
                Err(observed) => state = observed,
            }
        }
    }

    /// Starts a recording reservation unless capture or another recording owns it.
    /// Keep the returned guard until the input stream has stopped.
    pub fn begin_recording(&self) -> Option<RecordingGuard> {
        self.update_activity(|state| {
            (state & (CAPTURING_PLUGIN_STATE | RECORDING | HANDOFF_FROZEN) == 0)
                .then_some(state | RECORDING)
        })
        .ok()?;
        Some(RecordingGuard {
            transport: self.clone(),
        })
    }

    /// Reports a live input capture, including recording before timeline playback.
    pub fn is_recording(&self) -> bool {
        self.shared.activity.load(Ordering::Acquire) & RECORDING != 0
    }

    /// Starts timeline advancement from the current position.
    /// Refused while capture, handoff or linear audio owns the transport.
    pub fn play(&self) -> bool {
        self.play_inner(false)
    }

    fn play_inner(&self, owner: bool) -> bool {
        self.update_activity(|state| {
            (state & (CAPTURING_PLUGIN_STATE | HANDOFF_FROZEN) == 0
                && (owner || state & LINEAR_AUDIO == 0))
                .then_some(state | PLAYING)
        })
        .is_ok()
    }

    /// Atomically flips play/stop with ONE compare-exchange on the shared activity word.
    ///
    /// The "is it playing?" decision and the new state are the same atomic step, so no other writer
    /// (`play`, `stop`, agents, capture/handoff) can interleave between them. Starting keeps the
    /// capture/handoff refusal of `play` (`None`). During linear recording acknowledge
    /// Space unchanged so a native editor cannot retry it after the take ends.
    pub fn toggle_play(&self) -> Option<bool> {
        let previous = self
            .update_activity(|state| {
                if state & LINEAR_AUDIO != 0 {
                    Some(state)
                } else if state & PLAYING != 0 {
                    Some(state & !PLAYING)
                } else {
                    (state & (CAPTURING_PLUGIN_STATE | HANDOFF_FROZEN) == 0)
                        .then_some(state | PLAYING)
                }
            })
            .ok()?;
        if previous & LINEAR_AUDIO != 0 {
            return Some(previous & PLAYING != 0);
        }
        if previous & PLAYING != 0 {
            self.shared.stop_epoch.fetch_add(1, Ordering::AcqRel);
            Some(false)
        } else {
            Some(true)
        }
    }

    /// Stop unless the recording owner must stop the input first.
    pub fn stop(&self) {
        self.try_stop();
    }

    /// Returns false when stopping would detach accompaniment from live audio.
    pub fn try_stop(&self) -> bool {
        self.stop_inner(false)
    }

    fn stop_inner(&self, owner: bool) -> bool {
        let Ok(previous) = self.update_activity(|state| {
            (owner || state & LINEAR_AUDIO == 0).then_some(state & !PLAYING)
        }) else {
            return false;
        };
        if previous & PLAYING != 0 {
            self.shared.stop_epoch.fetch_add(1, Ordering::AcqRel);
        }
        true
    }

    /// Moves the RT timeline position to an absolute project sample.
    pub fn seek(&self, sample: u64) -> bool {
        self.seek_inner(sample, false)
    }

    fn seek_inner(&self, sample: u64, owner: bool) -> bool {
        if self
            .update_activity(|state| {
                (state & (HANDOFF_FROZEN | SEEKING) == 0 && (owner || state & LINEAR_AUDIO == 0))
                    .then_some(state | SEEKING)
            })
            .is_err()
        {
            return false;
        }
        self.publish_position(Some(sample));
        self.shared.activity.fetch_and(!SEEKING, Ordering::Release);
        true
    }

    fn publish_position(&self, sample: Option<u64>) {
        // Only non-RT writers wait for the short publication claim. A callback
        // either publishes before this seek or its old version can never publish.
        let version = loop {
            let version = self.shared.position_version.load(Ordering::SeqCst);
            if version & 1 == 0
                && self
                    .shared
                    .position_version
                    .compare_exchange(
                        version,
                        version.wrapping_add(1),
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    )
                    .is_ok()
            {
                break version;
            }
            std::hint::spin_loop();
        };
        if let Some(sample) = sample {
            self.shared.position.store(sample, Ordering::SeqCst);
            self.shared.seek_epoch.fetch_add(1, Ordering::SeqCst);
        }
        self.shared
            .position_version
            .store(version.wrapping_add(2), Ordering::SeqCst);
    }

    /// Sets the runtime transport loop region.
    pub fn set_loop(&self, enabled: bool, start_sample: u64, end_sample: u64) -> bool {
        if self
            .update_activity(|state| {
                (state & (HANDOFF_FROZEN | SETTING_LOOP) == 0).then_some(state | SETTING_LOOP)
            })
            .is_err()
        {
            return false;
        }
        self.shared.set_loop(enabled, start_sample, end_sample);
        self.shared
            .activity
            .fetch_and(!SETTING_LOOP, Ordering::Release);
        true
    }

    pub(crate) fn note_live_input(&self) {
        self.shared
            .live_input_revision
            .fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn live_input_revision(&self) -> u64 {
        self.shared.live_input_revision.load(Ordering::Acquire)
    }

    /// Returns whether RT is currently advancing.
    pub fn is_playing(&self) -> bool {
        self.shared.playing()
    }

    /// Atomically reserves stopped transport for a non-RT state-capture job.
    /// Play and capture use one atomic state, so neither can slip past the other.
    pub(crate) fn begin_plugin_state_capture(&self) -> Option<PluginStateCaptureGuard> {
        self.update_activity(|state| {
            (state & (PLAYING | CAPTURING_PLUGIN_STATE | RECORDING | SEEKING | SETTING_LOOP) == 0)
                .then_some(state | CAPTURING_PLUGIN_STATE)
        })
        .ok()?;
        Some(PluginStateCaptureGuard {
            transport: self.clone(),
        })
    }

    /// Reserves transport against new play/record/seek actions during project handoff.
    /// Stops remain allowed, and stopped plug-in capture may still run for the final Save.
    pub(crate) fn begin_handoff_freeze(&self) -> bool {
        let previous = self.update_activity(|state| {
            (state & (RECORDING | CAPTURING_PLUGIN_STATE | HANDOFF_FROZEN | SEEKING | SETTING_LOOP)
                == 0)
                .then_some((state & !PLAYING) | HANDOFF_FROZEN)
        });
        let Ok(previous) = previous else {
            return false;
        };
        if previous & PLAYING != 0 {
            self.shared.stop_epoch.fetch_add(1, Ordering::AcqRel);
        }
        true
    }

    /// Releases the transport reservation after a cancelled or failed handoff.
    pub(crate) fn end_handoff_freeze(&self) {
        self.shared
            .activity
            .fetch_and(!HANDOFF_FROZEN, Ordering::AcqRel);
    }

    /// Reports a stopped-only plug-in state capture in progress.
    pub fn plugin_state_capture_active(&self) -> bool {
        self.shared.activity.load(Ordering::Acquire) & CAPTURING_PLUGIN_STATE != 0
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

#[derive(Clone, Copy, Debug)]
pub(crate) struct PositionSnapshot {
    version: u64,
    pub(crate) position: u64,
    pub(crate) seek_epoch: u64,
}

#[derive(Debug)]
pub(crate) struct TransportState {
    activity: AtomicU8,
    position_version: AtomicU64,
    position: AtomicU64,
    seek_epoch: AtomicU64,
    stop_epoch: AtomicU64,
    live_input_revision: AtomicU64,
    loop_version: AtomicU64,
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
            activity: AtomicU8::new(0),
            position_version: AtomicU64::new(0),
            position: AtomicU64::new(0),
            seek_epoch: AtomicU64::new(0),
            stop_epoch: AtomicU64::new(0),
            live_input_revision: AtomicU64::new(0),
            loop_version: AtomicU64::new(0),
            loop_enabled: AtomicBool::new(false),
            loop_start: AtomicU64::new(0),
            loop_end: AtomicU64::new(0),
            note_chase_enabled: AtomicBool::new(true),
            metronome_enabled: AtomicBool::new(false),
            metronome_volume: AtomicU32::new(0.5f32.to_bits()),
        })
    }

    pub(crate) fn playing(&self) -> bool {
        self.activity.load(Ordering::Acquire) & PLAYING != 0
    }

    pub(crate) fn linear_audio(&self) -> bool {
        self.activity.load(Ordering::Acquire) & LINEAR_AUDIO != 0
    }

    pub(crate) fn recording(&self) -> bool {
        self.activity.load(Ordering::Acquire) & RECORDING != 0
    }

    pub(crate) fn position(&self) -> u64 {
        self.position.load(Ordering::Acquire)
    }

    pub(crate) fn seek_epoch(&self) -> u64 {
        self.seek_epoch.load(Ordering::Acquire)
    }

    pub(crate) fn stop_epoch(&self) -> u64 {
        self.stop_epoch.load(Ordering::Acquire)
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

    /// Coherently reads position and seek identity in bounded time.
    pub(crate) fn position_snapshot(&self) -> Option<PositionSnapshot> {
        let version = self.position_version.load(Ordering::SeqCst);
        if version & 1 != 0 {
            return None;
        }
        let snapshot = PositionSnapshot {
            version,
            position: self.position.load(Ordering::SeqCst),
            seek_epoch: self.seek_epoch.load(Ordering::SeqCst),
        };
        (self.position_version.load(Ordering::SeqCst) == version).then_some(snapshot)
    }

    pub(crate) fn advance_if_unchanged(&self, previous: Option<PositionSnapshot>, position: u64) {
        let Some(previous) = previous else { return };
        // A single CAS, not an epoch precheck followed by an unguarded store.
        // Same-value and ABA seeks change the claim identity as well.
        if self
            .position_version
            .compare_exchange(
                previous.version,
                previous.version.wrapping_add(1),
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
        {
            self.position.store(position, Ordering::SeqCst);
            self.position_version
                .store(previous.version.wrapping_add(2), Ordering::SeqCst);
        }
    }

    /// One bounded read; a preempted non-RT writer never stalls the callback.
    pub(crate) fn loop_region_or(&self, previous: (bool, u64, u64)) -> (bool, u64, u64) {
        // SeqCst gives the version and atomic payload one total order, including
        // the reader's closing check (Acquire alone would not order earlier reads).
        let version = self.loop_version.load(Ordering::SeqCst);
        if version & 1 != 0 {
            return previous;
        }
        let region = (
            self.loop_enabled.load(Ordering::SeqCst),
            self.loop_start.load(Ordering::SeqCst),
            self.loop_end.load(Ordering::SeqCst),
        );
        if self.loop_version.load(Ordering::SeqCst) == version {
            region
        } else {
            previous
        }
    }

    pub(crate) fn set_loop(&self, enabled: bool, start: u64, end: u64) {
        self.publish_loop(enabled, start, end, || {});
    }

    fn publish_loop(&self, enabled: bool, start: u64, end: u64, after_start: impl FnOnce()) {
        // All callers are non-RT, including project-loop synchronization. Serialize
        // those writers here rather than relying only on TransportControl's flag.
        let version = loop {
            let version = self.loop_version.load(Ordering::SeqCst);
            if version & 1 == 0
                && self
                    .loop_version
                    .compare_exchange(
                        version,
                        version.wrapping_add(1),
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    )
                    .is_ok()
            {
                break version;
            }
            std::hint::spin_loop();
        };
        self.loop_enabled.store(enabled, Ordering::SeqCst);
        self.loop_start.store(start, Ordering::SeqCst);
        after_start();
        self.loop_end.store(end, Ordering::SeqCst);
        self.loop_version
            .store(version.wrapping_add(2), Ordering::SeqCst);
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
