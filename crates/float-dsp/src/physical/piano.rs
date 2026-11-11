//! Hammer-driven, coupled dispersive string waveguides and a stereo soundboard.
//!
//! Felt follows a unilateral power-law spring, integrated eight times per sample against
//! string impedance. Two waveguide branches meet at the hammer strike point.
//! Up to twelve dispersive allpasses approximate the stiff-string partial law; their
//! phase (including the loss filter) is fitted at note-on, never in the audio loop.
use super::PhysicalModel;
use super::core::{Allpass1, Body, ModalBank, Noise, OnePole, solve_loop_loss};
use super::voice::{Voice, VoicePool};
use crate::{ParameterMetadata, flush_denormal};
use std::f64::consts::TAU;

/// Stable controls for grand (0) and upright (1).
pub const PARAMETERS: &[ParameterMetadata] = &[
    ParameterMetadata {
        id: "model",
        name: "Model",
        unit: "choice",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        description: "Grand or upright soundboard and scaling.",
    },
    ParameterMetadata {
        id: "hammer_hardness",
        name: "Hammer hardness",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.5,
        description: "Felt stiffness and nonlinear hammer contact.",
    },
    ParameterMetadata {
        id: "brightness",
        name: "Lid / brightness",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.65,
        description: "High-frequency bridge radiation.",
    },
    ParameterMetadata {
        id: "detune",
        name: "Unison detune",
        unit: "cent",
        min: 0.0,
        max: 3.0,
        default: 0.8,
        description: "Unison string spacing.",
    },
    ParameterMetadata {
        id: "sympathetic",
        name: "Sympathetic resonance",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.35,
        description: "Open-string response with the pedal down.",
    },
    ParameterMetadata {
        id: "soundboard_size",
        name: "Soundboard size",
        unit: "",
        min: 0.7,
        max: 1.4,
        default: 1.0,
        description: "Soundboard dimensions.",
    },
    ParameterMetadata {
        id: "stereo_width",
        name: "Stereo width",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.65,
        description: "Keyboard and soundboard pickup width.",
    },
    ParameterMetadata {
        id: "dynamics",
        name: "Dynamics",
        unit: "",
        min: 0.3,
        max: 2.0,
        default: 1.0,
        description: "Hammer velocity response exponent.",
    },
    ParameterMetadata {
        id: "release",
        name: "Damper release",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.5,
        description: "Damper engagement time.",
    },
    ParameterMetadata {
        id: "mechanical_noise",
        name: "Key / pedal noise",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.15,
        description: "Felt and damper mechanism noise.",
    },
    ParameterMetadata {
        id: "tune",
        name: "Tune",
        unit: "cent",
        min: -100.0,
        max: 100.0,
        default: 0.0,
        description: "Global reference tuning offset.",
    },
    ParameterMetadata {
        id: "level",
        name: "Level",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.8,
        description: "Output level with fixed polyphonic headroom.",
    },
];

// Integer wrap plus Lagrange interpolation avoids floating-point remainder in
// the hot loop. Capacity is fixed at construction, including low pitch bends.
struct Ring {
    data: Vec<f64>,
    cursor: usize,
}
impl Ring {
    fn new(n: usize) -> Self {
        Self {
            data: vec![0.0; n + 8],
            cursor: 0,
        }
    }
    fn clear(&mut self) {
        self.data.fill(0.0);
        self.cursor = 0;
    }
    fn push(&mut self, x: f64) {
        self.data[self.cursor] = flush_denormal(x);
        self.cursor += 1;
        if self.cursor == self.data.len() {
            self.cursor = 0;
        }
    }
    fn read(&self, delay: f64) -> f64 {
        let delay = delay.clamp(1.0, (self.data.len() - 4) as f64);
        let k = delay as usize;
        let x = delay - k as f64;
        let n = self.data.len();
        let i = if self.cursor >= k {
            self.cursor - k
        } else {
            self.cursor + n - k
        };
        if x == 0.0 {
            return self.data[i];
        }
        let at = |offset: usize| self.data[(i + n - offset) % n];
        // Samples at delays k-1,k,k+1,k+2; interpolation coordinate is delay.
        let next = self.data[if i + 1 == n { 0 } else { i + 1 }];
        next * (-x * (x - 1.0) * (x - 2.0) / 6.0)
            + at(0) * ((x + 1.0) * (x - 1.0) * (x - 2.0) / 2.0)
            - at(1) * ((x + 1.0) * x * (x - 2.0) / 2.0)
            + at(2) * ((x + 1.0) * x * (x - 1.0) / 6.0)
    }
}
fn stiffness(note: u8) -> f64 {
    0.0001 + 0.0002 * 2.0_f64.powf((f64::from(note) - 60.0) / 9.0)
}
fn loss_phase(w: f64, p: f64) -> f64 {
    (p * w.sin()).atan2(1.0 - p * w.cos())
}
fn dispersion_phase(w: f64, q: f64) -> f64 {
    2.0 * (q * (w * 0.5).tan()).atan()
}
// Fit the six lowest resolvable modes to f_n=n f0 sqrt(1+B n²).
fn dispersion(rate: f64, f: f64, b: f64, pole: f64, stages: usize) -> (f64, f64) {
    let stages = stages as f64;
    let w1 = TAU * f * (1.0 + b).sqrt() / rate;
    let evaluate = |q: f64| {
        let delay = (TAU - stages * dispersion_phase(w1, q) - loss_phase(w1, pole)) / w1;
        if delay < 2.0 {
            return (1e9, delay);
        }
        let integer = delay.floor();
        let frac = ((TAU - stages * dispersion_phase(w1, q) - loss_phase(w1, pole) - w1 * integer)
            * 0.5)
            .tan()
            / (w1 * 0.5).tan();
        let mut error = 0.0;
        for n in 2..=6 {
            let n = n as f64;
            let w = TAU * f * n * (1.0 + b * n * n).sqrt() / rate;
            if w > 2.6 {
                continue;
            }
            let e = (w * integer
                + dispersion_phase(w, frac)
                + stages * dispersion_phase(w, q)
                + loss_phase(w, pole))
                / (TAU * n)
                - 1.0;
            error += e * e;
        }
        (error, integer + frac)
    };
    let (mut lo, mut hi) = (1.000001, (rate / f / stages).max(1.01));
    for _ in 0..42 {
        let a = lo + (hi - lo) / 3.0;
        let b = hi - (hi - lo) / 3.0;
        if evaluate(a).0 < evaluate(b).0 {
            hi = b;
        } else {
            lo = a;
        }
    }
    let q = (lo + hi) * 0.5;
    (evaluate(q).1.max(2.0), (1.0 - q) / (1.0 + q))
}
struct PianoVoice {
    strings: [Ring; 3],
    short: [Ring; 3],
    filters: [OnePole; 3],
    tuning: [Allpass1; 3],
    dispersion: [[Allpass1; 12]; 3],
    stages: usize,
    rate: f64,
    params: [f64; 12],
    period: f64,
    delays: [f64; 3],
    gain: f64,
    count: usize,
    live: bool,
    remaining: usize,
    release_left: usize,
    damper: f64,
    damper_step: f64,
    hammer_v: f64,
    compression: f64,
    mass: f64,
    exponent: f64,
    spring: f64,
    contact_left: usize,
    strike: f64,
    previous: f64,
    amplitude: f64,
    note: u8,
    pan: f64,
    bend: f64,
    energy: f64,
    noise: Noise,
}
impl PianoVoice {
    fn new(rate: f64) -> Self {
        let n = (rate / 6.0) as usize;
        Self {
            strings: std::array::from_fn(|_| Ring::new(n)),
            short: std::array::from_fn(|_| Ring::new(n / 4)),
            tuning: [Allpass1::default(); 3],
            filters: [OnePole::new(0.0); 3],
            dispersion: [[Allpass1::default(); 12]; 3],
            stages: 12,
            rate,
            params: std::array::from_fn(|i| PARAMETERS[i].default),
            period: 0.0,
            delays: [0.0; 3],
            gain: 0.0,
            count: 0,
            live: false,
            remaining: 0,
            release_left: 0,
            damper: 1.0,
            damper_step: 1.0,
            hammer_v: 0.0,
            compression: 0.0,
            mass: 0.0,
            exponent: 0.0,
            spring: 0.0,
            contact_left: 0,
            strike: 0.0,
            previous: 0.0,
            amplitude: 0.0,
            note: 0,
            pan: 0.0,
            bend: 1.0,
            energy: 0.0,
            noise: Noise::new(1),
        }
    }
    fn sample(&mut self) -> f64 {
        if !self.live {
            return 0.0;
        }
        self.remaining -= 1;
        if self.remaining == 0 || self.release_left == 1 {
            self.reset();
            return 0.0;
        }
        if self.release_left > 0 {
            self.release_left -= 1;
            self.damper *= self.damper_step;
        }
        let mut waves = [0.0; 3];
        let mut shorts = [0.0; 3];
        for (i, w) in waves.iter_mut().enumerate().take(self.count) {
            *w = -self.strings[i].read(
                ((self.delays[i] * self.bend).floor() - (self.strike * self.bend).floor()).max(1.0),
            );
            shorts[i] = -self.short[i].read((self.strike * self.bend).floor().max(1.0));
        }
        let bridge = waves.iter().sum::<f64>() / self.count as f64;
        let incoming = bridge + shorts.iter().sum::<f64>() / self.count as f64;
        let impedance = 5.6 * self.count as f64;
        let mut force = 0.0;
        if self.contact_left > 0 {
            // Semi-implicit felt/string junction. No tensile force after separation.
            for _ in 0..8 {
                let f = self.spring * self.compression.max(0.0).powf(self.exponent);
                self.hammer_v -= f / self.mass / (8.0 * self.rate);
                self.compression += (self.hammer_v - incoming - f / impedance) / (8.0 * self.rate);
                force += f / impedance * 0.125;
            }
            self.contact_left -= 1;
            if self.compression < 0.0 && self.hammer_v < 0.0 {
                self.contact_left = 0;
            }
        }

        for (i, &wave) in waves.iter().enumerate().take(self.count) {
            // A shared resistive bridge damps the in-phase (prompt) component
            // faster than differential unison motion, yielding a double decay.
            self.short[i].push(wave - 0.0015 * bridge + force);
            let x = shorts[i] + force;
            let mut x = self.tuning[i].process(self.filters[i].process(x));
            for a in self.dispersion[i].iter_mut().take(self.stages) {
                x = a.process(x);
            }
            self.strings[i].push(x * self.gain * self.damper);
        }
        let x = -bridge * self.amplitude;
        self.energy = 0.999 * self.energy + 0.001 * x.abs();
        // Lid affects radiation, not the hammer's velocity/brightness mechanism.
        let bright = self.params[2];
        let y = x + (x - self.previous) * (0.2 + bright * 1.8);
        self.previous = x;
        y
    }
}
impl Voice for PianoVoice {
    fn start(&mut self, note: u8, velocity: u8) {
        self.reset();
        self.note = note;
        let f = 440.0 * 2.0_f64.powf((f64::from(note) - 69.0 + self.params[10] / 100.0) / 12.0);
        self.period = self.rate / f;
        self.count = if note < 31 {
            1
        } else if note < 46 {
            2
        } else {
            3
        };
        let upright = self.params[0] > 0.5;
        let t60 = (26.0 * 2.0_f64.powf(-(f64::from(note) - 21.0) / 28.0)).clamp(1.4, 32.0)
            * if upright { 0.78 } else { 1.0 };
        let (gain, pole) = solve_loop_loss(
            self.rate,
            self.period,
            f,
            t60,
            (f * 6.0).min(self.rate * 0.45).max(f * 1.01),
            t60 * 0.3,
        )
        .unwrap_or((0.99, 0.0));
        self.stages = ((self.rate / f) as usize).saturating_sub(3).clamp(1, 12);
        let (delay, a) = dispersion(self.rate, f, stiffness(note), pole, self.stages);
        self.filters = [OnePole::new(pole); 3];
        self.dispersion = [[Allpass1::new(a); 12]; 3];
        for (i, d) in self.delays.iter_mut().enumerate() {
            let cents = if self.count == 1 {
                0.0
            } else {
                i as f64 - (self.count - 1) as f64 * 0.5
            };
            *d = delay * 2.0_f64.powf(cents * self.params[3] / 1200.0);
            self.tuning[i] = Allpass1::thiran((*d * self.bend).fract());
        }
        self.gain = gain;
        let v = (f64::from(velocity.min(127)) / 127.0).powf(self.params[7]);
        self.hammer_v = 0.25 + 4.0 * v;
        self.mass = 0.012
            * 2.0_f64.powf(-(f64::from(note) - 21.0) / 40.0)
            * if upright { 0.85 } else { 1.0 };
        self.exponent = (2.3 + (f64::from(note) - 21.0) / 87.0 * 0.7).clamp(2.3, 3.0);
        // Keep nominal force scaling constant as p changes with the register.
        self.spring = 12.0 / (0.0008_f64.powf(self.exponent))
            * 2.0_f64.powf(
                (self.params[1] - 0.5) * 3.0 + ((f64::from(note) - 60.0).max(0.0) / 4.0).min(7.0),
            );
        self.contact_left = (self.rate * 0.02) as usize;
        self.strike = ((self.period
            * (0.115 + 0.01 * (f64::from(note) / 127.0))
            * if upright { 0.92 } else { 1.0 })
        .min(delay * 0.45))
        .floor()
        .max(1.0);
        self.amplitude = 0.10 * (0.6 + 0.4 * v);
        self.pan = ((f64::from(note) - 60.0) / 60.0).clamp(-0.7, 0.7);
        self.remaining = (self.rate * t60 * 2.0) as usize;
        self.live = true;
        self.damper = 1.0;
        self.noise = Noise::new(u32::from(note) + 19);
    }
    fn release(&mut self) {
        if self.note >= 90 {
            return;
        } // Undamped upper register.
        let seconds =
            0.08 + 0.10 * self.params[8] + 0.025 * (60.0 - f64::from(self.note)).max(0.0) / 39.0;
        self.release_left = (self.rate * (seconds * 6.0 + 0.1)) as usize;
        self.damper_step = (-6.9 / (seconds * self.rate * self.period)).exp();
        self.hammer_v = 0.0;
        self.contact_left = 0;
        // A tiny deterministic felt displacement excites the same string.
        for short in &mut self.short {
            short.push(self.params[9] * self.noise.sample() * 0.3);
        }
    }
    fn reset(&mut self) {
        for s in &mut self.strings {
            s.clear();
        }
        for s in &mut self.short {
            s.clear();
        }
        for f in &mut self.filters {
            f.reset();
        }
        for a in &mut self.tuning {
            a.reset();
        }
        for s in &mut self.dispersion {
            for a in s {
                a.reset();
            }
        }
        self.live = false;
        self.remaining = 0;
        self.release_left = 0;
        self.compression = 0.0;
        self.previous = 0.0;
        self.energy = 0.0;
    }
    fn active(&self) -> bool {
        self.live
    }
    fn level(&self) -> f64 {
        self.energy
    }
}
struct Board {
    left: Body<48>,
    right: Body<48>,
    sympathetic: ModalBank<24>,
    mechanism: f64,
    mechanism_left: usize,
    noise: Noise,
    noise_filter: OnePole,
    noise_decay: f64,
}
impl Board {
    fn new(rate: f64) -> Self {
        Self {
            left: Body::new(rate),
            right: Body::new(rate),
            sympathetic: ModalBank::default(),
            mechanism: 0.0,
            mechanism_left: 0,
            noise: Noise::new(901),
            noise_filter: OnePole::new((-TAU * 600.0 / rate).exp()),
            noise_decay: (-1.0 / (0.006 * rate)).exp(),
        }
    }
    fn configure(&mut self, rate: f64, size: f64, upright: bool) {
        for i in 0..48 {
            // Irregular orthotropic-plate mode spacing, dense above 600 Hz.
            let f = (74.0 + 19.0 * i as f64 + 0.72 * (i * i) as f64) / size
                * if upright { 1.18 } else { 1.0 };
            let gain = 0.00012 * (TAU * f / rate).sin() / (1.0 + i as f64 * 0.05);
            self.left
                .set_mode(i, rate, f, 0.22 + 0.08 / (1.0 + i as f64), gain);
            self.right
                .set_mode(i, rate, f * (1.002 + 0.0001 * i as f64), 0.24, gain);
        }
        for i in 0..24 {
            let f = 440.0 * 2.0_f64.powf((33.0 + 3.0 * i as f64 - 69.0) / 12.0);
            self.sympathetic
                .set_mode(i, rate, f, 3.5, 0.000015 * (TAU * f / rate).sin());
        }
    }
    fn reset(&mut self) {
        self.left.reset();
        self.right.reset();
        self.sympathetic.reset();
        self.mechanism = 0.0;
        self.mechanism_left = 0;
        self.noise_filter.reset();
        self.noise = Noise::new(901);
    }
}
/// Forty-eight-key acoustic piano with scoped soundboard and sustain resonance.
pub struct Piano {
    voices: VoicePool<PianoVoice, 48>,
    boards: [Board; 32],
    params: [f64; 12],
    rate: f64,
    dirty: u32,
    pedal: u32,
    bend: f64,
    bend_range: u8,
    modulation: f64,
    pressure: f64,
}
impl Piano {
    /// Allocates every string delay, soundboard and sympathetic mode outside RT.
    pub fn new(sample_rate: u32) -> Self {
        let rate = f64::from(sample_rate.max(1));
        let mut boards = std::array::from_fn(|_| Board::new(rate));
        for b in &mut boards {
            b.configure(rate, 1.0, false);
        }
        Self {
            voices: VoicePool::new(|| PianoVoice::new(rate)),
            boards,
            params: std::array::from_fn(|i| PARAMETERS[i].default),
            rate,
            dirty: 0,
            pedal: 0,
            bend: 1.0,
            bend_range: 2,
            modulation: 0.0,
            pressure: 0.0,
        }
    }
}
impl PhysicalModel for Piano {
    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        let Some(i) = PARAMETERS.iter().position(|p| p.id == id) else {
            return false;
        };
        self.params[i] = value.clamp(PARAMETERS[i].min, PARAMETERS[i].max);
        if i == 0 {
            self.params[i] = self.params[i].round();
        }
        if i == 0 || i == 5 {
            for b in &mut self.boards {
                b.configure(self.rate, self.params[5], self.params[0] > 0.5);
            }
        }
        true
    }
    fn parameter(&self, id: &str) -> Option<f64> {
        PARAMETERS
            .iter()
            .position(|p| p.id == id)
            .map(|i| self.params[i])
    }
    fn note_on_scoped(&mut self, n: u8, v: u8, s: u8) {
        self.voices.note_on_with(n, v, s, |voice| {
            voice.params = self.params;
            voice.bend = self.bend;
        });
    }
    fn note_off_scoped(&mut self, n: u8, s: u8) {
        self.voices.note_off(n, s);
    }
    fn control_change_scoped(&mut self, c: u8, v: u8, s: u8) {
        if s >= 32 {
            return;
        }
        match c {
            1 => self.modulation = f64::from(v.min(127)) / 127.0,
            64 => {
                if (self.pedal & (1 << s) != 0) != (v >= 64) {
                    let b = &mut self.boards[s as usize];
                    b.mechanism = self.params[9] * 0.08;
                    b.mechanism_left = (self.rate * 0.06) as usize;
                }
                self.voices.sustain(s, v >= 64);
                if v >= 64 {
                    self.pedal |= 1 << s;
                } else {
                    self.pedal &= !(1 << s);
                    self.boards[s as usize].sympathetic.reset();
                }
            }
            120 | 123 => {
                self.voices.all_notes_off(s);
                self.boards[s as usize].reset();
                self.dirty &= !(1 << s);
                self.pedal &= !(1 << s);
            }
            _ => {}
        }
    }
    fn pitch_bend(&mut self, v: u16) {
        let semis = (f64::from(v.min(16383)) - 8192.0) / 8192.0 * f64::from(self.bend_range);
        self.bend = 2.0_f64.powf(-semis / 12.0);
        self.voices.for_each_mut(|v| {
            v.bend = self.bend;
            for (i, d) in v.delays.iter().enumerate() {
                v.tuning[i] = Allpass1::thiran((*d * v.bend).fract());
            }
        });
    }
    fn set_pitch_bend_range(&mut self, v: u8) {
        self.bend_range = v.min(48);
    }
    fn channel_pressure(&mut self, v: u8) {
        self.pressure = f64::from(v.min(127)) / 127.0;
    }
    fn has_live_notes(&self) -> bool {
        self.voices.has_live_notes() || self.boards[16..].iter().any(|b| b.mechanism_left > 0)
    }
    fn reset(&mut self) {
        self.voices.reset();
        for b in &mut self.boards {
            b.reset();
        }
        self.dirty = 0;
        self.pedal = 0;
    }
    fn process_frame(&mut self, l: &mut f32, r: &mut f32) {
        if !self.voices.active()
            && self.dirty == 0
            && !self.boards.iter().any(|b| b.mechanism_left > 0)
        {
            return;
        }
        let mut sums = [0.0; 32];
        let mut left = 0.0;
        let mut right = 0.0;
        let mut active = 0u32;
        self.voices.for_each_scoped_mut(|s, v| {
            let x = v.sample();
            sums[s as usize] += x;
            let pan = v.pan * self.params[6];
            left += x * (1.0 - pan * 0.5);
            right += x * (1.0 + pan * 0.5);
            if v.active() {
                active |= 1 << s;
            }
        });
        for (s, &sum) in sums.iter().enumerate() {
            if self.boards[s].mechanism_left > 0 {
                active |= 1 << s;
            }
            if active & (1 << s) != 0 {
                let b = &mut self.boards[s];
                let mechanism = if b.mechanism_left > 0 {
                    b.mechanism_left -= 1;
                    b.mechanism *= b.noise_decay;
                    b.noise_filter.process(b.noise.sample()) * b.mechanism
                } else {
                    0.0
                };
                let a = b.left.process(sum) + mechanism;
                let z = b.right.process(sum) + mechanism;
                let mid = (a + z) * 0.5;
                let side = (a - z) * 0.5 * self.params[6];
                let sympathetic = if self.pedal & (1 << s) != 0 {
                    b.sympathetic.process(sum) * self.params[4]
                } else {
                    0.0
                };
                left += mid + side + sympathetic;
                right += mid - side + sympathetic;
            } else if self.dirty & (1 << s) != 0 {
                self.boards[s].reset();
            }
        }
        self.dirty = active;
        let gain = self.params[11] * (1.0 + 0.05 * self.modulation + 0.05 * self.pressure);
        *l += (left * gain) as f32;
        *r += (right * gain) as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn partial(samples: &[f32], rate: u32, target: f64) -> f64 {
        let magnitude = |hz: f64| {
            let step = TAU * hz / f64::from(rate);
            let (mut re, mut im) = (0.0, 0.0);
            for (i, &v) in samples.iter().enumerate() {
                let window = 0.5 - 0.5 * (TAU * i as f64 / samples.len() as f64).cos();
                let phase = step * i as f64;
                re += f64::from(v) * window * phase.cos();
                im += f64::from(v) * window * phase.sin();
            }
            re.hypot(im)
        };
        let (mut lo, mut hi) = (target * 0.98, target * 1.02);
        for _ in 0..24 {
            let a = lo + (hi - lo) / 3.0;
            let b = hi - (hi - lo) / 3.0;
            if magnitude(a) < magnitude(b) {
                lo = a;
            } else {
                hi = b;
            }
        }
        (lo + hi) * 0.5
    }
    #[test]
    fn hammer_contact_and_register_extremes_are_physical() {
        for rate in [44_100, 48_000, 88_200, 96_000] {
            for model in [0.0, 1.0] {
                for note in [21, 36, 60, 84, 96, 108] {
                    let mut durations = [0.0; 2];
                    for (i, velocity) in [20, 127].into_iter().enumerate() {
                        let mut voice = PianoVoice::new(f64::from(rate));
                        voice.params[0] = model;
                        voice.start(note, velocity);
                        let mut contact = 0;
                        let mut peak = 0.0_f64;
                        for frame in 0..rate / 2 {
                            let x = voice.sample();
                            assert!(
                                x.is_finite() && x.abs() < 1.0,
                                "rate={rate} note={note} x={x}"
                            );
                            peak = peak.max(x.abs());
                            if voice.contact_left > 0 {
                                contact = frame + 1;
                            }
                        }
                        durations[i] = f64::from(contact) / f64::from(rate);
                        assert!(peak > 0.0);
                    }
                    eprintln!(
                        "contact rate={rate} model={model} note={note} pp_ms={:.3} ff_ms={:.3}",
                        durations[0] * 1000.0,
                        durations[1] * 1000.0
                    );
                    assert!(
                        durations[1] < durations[0] && durations[1] > 0.0001 && durations[0] < 0.02
                    );
                }
            }
        }
    }
    #[test]
    fn pedal_mechanism_is_a_scoped_bounded_transient() {
        let mut p = Piano::new(48_000);
        p.set_parameter("mechanical_noise", 1.0);
        p.control_change_scoped(64, 127, 16);
        let mut peak = 0.0_f32;
        for _ in 0..4800 {
            let (mut l, mut r) = (0.0, 0.0);
            p.process_frame(&mut l, &mut r);
            peak = peak.max(l.abs()).max(r.abs());
        }
        assert!(peak > 0.001, "pedal peak={peak}");
        assert!(!p.has_live_notes());
        for _ in 0..1000 {
            let (mut l, mut r) = (0.0, 0.0);
            p.process_frame(&mut l, &mut r);
            assert_eq!((l, r), (0.0, 0.0));
        }
        p.control_change_scoped(64, 0, 16);
        p.control_change_scoped(120, 0, 16);
        let (mut l, mut r) = (0.0, 0.0);
        p.process_frame(&mut l, &mut r);
        assert_eq!((l, r), (0.0, 0.0));
    }
    #[test]
    fn all_forty_eight_held_keys_remain_active() {
        let mut p = Piano::new(48_000);
        for model in [0.0, 1.0] {
            p.reset();
            p.set_parameter("model", model);
            for n in 48..96 {
                p.note_on_scoped(n, 127, 16);
            }
            for frame in 0..96_000 {
                let (mut l, mut r) = (0.0, 0.0);
                p.process_frame(&mut l, &mut r);
                if frame % 4800 == 0 {
                    let mut count = 0;
                    p.voices.for_each_mut(|v| count += usize::from(v.active()));
                    assert_eq!(count, 48);
                }
            }
        }
    }
    #[test]
    fn piano_top_key_tuning() {
        for rate in [44_100, 48_000, 88_200, 96_000] {
            let mut p = Piano::new(rate);
            p.note_on_scoped(108, 100, 0);
            let x: Vec<f32> = (0..rate)
                .map(|_| {
                    let (mut l, mut r) = (0.0, 0.0);
                    p.process_frame(&mut l, &mut r);
                    l
                })
                .collect();
            let target = 4186.009 * (1.0 + stiffness(108)).sqrt();
            let cents = 1200.0 * (partial(&x[(rate / 5) as usize..], rate, target) / target).log2();
            assert!(cents.abs() < 5.0, "C8 rate={rate} cents={cents}");
        }
    }
    #[test]
    fn every_control_roundtrips_and_changes_audio() {
        let render = |index: usize, value: f64| {
            let mut p = Piano::new(48_000);
            assert!(p.set_parameter(PARAMETERS[index].id, value));
            assert_eq!(p.parameter(PARAMETERS[index].id), Some(value));
            p.control_change_scoped(64, 127, 16);
            p.note_on_scoped(60, 100, 16);
            (0..96_000)
                .map(|i| {
                    if i == 12_000 {
                        p.control_change_scoped(64, 0, 16);
                        p.note_off_scoped(60, 16);
                    }
                    let (mut l, mut r) = (0.0, 0.0);
                    p.process_frame(&mut l, &mut r);
                    (l, r)
                })
                .collect::<Vec<_>>()
        };
        for (i, param) in PARAMETERS.iter().enumerate() {
            let a = render(i, param.min);
            let b = render(i, param.max);
            let difference = a
                .iter()
                .zip(&b)
                .map(|(a, b)| f64::from(a.0 - b.0).powi(2) + f64::from(a.1 - b.1).powi(2))
                .sum::<f64>();
            eprintln!("control {} difference={difference}", param.id);
            assert!(difference > 1e-8, "inaudible control {}", param.id);
        }
    }
    #[test]
    #[ignore = "writes raw analysis probes inside the worktree"]
    fn render_piano_probes() {
        use std::io::Write;
        std::fs::create_dir_all("tmp/physical-piano/probes").unwrap();
        for model in 0..2 {
            for (note, velocity) in [
                (21, 127),
                (60, 20),
                (60, 60),
                (60, 100),
                (60, 127),
                (96, 127),
            ] {
                let mut p = Piano::new(48_000);
                p.set_parameter("model", f64::from(model));
                p.note_on_scoped(note, velocity, 0);
                let path = format!("tmp/physical-piano/probes/{model}-{note}-{velocity}.f32");
                let mut file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
                for _ in 0..480_000 {
                    let (mut l, mut r) = (0.0, 0.0);
                    p.process_frame(&mut l, &mut r);
                    file.write_all(&l.to_le_bytes()).unwrap();
                }
            }
        }
    }
    #[test]
    fn piano_partial_diagnostics() {
        let mut maximum = 0.0_f64;
        for rate in [44_100, 48_000, 88_200, 96_000] {
            for note in [21, 36, 48, 60, 72, 84, 96] {
                let mut piano = Piano::new(rate);
                piano.note_on_scoped(note, 100, 0);
                let x: Vec<f32> = (0..(f64::from(rate) * 0.8) as usize)
                    .map(|_| {
                        let (mut l, mut r) = (0.0, 0.0);
                        piano.process_frame(&mut l, &mut r);
                        l
                    })
                    .collect();
                for n in 1..=6 {
                    let n = n as f64;
                    let target = 440.0
                        * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0)
                        * n
                        * (1.0 + stiffness(note) * n * n).sqrt();
                    let actual = partial(&x[(rate / 5) as usize..], rate, target);
                    let cents = 1200.0 * (actual / target).log2();
                    eprintln!("partial rate={rate} note={note} n={n} cents={cents:.3}");
                    maximum = maximum.max(cents.abs());
                }
            }
        }
        assert!(maximum < 5.0, "maximum={maximum}");
    }
}
