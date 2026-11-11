//! Fixed-capacity voice allocation and scoped sustain.

use super::core::{ChordShare, settle_chord};

/// A voice controlled by the pool.
pub trait Voice {
    /// Start a note, replacing any previous sound.
    fn start(&mut self, note: u8, velocity: u8);
    /// Begin the note's release.
    fn release(&mut self);
    /// Immediately clear all sound.
    fn reset(&mut self);
    /// Whether this voice still produces sound.
    fn active(&self) -> bool;
    /// Approximate instantaneous level used to choose a released voice to steal.
    fn level(&self) -> f64;
    /// Amplitude the chord budget follows; the stealing level by default.
    fn chord_level(&self) -> f64 {
        self.level()
    }
    /// The voice's share of the chord budget, if the instrument uses one.
    fn chord(&mut self) -> Option<&mut ChordShare> {
        None
    }
}

struct Slot<V> {
    voice: V,
    note: u8,
    scope: u8,
    age: u64,
    down: bool,
    released: bool,
}

/// Preallocated voices with independent sustain for each of 32 scopes.
pub struct VoicePool<V, const N: usize> {
    slots: [Slot<V>; N],
    sustain: u32,
    age: u64,
    /// Notes have started since the chord budget was last shared out.
    unsettled: bool,
}
impl<V: Voice, const N: usize> VoicePool<V, N> {
    /// Creates all voices before entering the audio callback.
    pub fn new(mut make: impl FnMut() -> V) -> Self {
        Self {
            slots: std::array::from_fn(|_| Slot {
                voice: make(),
                note: 0,
                scope: 0,
                age: 0,
                down: false,
                released: false,
            }),
            sustain: 0,
            age: 0,
            unsettled: false,
        }
    }
    /// Shares the chord budget among the notes started since the last call.
    /// Call once per frame before sampling the voices.
    pub fn settle_chord(&mut self) {
        if !self.unsettled {
            return;
        }
        self.unsettled = false;
        settle_chord(|f| {
            for s in &mut self.slots {
                if s.voice.active() {
                    let level = s.voice.chord_level();
                    if let Some(share) = s.voice.chord() {
                        f(share, level);
                    }
                }
            }
        });
    }
    /// Starts a scoped note, stealing the quietest released voice, then the oldest.
    pub fn note_on(&mut self, note: u8, velocity: u8, scope: u8) {
        self.note_on_with(note, velocity, scope, |_| {});
    }
    /// Starts a note after configuring the selected voice.
    pub fn note_on_with(
        &mut self,
        note: u8,
        velocity: u8,
        scope: u8,
        configure: impl FnOnce(&mut V),
    ) {
        if scope > 31 || N == 0 {
            return;
        }
        if velocity == 0 {
            self.note_off(note, scope);
            return;
        }
        let index = self
            .slots
            .iter()
            .position(|s| !s.voice.active())
            .or_else(|| {
                self.slots
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.released)
                    .min_by(|(_, a), (_, b)| {
                        a.voice
                            .level()
                            .total_cmp(&b.voice.level())
                            .then(a.age.cmp(&b.age))
                    })
                    .map(|(i, _)| i)
            })
            .unwrap_or_else(|| {
                self.slots
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, s)| s.age)
                    .map(|(i, _)| i)
                    .unwrap()
            });
        self.age = self.age.wrapping_add(1);
        let slot = &mut self.slots[index];
        configure(&mut slot.voice);
        slot.voice.start(note, velocity);
        self.unsettled = true;
        slot.note = note;
        slot.scope = scope;
        slot.age = self.age;
        slot.down = true;
        slot.released = false;
    }
    /// Releases the oldest held matching note in the scope.
    pub fn note_off(&mut self, note: u8, scope: u8) {
        if scope > 31 {
            return;
        }
        if let Some(s) = self
            .slots
            .iter_mut()
            .filter(|s| s.voice.active() && s.down && s.note == note && s.scope == scope)
            .min_by_key(|s| s.age)
        {
            s.down = false;
            if self.sustain & (1 << scope) == 0 {
                s.released = true;
                s.voice.release();
            }
        }
    }
    /// Changes the sustain pedal for one scope.
    pub fn sustain(&mut self, scope: u8, down: bool) {
        if scope > 31 {
            return;
        }
        if down {
            self.sustain |= 1 << scope;
        } else {
            self.sustain &= !(1 << scope);
            for s in &mut self.slots {
                if s.scope == scope && !s.down && !s.released && s.voice.active() {
                    s.released = true;
                    s.voice.release();
                }
            }
        }
    }
    /// Immediately clears voices belonging to one scope.
    pub fn all_notes_off(&mut self, scope: u8) {
        for s in &mut self.slots {
            if s.scope == scope {
                s.voice.reset();
                s.down = false;
            }
        }
        if scope < 32 {
            self.sustain &= !(1 << scope);
        }
    }
    /// Immediately clears all voices and pedals.
    pub fn reset(&mut self) {
        for s in &mut self.slots {
            s.voice.reset();
            s.down = false;
        }
        self.sustain = 0;
    }
    /// Whether any voice is active.
    pub fn active(&self) -> bool {
        self.slots.iter().any(|s| s.voice.active())
    }
    /// Whether any audition scope (16–31) has an active voice, including release tails.
    pub fn has_live_notes(&self) -> bool {
        self.slots.iter().any(|s| s.scope >= 16 && s.voice.active())
    }
    /// Visits active voices with their scope without allocating.
    pub fn for_each_scoped_mut(&mut self, mut f: impl FnMut(u8, &mut V)) {
        for s in &mut self.slots {
            if s.voice.active() {
                f(s.scope, &mut s.voice);
            }
        }
    }
    /// Visits the preallocated voices without allocating.
    pub fn for_each_mut(&mut self, mut f: impl FnMut(&mut V)) {
        for s in &mut self.slots {
            f(&mut s.voice);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct TestVoice {
        note: u8,
        active: bool,
        level: f64,
        released: bool,
    }
    impl Voice for TestVoice {
        fn start(&mut self, note: u8, velocity: u8) {
            self.note = note;
            self.active = true;
            self.released = false;
            self.level = f64::from(velocity);
        }
        fn release(&mut self) {
            self.released = true;
        }
        fn reset(&mut self) {
            self.active = false;
        }
        fn active(&self) -> bool {
            self.active
        }
        fn level(&self) -> f64 {
            self.level
        }
    }
    #[test]
    fn sustain_is_scoped_and_steal_prefers_quietest_released() {
        let mut pool = VoicePool::<TestVoice, 3>::new(TestVoice::default);
        pool.note_on(60, 80, 0);
        pool.note_on(60, 20, 16);
        pool.note_on(62, 100, 0);
        pool.sustain(0, true);
        pool.note_off(60, 0);
        pool.note_off(60, 16);
        assert!(!pool.slots[0].voice.released);
        assert!(pool.slots[1].voice.released);
        pool.note_on(64, 90, 0);
        assert_eq!(pool.slots[1].voice.note, 64);
        pool.sustain(0, false);
        assert!(pool.slots[0].voice.released);
        pool.note_off(64, 0);
        pool.slots[0].voice.level = 50.0;
        pool.slots[1].voice.level = 2.0;
        pool.note_on(65, 90, 0);
        assert_eq!(pool.slots[1].voice.note, 65);
    }
    #[test]
    fn steals_oldest_when_all_held() {
        let mut pool = VoicePool::<TestVoice, 2>::new(TestVoice::default);
        pool.note_on(60, 100, 0);
        pool.note_on(61, 100, 0);
        pool.note_on(62, 100, 0);
        assert_eq!(pool.slots[0].voice.note, 62);
        assert_eq!(pool.slots[1].voice.note, 61);
    }
}
