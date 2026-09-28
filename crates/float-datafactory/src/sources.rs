//! Procedural mono sources for Mix Predictor v2 data (ADR-0093).
//!
//! Each class stands in for one kind of track in a mix. The generators are
//! deliberately simple; what matters for the restore task is that classes
//! differ in spectrum, dynamics and reference level, and that instances within
//! a class vary enough that the model cannot memorize a single waveform.

use rand::Rng;
use rand_chacha::ChaCha8Rng;
use serde::{Deserialize, Serialize};
use std::f64::consts::TAU;

/// Kind of track a procedural source imitates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SourceClass {
    /// Sustained low notes with a few harmonics.
    Bass,
    /// Pitch-swept sine hits on every beat.
    Kick,
    /// Noise bursts with a tonal body on beats two and four.
    Snare,
    /// Short high-passed noise ticks on eighth notes.
    Hats,
    /// Slow-attack detuned chords.
    Pad,
    /// Monophonic melody with vibrato.
    Lead,
    /// Decaying plucked notes whose brightness fades.
    Pluck,
}

impl SourceClass {
    /// All classes in sampling order.
    pub const ALL: [Self; 7] = [
        Self::Bass,
        Self::Kick,
        Self::Snare,
        Self::Hats,
        Self::Pad,
        Self::Lead,
        Self::Pluck,
    ];

    /// Integrated loudness a well-balanced track of this class is set to
    /// before perturbation. Rough mix-engineering conventions, not measured
    /// from any particular song.
    pub fn reference_lufs(self) -> f64 {
        match self {
            Self::Bass => -16.0,
            Self::Kick => -15.0,
            Self::Snare => -18.0,
            Self::Hats => -26.0,
            Self::Pad => -22.0,
            Self::Lead => -19.0,
            Self::Pluck => -21.0,
        }
    }
}

/// Beat length at the 120 BPM tempo every source is written against.
const BEAT_SECONDS: f64 = 0.5;

/// Synthesizes `length` mono samples of one instance of `class`.
pub fn synthesize(
    class: SourceClass,
    rng: &mut ChaCha8Rng,
    sample_rate: u32,
    length: usize,
) -> Vec<f32> {
    let rate = f64::from(sample_rate);
    let mut out = vec![0.0_f64; length];
    match class {
        SourceClass::Bass => {
            let rolloff = rng.gen_range(1.0..2.5);
            let note_beats = [0.5, 1.0, 2.0][rng.gen_range(0..3)];
            let mut start = 0.0;
            while start < length as f64 / rate {
                let frequency = midi_hz(rng.gen_range(28..48));
                let duration = note_beats * BEAT_SECONDS;
                add_note(&mut out, rate, start, duration * 0.95, |t| {
                    harmonics(frequency, t, 8, rolloff, rate) * decay(t, duration * 2.0)
                });
                start += duration;
            }
        }
        SourceClass::Kick => {
            let top = rng.gen_range(110.0..180.0);
            let bottom = rng.gen_range(40.0..60.0);
            let length_s = rng.gen_range(0.18..0.35);
            let click = rng.gen_range(0.0..0.4);
            for beat in beats(length, rate, 1.0) {
                let mut phase = 0.0;
                add_note(&mut out, rate, beat, length_s, |t| {
                    let frequency = bottom + (top - bottom) * (-t * 30.0).exp();
                    phase += TAU * frequency / rate;
                    phase.sin() * decay(t, length_s * 0.4) + click * (-t * 400.0).exp()
                });
            }
        }
        SourceClass::Snare => {
            let body = rng.gen_range(160.0..240.0);
            let noise_mix = rng.gen_range(0.5..0.9);
            let tail = rng.gen_range(0.08..0.2);
            let mut noise = Noise::new(rng.r#gen(), 0.35, 0.02);
            for beat in beats(length, rate, 1.0).into_iter().skip(1).step_by(2) {
                add_note(&mut out, rate, beat, tail * 3.0, |t| {
                    (noise_mix * noise.next(rate) + (1.0 - noise_mix) * (TAU * body * t).sin())
                        * decay(t, tail)
                });
            }
        }
        SourceClass::Hats => {
            let tail = rng.gen_range(0.02..0.08);
            let cutoff = rng.gen_range(0.6..0.9);
            let mut noise = Noise::new(rng.r#gen(), cutoff, 0.0);
            for step in beats(length, rate, 0.5) {
                let accent = rng.gen_range(0.5..1.0);
                add_note(&mut out, rate, step, tail * 4.0, |t| {
                    accent * noise.next(rate) * decay(t, tail)
                });
            }
        }
        SourceClass::Pad => {
            let rolloff = rng.gen_range(1.2..2.2);
            let root = rng.gen_range(45..57);
            let chord = [
                root,
                root + [3, 4][rng.gen_range(0..2)],
                root + 7,
                root + 12,
            ];
            let attack = rng.gen_range(0.2..0.8);
            for (voice, note) in chord.iter().enumerate() {
                let detune = 1.0 + 0.003 * (voice as f64 - 1.5);
                let frequency = midi_hz(*note) * detune;
                add_note(&mut out, rate, 0.0, length as f64 / rate, |t| {
                    harmonics(frequency, t, 10, rolloff, rate) * (t / attack).min(1.0) * 0.5
                });
            }
        }
        SourceClass::Lead => {
            let rolloff = rng.gen_range(0.8..1.6);
            let vibrato = rng.gen_range(0.0..0.01);
            let mut start = 0.0;
            while start < length as f64 / rate {
                let frequency = midi_hz(rng.gen_range(62..82));
                let duration = [0.5, 1.0][rng.gen_range(0..2)] * BEAT_SECONDS;
                add_note(&mut out, rate, start, duration * 0.9, |t| {
                    let wobble = 1.0 + vibrato * (TAU * 5.5 * t).sin();
                    harmonics(frequency * wobble, t, 12, rolloff, rate) * (t / 0.01).min(1.0)
                });
                start += duration;
            }
        }
        SourceClass::Pluck => {
            let rolloff = rng.gen_range(0.9..1.8);
            let tail = rng.gen_range(0.15..0.5);
            for step in beats(length, rate, 0.5) {
                if rng.gen_bool(0.3) {
                    continue;
                }
                let frequency = midi_hz(rng.gen_range(55..79));
                add_note(&mut out, rate, step, tail * 4.0, |t| {
                    // Higher harmonics die faster, like a plucked string.
                    harmonics(frequency, t, 10, rolloff + t * 8.0, rate) * decay(t, tail)
                });
            }
        }
    }
    out.into_iter().map(|sample| sample as f32).collect()
}

fn midi_hz(note: u8) -> f64 {
    440.0 * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0)
}

/// Band-limited harmonic series with amplitude `n^-rolloff`.
fn harmonics(frequency: f64, t: f64, count: u32, rolloff: f64, rate: f64) -> f64 {
    (1..=count)
        .map(f64::from)
        .take_while(|n| n * frequency < rate * 0.45)
        .map(|n| (TAU * n * frequency * t).sin() * n.powf(-rolloff))
        .sum()
}

fn decay(t: f64, time_constant: f64) -> f64 {
    (-t / time_constant.max(1.0e-3)).exp()
}

fn beats(length: usize, rate: f64, beat_fraction: f64) -> Vec<f64> {
    let step = BEAT_SECONDS * beat_fraction;
    let total = length as f64 / rate;
    (0..)
        .map(|index| index as f64 * step)
        .take_while(|start| *start < total)
        .collect()
}

/// Adds `render(t)` for `t` in `[0, duration)` seconds starting at `start`.
fn add_note(
    out: &mut [f64],
    rate: f64,
    start: f64,
    duration: f64,
    mut render: impl FnMut(f64) -> f64,
) {
    let first = (start * rate) as usize;
    let count = (duration * rate) as usize;
    for (offset, sample) in out.iter_mut().skip(first).take(count).enumerate() {
        *sample += render(offset as f64 / rate);
    }
}

/// White noise shaped by a one-pole high-pass (`high`, 0..1 coefficient) and
/// an optional low-pass coefficient.
struct Noise {
    state: u64,
    high: f64,
    low: f64,
    hp_prev_in: f64,
    hp_prev_out: f64,
    lp: f64,
}

impl Noise {
    fn new(seed: u64, high: f64, low: f64) -> Self {
        Self {
            state: seed | 1,
            high,
            low,
            hp_prev_in: 0.0,
            hp_prev_out: 0.0,
            lp: 0.0,
        }
    }

    fn next(&mut self, _rate: f64) -> f64 {
        // xorshift64*: deterministic and independent of the rand crate's
        // stream so a class's noise does not shift its other random draws.
        self.state ^= self.state >> 12;
        self.state ^= self.state << 25;
        self.state ^= self.state >> 27;
        let white = (self.state.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11) as f64
            / (1_u64 << 53) as f64
            * 2.0
            - 1.0;
        let high = self.high * (self.hp_prev_out + white - self.hp_prev_in);
        self.hp_prev_in = white;
        self.hp_prev_out = high;
        self.lp = self.low * self.lp + (1.0 - self.low) * high;
        self.lp
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;

    #[test]
    fn every_class_is_finite_non_silent_and_deterministic() {
        for class in SourceClass::ALL {
            let a = synthesize(class, &mut ChaCha8Rng::seed_from_u64(7), 48_000, 192_000);
            let b = synthesize(class, &mut ChaCha8Rng::seed_from_u64(7), 48_000, 192_000);
            assert_eq!(a, b, "{class:?} is deterministic");
            assert!(a.iter().all(|x| x.is_finite()), "{class:?} is finite");
            assert!(a.iter().any(|x| x.abs() > 1.0e-3), "{class:?} is audible");
        }
    }
}
