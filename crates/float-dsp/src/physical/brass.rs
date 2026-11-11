//! Self-excited lip-valve / bore waveguide brass instruments.
//!
//! The lip's mass-spring-damper admittance is a bandpass biquad. Reflected
//! bore pressure drives the lip; a bounded asymmetric valve characteristic
//! converts lip motion into volume flow. Mouth pressure supplies negative
//! acoustic resistance, not an external periodic oscillator. A closed loop
//! therefore starts from a small deterministic pressure perturbation. Bell
//! reflection and complementary radiation have separate signal paths.
use super::PhysicalModel;
use super::core::{DelayLine, Noise};
use crate::{ParameterMetadata, flush_denormal};
use std::f64::consts::TAU;

macro_rules! parameters {
    ($( $id:literal, $name:literal, $unit:literal, $min:expr, $max:expr, $default:expr, $description:literal; )*) => {
        /// Stable automation and state parameters for Float Brass.
        pub const PARAMETERS: &[ParameterMetadata] = &[$(ParameterMetadata {
            id: $id, name: $name, unit: $unit, min: $min, max: $max,
            default: $default, description: $description,
        }),*];
    };
}
parameters! {
    "model", "Model", "choice", 0.0, 2.0, 0.0, "Trumpet, trombone, or horn (concert pitch).";
    "mouth_pressure", "Mouth pressure", "", 0.0, 1.0, 0.5, "Pressure and nonlinear valve opening; higher pressure adds brass brilliance.";
    "lip_tension", "Lip tension", "", 0.0, 1.0, 0.5, "Lip damping and embouchure focus, with compensated concert pitch.";
    "bell_size", "Bell size", "", 0.0, 1.0, 0.5, "Bell flare scale and radiation cutoff.";
    "mute", "Mute", "", 0.0, 1.0, 0.0, "Progressively inserts a narrow, nasal straight mute.";
    "breath_noise", "Breath noise", "", 0.0, 1.0, 0.015, "Air turbulence at the mouthpiece.";
    "vibrato", "Vibrato", "cent", 0.0, 40.0, 0.0, "Delayed 5.3 Hz pitch vibrato; CC1 adds depth.";
    "glide", "Valve / slide glide", "s", 0.0, 0.3, 0.025, "Pitch transition time for overlapping notes.";
    "attack", "Tongue attack", "s", 0.002, 0.15, 0.012, "Mouth-pressure attack time.";
    "release", "Release", "s", 0.01, 0.5, 0.08, "Pressure release time; all resonators clear at its end.";
    "tune", "Tune", "cent", -100.0, 100.0, 0.0, "Concert tuning offset.";
    "poly", "Polyphony", "voices", 1.0, 4.0, 1.0, "Mono last-note legato by default, or up to four independent voices.";
    "level", "Level", "", 0.0, 1.0, 0.8, "Output level with fixed four-voice headroom, without a limiter.";
}

// Coefficient updates preserve lip motion during bend/glide and automation.
#[derive(Default)]
struct Filter {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}
impl Filter {
    fn coefficients(&mut self, b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) {
        self.b0 = b0;
        self.b1 = b1;
        self.b2 = b2;
        self.a1 = a1;
        self.a2 = a2;
    }
    fn lowpass(&mut self, rate: f64, frequency: f64, q: f64) {
        let (s, c) = (TAU * frequency.min(rate * 0.45) / rate).sin_cos();
        let a = s / (2.0 * q);
        let a0 = 1.0 + a;
        self.coefficients(
            (1.0 - c) / (2.0 * a0),
            (1.0 - c) / a0,
            (1.0 - c) / (2.0 * a0),
            -2.0 * c / a0,
            (1.0 - a) / a0,
        );
    }
    fn process(&mut self, x: f64) -> f64 {
        let y = flush_denormal(self.b0 * x + self.z1);
        self.z1 = flush_denormal(self.b1 * x - self.a1 * y + self.z2);
        self.z2 = flush_denormal(self.b2 * x - self.a2 * y);
        y
    }
    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

struct LipVoice {
    bore: DelayLine,
    lip: Filter,
    radiation: Filter,
    mute_filter: Filter,
    noise: Noise,
    reflected: f64,
    radiation_low: f64,
    envelope: f64,
    release_step: f64,
    release_left: usize,
    age: u64,
    scope: u8,
    note: u8,
    down: bool,
    active: bool,
    velocity: f64,
    frequency: f64,
    target: f64,
    delay: f64,
    pole: f64,
    samples: usize,
    measured: f64,
}
impl LipVoice {
    fn new(rate: f64) -> Self {
        Self {
            bore: DelayLine::new((rate / 7.0).ceil() as usize + 8),
            lip: Filter::default(),
            radiation: Filter::default(),
            mute_filter: Filter::default(),
            noise: Noise::new(1),
            reflected: 0.0,
            radiation_low: 0.0,
            envelope: 0.0,
            release_step: 0.0,
            release_left: 0,
            age: 0,
            scope: 0,
            note: 0,
            down: false,
            active: false,
            velocity: 0.0,
            frequency: 440.0,
            target: 440.0,
            delay: 100.0,
            pole: 0.0,
            samples: 0,
            measured: 0.0,
        }
    }
    fn clear(&mut self) {
        self.bore.reset();
        self.lip.reset();
        self.radiation.reset();
        self.mute_filter.reset();
        self.reflected = 0.0;
        self.radiation_low = 0.0;
        self.envelope = 0.0;
        self.active = false;
        self.down = false;
        self.release_left = 0;
        self.samples = 0;
        self.measured = 0.0;
    }
    fn configure(&mut self, rate: f64, p: &[f64; 13], frequency: f64) {
        let model = p[0] as usize;
        let omega = TAU * frequency.min(rate * 0.2) / rate;
        let (s, c) = omega.sin_cos();
        // Bilinear-transform velocity admittance of a damped lip mass.
        let alpha = s / (2.0 * (6.0 + 12.0 * p[2]));
        self.lip.coefficients(
            alpha / (1.0 + alpha),
            0.0,
            -alpha / (1.0 + alpha),
            -2.0 * c / (1.0 + alpha),
            (1.0 - alpha) / (1.0 + alpha),
        );
        let cutoff = [6500.0, 4500.0, 2600.0][model] * 2.0_f64.powf(0.5 - p[3]);
        self.pole = (-TAU * cutoff / rate).exp();
        // The reflection lowpass contributes a calculable phase delay. The lip
        // admittance is real at resonance; compensate reflection at that frequency.
        let phase = (self.pole * s).atan2(1.0 - self.pole * c);
        self.delay = ((TAU - phase) / omega).max(2.0);
        self.radiation.lowpass(rate, cutoff.min(rate * 0.42), 0.707);
        self.mute_filter
            .lowpass(rate, 1400.0 + 2.0 * frequency, 1.5);
    }
    fn release(&mut self, rate: f64, seconds: f64) {
        self.release_left = (rate * seconds).max(1.0) as usize;
        self.release_step = self.envelope / self.release_left as f64;
        self.down = false;
    }
    fn tick(
        &mut self,
        rate: f64,
        p: &[f64; 13],
        bend: f64,
        expression: f64,
        modulation: f64,
    ) -> f64 {
        if !self.active {
            return 0.0;
        }
        if self.release_left > 0 {
            self.envelope = (self.envelope - self.release_step).max(0.0);
            self.release_left -= 1;
            if self.release_left == 0 {
                self.clear();
                return 0.0;
            }
        } else {
            self.envelope = (self.envelope + 1.0 / (rate * p[8])).min(1.0);
        }
        // Recompute only while pitch moves. No allocation, including note-on.
        let glide = if p[7] > 0.0 {
            (1.0 / (rate * p[7])).min(1.0)
        } else {
            1.0
        };
        self.frequency += (self.target - self.frequency) * glide;
        let depth = (p[6] + 12.0 * modulation)
            * ((self.samples as f64 / rate - 0.15) * 4.0).clamp(0.0, 1.0);
        let vibrato = (TAU * 5.3 * self.samples as f64 / rate).sin() * depth;
        let frequency = self.frequency * 2.0_f64.powf((bend * 100.0 + p[10] + vibrato) / 1200.0);
        if self.samples.is_multiple_of(32) {
            self.configure(rate, p, frequency);
        }
        self.samples += 1;
        let incoming = self.bore.read(self.delay);
        self.reflected = flush_denormal((1.0 - self.pole) * incoming + self.pole * self.reflected);
        let motion = self.lip.process(self.reflected);
        let pressure = self.velocity * (0.65 + 0.7 * p[1] + 0.12 * expression);
        let drive = (2.0 + 4.0 * pressure * pressure) * self.envelope;
        let asymmetry = [0.45, 0.6, 0.3][p[0] as usize] * (drive / 2.0).sqrt();
        // Saturating valve opening: unlike a waveshaped free-running oscillator,
        // this flow is fed back into the bore and controls subsequent lip motion.
        let flow = (drive * motion + asymmetry).tanh() - asymmetry.tanh();
        let seed = if self.samples < 8 { 0.002 } else { 0.0 };
        let turbulence = self.noise.sample() * p[5] * 0.0005 * pressure;
        self.bore.push(flow + seed + turbulence);
        let cutoff = [240.0, 110.0, 80.0][p[0] as usize] * 2.0_f64.powf(0.5 - p[3]);
        let coefficient = 1.0 - (-TAU * cutoff / rate).exp();
        self.radiation_low += coefficient * (incoming - self.radiation_low);
        let radiated = self.radiation.process(incoming - self.radiation_low);
        let muted = self.mute_filter.process(radiated);
        let output = (radiated * (1.0 - p[4]) + (radiated - muted) * p[4] * 0.7)
            * self.envelope
            * self.velocity
            * 0.19;
        self.measured += 0.001 * (output.abs() - self.measured);
        output
    }
}

fn steal_priority(a: &LipVoice, b: &LipVoice) -> std::cmp::Ordering {
    let released_a = a.release_left > 0;
    let released_b = b.release_left > 0;
    released_b.cmp(&released_a).then_with(|| {
        if released_a && released_b {
            a.measured.total_cmp(&b.measured).then(a.age.cmp(&b.age))
        } else {
            a.age.cmp(&b.age)
        }
    })
}

/// Four preallocated brass voices, with scoped mono legato by default.
pub struct Brass {
    voices: [LipVoice; 4],
    parameters: [f64; 13],
    rate: f64,
    age: u64,
    sustain: u32,
    held: [[u8; 128]; 32],
    held_len: [usize; 32],
    breath: [f64; 32],
    modulation: [f64; 32],
    pressure: f64,
    bend: f64,
    bend_range: u8,
}
impl Brass {
    /// Allocates all bore storage; nonlinear junctions run at twice the host rate.
    pub fn new(sample_rate: u32) -> Self {
        let rate = 2.0 * f64::from(sample_rate.max(1));
        Self {
            voices: std::array::from_fn(|_| LipVoice::new(rate)),
            parameters: std::array::from_fn(|i| PARAMETERS[i].default),
            rate,
            age: 0,
            sustain: 0,
            held: [[0; 128]; 32],
            held_len: [0; 32],
            breath: [0.0; 32],
            modulation: [0.0; 32],
            pressure: 0.0,
            bend: 0.0,
            bend_range: 2,
        }
    }
}
impl PhysicalModel for Brass {
    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        let Some(i) = PARAMETERS.iter().position(|p| p.id == id) else {
            return false;
        };
        let meta = &PARAMETERS[i];
        self.parameters[i] = if id == "model" || id == "poly" {
            value.round()
        } else {
            value
        }
        .clamp(meta.min, meta.max);
        for v in &mut self.voices {
            v.configure(
                self.rate,
                &self.parameters,
                v.frequency * 2.0_f64.powf((self.bend * 100.0 + self.parameters[10]) / 1200.0),
            );
        }
        true
    }
    fn parameter(&self, id: &str) -> Option<f64> {
        PARAMETERS
            .iter()
            .position(|p| p.id == id)
            .map(|i| self.parameters[i])
    }
    fn note_on_scoped(&mut self, note: u8, velocity: u8, scope: u8) {
        if scope >= 32 || note > 127 {
            return;
        }
        if velocity == 0 {
            self.note_off_scoped(note, scope);
            return;
        }
        let s = scope as usize;
        if self.held_len[s] < 128 {
            self.held[s][self.held_len[s]] = note;
            self.held_len[s] += 1;
        }
        let frequency = 440.0 * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0);
        let mono = self.parameters[11] == 1.0;
        if mono
            && let Some(v) = self
                .voices
                .iter_mut()
                .find(|v| v.active && v.scope == scope && v.down)
        {
            v.note = note;
            v.target = frequency;
            v.velocity = f64::from(velocity.min(127)) / 127.0;
            return;
        }
        let count = self
            .voices
            .iter()
            .filter(|v| v.active && v.scope == scope)
            .count();
        let index = if count >= self.parameters[11] as usize {
            self.voices
                .iter()
                .enumerate()
                .filter(|(_, v)| v.active && v.scope == scope)
                .min_by(|(_, a), (_, b)| steal_priority(a, b))
                .map(|(i, _)| i)
        } else {
            None
        }
        .or_else(|| self.voices.iter().position(|v| !v.active))
        .unwrap_or_else(|| {
            self.voices
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| steal_priority(a, b))
                .unwrap()
                .0
        });
        let v = &mut self.voices[index];
        v.clear();
        self.age = self.age.wrapping_add(1);
        v.age = self.age;
        v.scope = scope;
        v.note = note;
        v.down = true;
        v.active = true;
        v.velocity = f64::from(velocity.min(127)) / 127.0;
        v.target = frequency;
        v.frequency = frequency;
        v.noise = Noise::new(0x3217 + u32::from(note));
        v.configure(self.rate, &self.parameters, frequency);
        // Initial lip displacement and the corresponding pressure wave seed the
        // autonomous loop. This is a one-off initial condition, never a periodic
        // feed-forward source; subsequent oscillation requires bore feedback.
        let omega = TAU * frequency / self.rate;
        let amplitude = 0.9;
        v.lip.z1 = amplitude;
        v.lip.z2 = -amplitude * omega.cos();
        let n = v.delay.ceil() as usize + 2;
        let pressure = v.velocity * (0.65 + 0.7 * self.parameters[1]);
        let drive = 2.0 + 4.0 * pressure * pressure;
        let asymmetry: f64 = [0.45, 0.6, 0.3][self.parameters[0] as usize] * (drive / 2.0).sqrt();
        for i in 0..n {
            let phase = omega * (i as f64 - n as f64 + v.delay);
            v.bore
                .push((drive * amplitude * phase.cos() + asymmetry).tanh() - asymmetry.tanh());
        }
    }
    fn note_off_scoped(&mut self, note: u8, scope: u8) {
        if scope >= 32 {
            return;
        }
        let s = scope as usize;
        let Some(pos) = self.held[s][..self.held_len[s]]
            .iter()
            .position(|&n| n == note)
        else {
            return;
        };
        self.held[s].copy_within(pos + 1..self.held_len[s], pos);
        self.held_len[s] -= 1;
        if let Some(v) = self
            .voices
            .iter_mut()
            .filter(|v| v.active && v.down && v.scope == scope && v.note == note)
            .min_by_key(|v| v.age)
        {
            if self.parameters[11] == 1.0 && self.held_len[s] > 0 {
                v.note = self.held[s][self.held_len[s] - 1];
                v.target = 440.0 * 2.0_f64.powf((f64::from(v.note) - 69.0) / 12.0);
            } else if self.sustain & (1 << scope) == 0 {
                v.release(self.rate, self.parameters[9]);
            } else {
                v.down = false;
            }
        }
    }
    fn control_change_scoped(&mut self, controller: u8, value: u8, scope: u8) {
        if scope >= 32 {
            return;
        }
        let s = scope as usize;
        match controller {
            1 => self.modulation[s] = f64::from(value.min(127)) / 127.0,
            2 => self.breath[s] = f64::from(value.min(127)) / 127.0,
            64 if value >= 64 => self.sustain |= 1 << scope,
            64 => {
                self.sustain &= !(1 << scope);
                for v in &mut self.voices {
                    if v.active && v.scope == scope && !v.down && v.release_left == 0 {
                        v.release(self.rate, self.parameters[9]);
                    }
                }
            }
            120 | 123 => {
                for v in &mut self.voices {
                    if v.scope == scope {
                        v.clear();
                    }
                }
                self.held_len[s] = 0;
                self.sustain &= !(1 << scope);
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
            v.clear();
        }
        self.sustain = 0;
        self.held_len.fill(0);
        self.age = 0;
    }
    fn process_frame(&mut self, left: &mut f32, right: &mut f32) {
        let mut sum = 0.0;
        for v in &mut self.voices {
            if v.active {
                let s = v.scope as usize;
                for _ in 0..2 {
                    sum += v.tick(
                        self.rate,
                        &self.parameters,
                        self.bend,
                        self.pressure + self.breath[s],
                        self.modulation[s],
                    ) * 0.5;
                }
            }
        }
        let output =
            (sum * self.parameters[12] * [1.2, 1.0, 1.0][self.parameters[0] as usize]) as f32;
        *left += output;
        *right += output;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::{self, File},
        io::{BufWriter, Write},
        time::Instant,
    };

    fn render_parameter(id: &str, value: f64) -> Vec<f32> {
        let mut p = Brass::new(48_000);
        assert!(p.set_parameter(id, value));
        assert_eq!(p.parameter(id), Some(value));
        p.note_on_scoped(60, 100, 16);
        (0..24_000)
            .map(|i| {
                if i == 6000 {
                    p.note_on_scoped(67, 90, 16);
                }
                if i == 12_000 {
                    p.note_off_scoped(67, 16);
                    p.note_off_scoped(60, 16);
                }
                let (mut l, mut r) = (0.0, 0.0);
                p.process_frame(&mut l, &mut r);
                l
            })
            .collect()
    }
    #[test]
    fn every_control_roundtrips_and_changes_audio() {
        for parameter in PARAMETERS {
            let a = render_parameter(parameter.id, parameter.min);
            let b = render_parameter(parameter.id, parameter.max);
            let difference: f64 = a
                .iter()
                .zip(&b)
                .map(|(a, b)| f64::from((a - b).abs()))
                .sum();
            assert!(
                difference > 0.001,
                "{}: difference={difference}",
                parameter.id
            );
        }
        let mut p = Brass::new(48_000);
        assert!(!p.set_parameter("level", f64::NAN));
        assert!(!p.set_parameter("unknown", 0.0));
        assert!(p.set_parameter("model", 1.6));
        assert_eq!(p.parameter("model"), Some(2.0));
    }
    #[test]
    fn mono_legato_returns_to_held_note_and_scopes_do_not_interfere() {
        let mut p = Brass::new(48_000);
        p.note_on_scoped(60, 100, 0);
        for _ in 0..2000 {
            p.process_frame(&mut 0.0, &mut 0.0);
        }
        let envelope = p.voices[0].envelope;
        p.note_on_scoped(67, 100, 0);
        assert_eq!(p.voices.iter().filter(|v| v.active).count(), 1);
        assert_eq!(p.voices[0].envelope, envelope);
        assert!(p.voices[0].target > p.voices[0].frequency);
        p.note_off_scoped(60, 0);
        assert_eq!(p.voices[0].note, 67);
        p.note_on_scoped(60, 100, 0);
        p.note_off_scoped(60, 0);
        assert_eq!(p.voices[0].note, 67);
        p.note_on_scoped(60, 100, 16);
        p.control_change_scoped(120, 0, 0);
        assert!(p.has_live_notes());
        p.note_off_scoped(67, 0);
        assert!(p.has_live_notes());
        p.control_change_scoped(123, 0, 16);
        assert!(!p.has_live_notes());
    }
    #[test]
    fn stealing_prefers_the_quietest_released_voice() {
        let mut p = Brass::new(48_000);
        p.set_parameter("poly", 4.0);
        for note in 60..64 {
            p.note_on_scoped(note, 100, 0);
        }
        p.note_off_scoped(61, 0);
        p.note_off_scoped(63, 0);
        p.voices[1].measured = 0.1;
        p.voices[3].measured = 0.01;
        p.note_on_scoped(72, 100, 0);
        assert_eq!(p.voices[3].note, 72);
        assert_eq!(p.voices[0].note, 60);
    }

    #[test]
    fn four_voice_chords_are_bounded_without_dynamic_gain_scaling() {
        for model in 0..3 {
            let mut p = Brass::new(48_000);
            p.set_parameter("model", f64::from(model));
            p.set_parameter("poly", 4.0);
            p.control_change_scoped(1, 127, 0);
            p.control_change_scoped(2, 127, 0);
            p.channel_pressure(127);
            for note in 48..58 {
                p.note_on_scoped(note, 127, 0);
            }
            assert_eq!(p.voices.iter().filter(|v| v.active).count(), 4);
            let mut peak = 0.0_f32;
            for _ in 0..48_000 {
                let (mut l, mut r) = (0.0, 0.0);
                p.process_frame(&mut l, &mut r);
                peak = peak.max(l.abs()).max(r.abs());
            }
            eprintln!("brass model={model} actual_four_voice_ten_note_peak={peak}");
            assert!(peak > 0.0 && peak < 1.0);
        }
    }
    #[test]
    fn removing_bore_feedback_stops_the_lip_oscillation() {
        let mut p = Brass::new(48_000);
        p.set_parameter("breath_noise", 0.0);
        p.note_on_scoped(60, 127, 0);
        for _ in 0..24_000 {
            p.process_frame(&mut 0.0, &mut 0.0);
        }
        assert!(p.voices[0].measured > 0.01);
        for _ in 0..48_000 {
            p.voices[0].bore.reset();
            p.process_frame(&mut 0.0, &mut 0.0);
        }
        assert!(p.voices[0].lip.z1.abs() < 1e-12);
        assert!(p.voices[0].measured < 1e-12);
    }
    #[test]
    #[ignore = "release-mode four-voice timing and raw spectral probes"]
    fn four_voice_timing_and_measurement_probes() {
        let output =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tmp/brass/probes");
        fs::create_dir_all(&output).unwrap();
        for model in 0..3 {
            let mut p = Brass::new(48_000);
            p.set_parameter("model", f64::from(model));
            p.set_parameter("poly", 4.0);
            for n in 48..52 {
                p.note_on_scoped(n, 127, 16);
            }
            let start = Instant::now();
            let mut energy = 0.0_f64;
            for _ in 0..96_000 {
                let (mut l, mut r) = (0.0, 0.0);
                p.process_frame(&mut l, &mut r);
                energy += f64::from(l * l + r * r);
                std::hint::black_box((l, r));
            }
            let factor = start.elapsed().as_secs_f64() / 2.0;
            assert_eq!(p.voices.iter().filter(|v| v.active).count(), 4);
            eprintln!(
                "brass model={model} actual_four_voice_realtime_factor={factor:.6} energy={energy:.4}"
            );
            assert!(factor < 0.30 && energy > 0.0);
            for velocity in [20, 60, 100, 127] {
                let mut p = Brass::new(48_000);
                p.set_parameter("model", f64::from(model));
                p.note_on_scoped(60, velocity, 0);
                let mut file = BufWriter::new(
                    File::create(output.join(format!("{model}-{velocity}.f32"))).unwrap(),
                );
                for _ in 0..96_000 {
                    let (mut l, mut r) = (0.0, 0.0);
                    p.process_frame(&mut l, &mut r);
                    file.write_all(&l.to_le_bytes()).unwrap();
                }
            }
        }
    }
}
