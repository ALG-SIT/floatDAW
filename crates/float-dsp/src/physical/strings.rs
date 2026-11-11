//! Bowed violin-family strings: split travelling-wave rails and a rosin junction.
//!
//! Each bow point scatters the two returning velocity waves. The bounded bow
//! table is a velocity-dependent friction coefficient (stick near zero relative
//! velocity, slip away from it), not an oscillator or a periodically injected
//! waveform. Four separately circulating waveguides form the optional section.
use super::PhysicalModel;
use super::core::{Body, DcBlocker, DelayLine, Envelope, OnePole};
use crate::ParameterMetadata;
use std::f64::consts::TAU;

/// Stable controls for all four violin-family models.
pub const PARAMETERS: &[ParameterMetadata] = &[
    ParameterMetadata {
        id: "model",
        name: "Model",
        unit: "choice",
        min: 0.0,
        max: 3.0,
        default: 0.0,
        description: "Violin, viola, cello, contrabass.",
    },
    ParameterMetadata {
        id: "bow_pressure",
        name: "Bow pressure",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.5,
        description: "Rosin friction and stick-slip contact force.",
    },
    ParameterMetadata {
        id: "bow_speed",
        name: "Bow speed",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.5,
        description: "Bow travel speed and dynamic intensity.",
    },
    ParameterMetadata {
        id: "bow_position",
        name: "Bow position",
        unit: "",
        min: 0.04,
        max: 0.3,
        default: 0.12,
        description: "Contact distance from the bridge as a fraction of string length.",
    },
    ParameterMetadata {
        id: "vibrato",
        name: "Vibrato",
        unit: "cent",
        min: 0.0,
        max: 60.0,
        default: 3.0,
        description: "Delayed finger vibrato depth.",
    },
    ParameterMetadata {
        id: "vibrato_rate",
        name: "Vibrato rate",
        unit: "Hz",
        min: 3.0,
        max: 9.0,
        default: 5.5,
        description: "Finger vibrato rate.",
    },
    ParameterMetadata {
        id: "vibrato_delay",
        name: "Vibrato delay",
        unit: "s",
        min: 0.0,
        max: 2.0,
        default: 0.35,
        description: "Delay before finger vibrato fades in.",
    },
    ParameterMetadata {
        id: "attack",
        name: "Attack",
        unit: "s",
        min: 0.005,
        max: 0.4,
        default: 0.035,
        description: "Bow acceleration time.",
    },
    ParameterMetadata {
        id: "release",
        name: "Release",
        unit: "s",
        min: 0.02,
        max: 0.8,
        default: 0.12,
        description: "Bow lift and finger damping time.",
    },
    ParameterMetadata {
        id: "body_size",
        name: "Body size",
        unit: "",
        min: 0.7,
        max: 1.4,
        default: 1.0,
        description: "Scales the violin-family cavity and plate modes.",
    },
    ParameterMetadata {
        id: "body_amount",
        name: "Body amount",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.5,
        description: "Bridge to body radiation balance.",
    },
    ParameterMetadata {
        id: "ensemble",
        name: "Ensemble",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        description: "Four independent bowed strings with decorrelated tuning and bowing.",
    },
    ParameterMetadata {
        id: "mono_legato",
        name: "Mono legato",
        unit: "choice",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        description: "Retune the held string without a fresh bow attack.",
    },
    ParameterMetadata {
        id: "level",
        name: "Level",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.8,
        description: "Output level.",
    },
];

struct Rail {
    bridge: DelayLine,
    nut: DelayLine,
    loss: OnePole,
}
impl Rail {
    fn new(rate: f64) -> Self {
        Self {
            bridge: DelayLine::new((rate / 8.0) as usize + 8),
            nut: DelayLine::new((rate / 8.0) as usize + 8),
            loss: OnePole::new(0.45),
        }
    }
    fn reset(&mut self) {
        self.bridge.reset();
        self.nut.reset();
        self.loss.reset();
    }
    fn sample(&mut self, period: f64, position: f64, speed: f64, slope: f64) -> f64 {
        // Only the bridge termination is lossy. Account for its phase delay
        // when splitting the complete round trip at the physical bow position.
        let omega = TAU / period;
        let phase_delay = (0.45 * omega.sin()).atan2(1.0 - 0.45 * omega.cos()) / omega;
        let bridge_length = (period * (1.0 - position) - phase_delay).max(2.0);
        let nut_length = (period * position).max(2.0);
        let mut output = 0.0;
        for _ in 0..4 {
            let bridge = -0.9 * self.loss.process(self.bridge.read(bridge_length));
            let nut = -0.9 * self.nut.read(nut_length);
            let relative = speed - (bridge + nut);
            let friction = (relative.abs() * slope + 0.75).powi(-4).min(1.0);
            let force = relative * friction;
            self.nut.push(bridge + force);
            self.bridge.push(nut + force);
            output += 0.25 * bridge;
        }
        output
    }
}
struct BowVoice {
    rails: [Rail; 4],
    envelope: Envelope,
    radiation: [OnePole; 2],
    dc: [DcBlocker; 2],
    active: bool,
    released: bool,
    down: bool,
    scope: u8,
    note: u8,
    age: u64,
    velocity: f64,
    frequency: f64,
    target: f64,
    elapsed: usize,
    phase: f64,
    release_left: usize,
    measured: f64,
}
impl BowVoice {
    fn new(rate: f64) -> Self {
        Self {
            rails: std::array::from_fn(|_| Rail::new(rate * 4.0)),
            envelope: Envelope::new(1, 1, 1.0, 1),
            radiation: [OnePole::new(0.0); 2],
            dc: [DcBlocker::new(12.0, rate); 2],
            active: false,
            released: false,
            down: false,
            scope: 0,
            note: 0,
            age: 0,
            velocity: 0.0,
            frequency: 440.0,
            target: 440.0,
            elapsed: 0,
            phase: 0.0,
            release_left: 0,
            measured: 0.0,
        }
    }
    fn reset(&mut self) {
        for r in &mut self.rails {
            r.reset();
        }
        for f in &mut self.radiation {
            f.reset();
        }
        for f in &mut self.dc {
            f.reset();
        }
        self.envelope.reset();
        self.active = false;
        self.down = false;
        self.measured = 0.0;
    }
    fn release(&mut self, rate: f64, seconds: f64) {
        self.released = true;
        self.envelope.note_off();
        self.release_left = (rate * seconds).ceil() as usize;
    }
    fn sample(&mut self, rate: f64, p: &[f64; 14], expression: f64, bend: f64) -> [f64; 2] {
        if !self.active {
            return [0.0; 2];
        }
        if self.released {
            if self.release_left == 0 {
                self.reset();
                return [0.0; 2];
            }
            self.release_left -= 1;
        }
        self.frequency += (self.target - self.frequency) * (1.0 - (-1.0 / (rate * 0.018)).exp());
        let env = self.envelope.next_value();
        self.phase = (self.phase + TAU * p[5] / rate).rem_euclid(TAU);
        let onset = ((self.elapsed as f64 / rate - p[6]) / 0.25).clamp(0.0, 1.0);
        let vibrato = p[4] * onset * self.phase.sin();
        // Four substeps resolve the short bow-side rail even at E7 and reduce
        // aliasing of the nonlinear slip. The 0.18-substep correction offsets
        // the explicit junction/interpolator's measured phase advance; tuning
        // probes cover G3–E7 / C3–E6 / C2–C6 / E1–G4 at four host rates.
        let period =
            4.0 * rate / (self.frequency * 2.0_f64.powf((bend + vibrato / 100.0) / 12.0)) + 0.18;
        self.elapsed += 1;
        let speed = (0.08 + 0.22 * p[2]) * (0.3 + 0.7 * self.velocity) * env * expression;
        let slope = 0.7 / ((0.08 + 0.22 * p[2]) * (0.3 + 0.7 * self.velocity)) * (1.3 - 0.6 * p[1]);
        let count = if p[11] > 0.0 { 4 } else { 1 };
        let mut result = [0.0; 2];
        for i in 0..count {
            let detune = [0.0, -5.7, 4.3, 9.1][i] * p[11];
            let x = self.rails[i].sample(
                period * 2.0_f64.powf(detune / 1200.0),
                (p[3] + i as f64 * 0.003 * p[11]).min(0.3),
                speed * (1.0 + i as f64 * 0.017),
                slope,
            );
            let weight = if i == 0 {
                1.0 - 0.65 * p[11]
            } else {
                p[11] * 0.65 / 3.0
            };
            let pan = [0.0, -0.5, 0.5, 0.2][i];
            result[0] += x * weight * (1.0 - pan * p[11]);
            result[1] += x * weight * (1.0 + pan * p[11]);
        }
        for (i, x) in result.iter_mut().enumerate() {
            *x = self.dc[i].process(self.radiation[i].process(*x)) * env * 1.25;
        }
        self.measured = 0.999 * self.measured + 0.001 * result[0].abs();
        result
    }
}

/// Eight-voice bowed string instrument with independently scoped bodies and pedals.
pub struct Strings {
    voices: [BowVoice; 8],
    bodies: [Body<12>; 32],
    held: [[u64; 128]; 32],
    held_count: [[u8; 128]; 32],
    sustain: [bool; 32],
    params: [f64; 14],
    rate: f64,
    age: u64,
    dirty: u32,
    bend: f64,
    bend_range: u8,
    modulation: f64,
    pressure: f64,
}
impl Strings {
    /// Preallocates all travelling-wave and body storage.
    pub fn new(sample_rate: u32) -> Self {
        let rate = f64::from(sample_rate.max(1));
        let mut s = Self {
            voices: std::array::from_fn(|_| BowVoice::new(rate)),
            bodies: std::array::from_fn(|_| Body::new(rate)),
            held: [[0; 128]; 32],
            held_count: [[0; 128]; 32],
            sustain: [false; 32],
            params: std::array::from_fn(|i| PARAMETERS[i].default),
            rate,
            age: 0,
            dirty: 0,
            bend: 0.0,
            bend_range: 2,
            modulation: 0.0,
            pressure: 0.0,
        };
        s.configure_body();
        s
    }
    fn configure_body(&mut self) {
        // A0 cavity, CBR, B1-/B1+ and broad bridge-hill plate modes.
        // Violin-family sizes have distinct tables rather than pitch tracking:
        // a stopped string changes length but does not resize its wooden body.
        let model = self.params[0] as usize;
        let modes = [
            [
                275., 390., 440., 540., 700., 970., 1250., 1600., 2100., 2500., 2900., 3500.,
            ],
            [
                225., 310., 370., 450., 590., 790., 1030., 1370., 1750., 2200., 2600., 3100.,
            ],
            [
                95., 150., 185., 230., 310., 420., 570., 760., 1050., 1500., 2100., 2800.,
            ],
            [
                58., 85., 115., 150., 205., 285., 390., 530., 740., 1020., 1450., 2100.,
            ],
        ];
        for body in &mut self.bodies {
            for (i, hz) in modes[model].iter().enumerate() {
                let frequency = hz / self.params[9];
                let t60 = if i < 4 { 0.09 } else { 0.035 };
                // Constant resonant gain across sample rates and body size.
                let gain = 0.3
                    * (TAU * frequency / self.rate).sin()
                    * (1.0 - (-6.907755 / (t60 * self.rate)).exp());
                body.set_mode(i, self.rate, frequency, t60, gain);
            }
        }
    }
    fn target(note: u8) -> f64 {
        440.0 * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0)
    }
}
impl PhysicalModel for Strings {
    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        let Some(i) = PARAMETERS.iter().position(|p| p.id == id) else {
            return false;
        };
        self.params[i] = if i == 0 || i == 12 {
            value.round()
        } else {
            value
        }
        .clamp(PARAMETERS[i].min, PARAMETERS[i].max);
        if i == 0 || i == 9 {
            self.configure_body();
        }
        true
    }
    fn parameter(&self, id: &str) -> Option<f64> {
        PARAMETERS
            .iter()
            .position(|p| p.id == id)
            .map(|i| self.params[i])
    }
    fn note_on_scoped(&mut self, note: u8, velocity: u8, scope: u8) {
        if scope >= 32 || note >= 128 {
            return;
        }
        if velocity == 0 {
            self.note_off_scoped(note, scope);
            return;
        }
        self.age = self.age.wrapping_add(1).max(1);
        self.held[scope as usize][note as usize] = self.age;
        self.held_count[scope as usize][note as usize] =
            self.held_count[scope as usize][note as usize].saturating_add(1);
        if self.params[12] >= 0.5
            && let Some(v) = self
                .voices
                .iter_mut()
                .find(|v| v.active && v.down && !v.released && v.scope == scope)
        {
            v.note = note;
            v.target = Self::target(note);
            v.down = true;
            return;
        }
        let i = self
            .voices
            .iter()
            .position(|v| !v.active)
            .or_else(|| {
                self.voices
                    .iter()
                    .enumerate()
                    .filter(|(_, v)| v.released)
                    .min_by(|a, b| {
                        a.1.measured
                            .total_cmp(&b.1.measured)
                            .then(a.1.age.cmp(&b.1.age))
                    })
                    .map(|(i, _)| i)
            })
            .unwrap_or_else(|| {
                self.voices
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, v)| v.age)
                    .unwrap()
                    .0
            });
        let v = &mut self.voices[i];
        v.reset();
        v.active = true;
        v.released = false;
        v.down = true;
        v.scope = scope;
        v.note = note;
        v.age = self.age;
        v.velocity = f64::from(velocity.min(127)) / 127.0;
        v.target = Self::target(note);
        v.frequency = v.target;
        v.elapsed = 0;
        v.phase = i as f64 * 0.7;
        v.envelope = Envelope::new(
            (self.rate * self.params[7]) as usize,
            1,
            1.0,
            (self.rate * self.params[8]) as usize,
        );
        v.envelope.note_on();
        // Bow-hair compliance attenuates rapid bridge motion at low dynamics;
        // velocity also changes junction speed above, not just this radiation loss.
        let raw = v.target * (0.7 + 12.0 * v.velocity.powi(2));
        let cutoff = self.rate * 0.45 * raw / (self.rate * 0.45 + raw);
        v.radiation = [OnePole::new((-TAU * cutoff / self.rate).exp()); 2];
    }
    fn note_off_scoped(&mut self, note: u8, scope: u8) {
        if scope >= 32 || note >= 128 {
            return;
        }
        let count = &mut self.held_count[scope as usize][note as usize];
        *count = count.saturating_sub(1);
        if *count == 0 {
            self.held[scope as usize][note as usize] = 0;
        }
        let fallback = self.held[scope as usize]
            .iter()
            .enumerate()
            .filter(|(_, age)| **age > 0)
            .max_by_key(|(_, age)| **age)
            .map(|(n, _)| n as u8);
        if let Some(v) = self
            .voices
            .iter_mut()
            .filter(|v| v.active && v.down && v.note == note && v.scope == scope)
            .min_by_key(|v| v.age)
        {
            if self.params[12] >= 0.5
                && let Some(n) = fallback
            {
                v.note = n;
                v.target = Self::target(n);
                return;
            }
            v.down = false;
            if !self.sustain[scope as usize] {
                v.release(self.rate, self.params[8]);
            }
        }
    }
    fn control_change_scoped(&mut self, c: u8, value: u8, scope: u8) {
        if scope >= 32 {
            return;
        }
        match c {
            1 => self.modulation = f64::from(value.min(127)) / 127.0,
            64 => {
                self.sustain[scope as usize] = value >= 64;
                if value < 64 {
                    for v in &mut self.voices {
                        if v.scope == scope && v.active && !v.down && !v.released {
                            v.release(self.rate, self.params[8]);
                        }
                    }
                }
            }
            120 | 123 => {
                for v in &mut self.voices {
                    if v.scope == scope {
                        v.reset();
                    }
                }
                self.bodies[scope as usize].reset();
                self.dirty &= !(1 << scope);
                self.held[scope as usize].fill(0);
                self.held_count[scope as usize].fill(0);
                self.sustain[scope as usize] = false;
            }
            _ => {}
        }
    }
    fn pitch_bend(&mut self, value: u16) {
        self.bend = (f64::from(value.min(16383)) - 8192.0) / 8192.0 * f64::from(self.bend_range);
    }
    fn set_pitch_bend_range(&mut self, value: u8) {
        self.bend_range = value.min(48);
    }
    fn channel_pressure(&mut self, value: u8) {
        self.pressure = f64::from(value.min(127)) / 127.0;
    }
    fn has_live_notes(&self) -> bool {
        self.voices.iter().any(|v| v.active && v.scope >= 16)
    }
    fn reset(&mut self) {
        for v in &mut self.voices {
            v.reset();
        }
        for b in &mut self.bodies {
            b.reset();
        }
        self.held.fill([0; 128]);
        self.held_count.fill([0; 128]);
        self.sustain.fill(false);
        self.dirty = 0;
        self.age = 0;
    }
    fn process_frame(&mut self, left: &mut f32, right: &mut f32) {
        let mut sums = [[0.0; 2]; 32];
        let mut active = 0u32;
        for v in &mut self.voices {
            if v.active {
                let x = v.sample(
                    self.rate,
                    &self.params,
                    1.0 + 0.1 * self.modulation + 0.1 * self.pressure,
                    self.bend,
                );
                sums[v.scope as usize][0] += x[0];
                sums[v.scope as usize][1] += x[1];
                if v.active {
                    active |= 1 << v.scope;
                }
            }
        }
        let mut out = [0.0; 2];
        for (s, sum) in sums.iter().enumerate() {
            let bit = 1 << s;
            if active & bit != 0 {
                let b = self.bodies[s].process((sum[0] + sum[1]) * 0.5) * self.params[10];
                out[0] += sum[0] + b;
                out[1] += sum[1] + b;
            } else if self.dirty & bit != 0 {
                self.bodies[s].reset();
            }
        }
        self.dirty = active;
        *left += (out[0] * self.params[13]) as f32;
        *right += (out[1] * self.params[13]) as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(s: &mut Strings, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|_| {
                let (mut l, mut r) = (0.0, 0.0);
                s.process_frame(&mut l, &mut r);
                assert!(l.is_finite() && r.is_finite());
                l
            })
            .collect()
    }
    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|&x| f64::from(x).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
    }

    #[test]
    fn controls_roundtrip_and_change_sound() {
        for parameter in PARAMETERS.iter().filter(|p| p.id != "mono_legato") {
            let mut signals = Vec::new();
            for value in [parameter.min, parameter.max] {
                let mut s = Strings::new(48_000);
                assert!(s.set_parameter(parameter.id, value));
                assert_eq!(s.parameter(parameter.id), Some(value));
                s.note_on_scoped(60, 100, 0);
                let mut x = render(&mut s, 48_000);
                s.note_off_scoped(60, 0);
                x.extend(render(&mut s, 48_000));
                signals.push(x);
            }
            let difference = signals[0]
                .iter()
                .zip(&signals[1])
                .map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2))
                .sum::<f64>()
                / 96_000.0;
            assert!(
                difference.sqrt() > 0.0001,
                "inaudible control {} rms delta={}",
                parameter.id,
                difference.sqrt()
            );
        }
        let mut s = Strings::new(48_000);
        assert!(!s.set_parameter("level", f64::NAN));
        assert!(!s.set_parameter("unknown", 0.0));
        assert_eq!(s.parameter("unknown"), None);
    }

    #[test]
    fn legato_preserves_the_bow_and_uses_last_held_note_in_its_scope() {
        let mut s = Strings::new(48_000);
        s.set_parameter("mono_legato", 1.0);
        s.note_on_scoped(60, 100, 16);
        render(&mut s, 24_000);
        let elapsed = s.voices[0].elapsed;
        s.note_on_scoped(64, 100, 16);
        assert_eq!(s.voices.iter().filter(|v| v.active).count(), 1);
        assert_eq!(s.voices[0].elapsed, elapsed);
        assert_eq!(s.voices[0].target, Strings::target(64));
        render(&mut s, 12_000);
        assert!((s.voices[0].frequency / Strings::target(64) - 1.0).abs() < 0.00001);
        s.note_off_scoped(64, 16);
        assert_eq!(s.voices[0].target, Strings::target(60));
        s.note_on_scoped(67, 100, 0);
        assert_eq!(s.voices.iter().filter(|v| v.active).count(), 2);
        s.control_change_scoped(123, 0, 0);
        assert!(s.has_live_notes());
        s.note_off_scoped(60, 16);
        render(&mut s, 48_000);
        assert!(!s.has_live_notes());
    }

    #[test]
    fn repeated_legato_notes_require_matching_releases() {
        let mut s = Strings::new(48_000);
        s.set_parameter("mono_legato", 1.0);
        s.note_on_scoped(60, 100, 16);
        s.note_on_scoped(60, 100, 16);
        s.note_off_scoped(60, 16);
        assert!(!s.voices[0].released);
        s.note_off_scoped(60, 16);
        assert!(s.voices[0].released);
        s.control_change_scoped(120, 0, 16);
        assert_eq!(s.held_count[16][60], 0);
    }

    #[test]
    fn all_eight_section_voices_are_held_and_stealing_is_scoped() {
        let mut s = Strings::new(48_000);
        s.set_parameter("ensemble", 1.0);
        for note in 48..56 {
            s.note_on_scoped(note, 127, 16);
        }
        let audio = render(&mut s, 96_000);
        assert!(rms(&audio) > 0.005);
        assert_eq!(
            s.voices.iter().filter(|v| v.active && !v.released).count(),
            8
        );
        s.note_off_scoped(52, 16);
        s.note_on_scoped(70, 100, 0);
        assert_eq!(s.voices.iter().filter(|v| v.active).count(), 8);
        assert!(s.voices.iter().any(|v| v.scope == 0 && v.note == 70));
        assert!(!s.voices.iter().any(|v| v.note == 52));
        s.control_change_scoped(120, 0, 16);
        assert!(!s.has_live_notes());
        assert!(rms(&render(&mut s, 4_800)) > 0.001);
        s.control_change_scoped(120, 0, 0);
        assert!(render(&mut s, 1024).iter().all(|&v| v == 0.0));
    }

    #[test]
    fn vibrato_is_delayed_and_bend_retunes_without_a_new_attack() {
        let mut a = Strings::new(48_000);
        let mut b = Strings::new(48_000);
        a.set_parameter("vibrato", 0.0);
        b.set_parameter("vibrato", 30.0);
        for s in [&mut a, &mut b] {
            s.note_on_scoped(69, 100, 0);
        }
        assert_eq!(render(&mut a, 16_800), render(&mut b, 16_800));
        assert_ne!(render(&mut a, 24_000), render(&mut b, 24_000));
        let elapsed = a.voices[0].elapsed;
        a.pitch_bend(16383);
        assert_eq!(a.voices[0].elapsed, elapsed);
        assert!(a.bend > 1.99);
    }

    #[test]
    #[ignore = "release-mode section polyphony timing"]
    fn section_realtime_factor() {
        assert!(
            !std::hint::black_box(cfg!(debug_assertions)),
            "run timing in release mode"
        );
        for model in 0..4 {
            let mut s = Strings::new(48_000);
            s.set_parameter("model", model as f64);
            s.set_parameter("ensemble", 1.0);
            for note in 48..56 {
                s.note_on_scoped(note, 127, 16);
            }
            let start = std::time::Instant::now();
            for _ in 0..96_000 {
                let (mut l, mut r) = (0.0, 0.0);
                s.process_frame(&mut l, &mut r);
                std::hint::black_box((l, r));
            }
            let factor = start.elapsed().as_secs_f64() / 2.0;
            eprintln!(
                "strings model={model} ensemble=1 voices=8 waveguides=32 realtime_factor={factor:.5}"
            );
            assert_eq!(s.voices.iter().filter(|v| v.active).count(), 8);
            assert!(factor <= 0.30);
        }
    }

    /// Offline probes live under the worktree, never the user's project tree.
    #[test]
    #[ignore = "writes floating-point analysis renders and prints measurements"]
    fn render_measurements() {
        use std::io::Write;
        let output =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tmp/strings/probes");
        std::fs::create_dir_all(&output).unwrap();
        for (model, note) in [(0, 67), (1, 60), (2, 48), (3, 40)] {
            for velocity in [20, 60, 100, 127] {
                let mut s = Strings::new(48_000);
                s.set_parameter("model", model as f64);
                s.note_on_scoped(note, velocity, 0);
                let x = render(&mut s, 192_000);
                let peak = x.iter().map(|x| x.abs()).fold(0.0_f32, f32::max);
                let ratio = rms(&x[168_000..192_000]) / rms(&x[24_000..48_000]);
                let sustain = rms(&x[24_000..48_000]);
                let onset = x
                    .chunks_exact(240)
                    .position(|chunk| rms(chunk) > sustain * 0.9)
                    .unwrap() as f64
                    * 0.005;
                eprintln!(
                    "strings model={model} note={note} velocity={velocity} peak={peak:.6} sustain_ratio={ratio:.6} onset90={onset:.3}s"
                );
                let mut f = std::io::BufWriter::new(
                    std::fs::File::create(output.join(format!("{model}-{note}-{velocity}.f32")))
                        .unwrap(),
                );
                for sample in x {
                    f.write_all(&sample.to_le_bytes()).unwrap();
                }
            }
        }
    }
}
