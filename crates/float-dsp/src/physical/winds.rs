//! Self-excited jet and single-reed digital waveguides.
//!
//! The bore, not a periodic excitation, sets the pitch. The reed is a bounded
//! negative-resistance pressure valve; the jet uses a delayed cubic flow curve.
//! Cylindrical stopped bores invert on each round trip (odd resonances), while
//! the conical bore includes the returning cone wave (all integer resonances).
use super::core::{DcBlocker, DelayLine, Noise};
use crate::ParameterMetadata;
use std::f64::consts::TAU;

macro_rules! parameters {
    ($(($id:literal, $name:literal, $unit:literal, $min:expr, $max:expr, $default:expr, $description:literal)),+ $(,)?) => {
        /// Stable controls for flute, clarinet and saxophone.
        pub const PARAMETERS: &[ParameterMetadata] = &[$(ParameterMetadata {
            id: $id, name: $name, unit: $unit, min: $min, max: $max,
            default: $default, description: $description,
        }),+];
    };
}
parameters! {
    ("model", "Model", "choice", 0.0, 2.0, 0.0, "Flute, clarinet, or saxophone."),
    ("breath", "Breath", "", 0.0, 1.0, 0.65, "Mouth pressure, augmented by velocity and CC2."),
    ("embouchure", "Embouchure", "", 0.0, 1.0, 0.5, "Jet width or reed opening."),
    ("brightness", "Brightness", "", 0.0, 1.0, 0.5, "Tone-hole and bell reflection losses."),
    ("breath_noise", "Breath noise", "", 0.0, 1.0, 0.12, "Turbulent airflow at the mouthpiece."),
    ("vibrato", "Vibrato", "", 0.0, 1.0, 0.0, "Pitch vibrato depth; CC1 adds expression."),
    ("vibrato_rate", "Vibrato rate", "Hz", 3.0, 8.0, 5.2, "Breath vibrato frequency."),
    ("growl", "Growl", "", 0.0, 1.0, 0.0, "Vocal-fold modulation of blowing pressure."),
    ("attack", "Attack", "s", 0.005, 0.15, 0.025, "Tonguing pressure rise time."),
    ("release", "Release", "s", 0.02, 0.4, 0.12, "Breath release time."),
    ("glide", "Glide", "s", 0.0, 0.2, 0.015, "Finger transition time for legato."),
    ("poly", "Polyphony", "voices", 1.0, 4.0, 1.0, "One is mono legato independently in each scope."),
    ("tune", "Tune", "cent", -100.0, 100.0, 0.0, "Global tuning offset."),
    ("level", "Level", "", 0.0, 1.0, 0.8, "Output level with fixed voice headroom."),
}
const MODEL: usize = 0;
const BREATH: usize = 1;
const EMBOUCHURE: usize = 2;
const BRIGHTNESS: usize = 3;
const NOISE: usize = 4;
const VIBRATO: usize = 5;
const VIBRATO_RATE: usize = 6;
const GROWL: usize = 7;
const ATTACK: usize = 8;
const RELEASE: usize = 9;
const GLIDE: usize = 10;
const POLY: usize = 11;
const TUNE: usize = 12;
const LEVEL: usize = 13;

struct AirColumn {
    bore: DelayLine,
    jet: DelayLine,
    dc: DcBlocker,
    radiation: DcBlocker,
    noise: Noise,
    active: bool,
    scope: u8,
    note: u8,
    age: u64,
    held: bool,
    sustained: bool,
    velocity: f64,
    envelope: f64,
    release_step: f64,
    release_left: usize,
    period: f64,
    target: f64,
    filter: f64,
    phase: f64,
    growl_phase: f64,
    elapsed: usize,
    measured: f64,
    previous_noise: f64,
}
impl AirColumn {
    fn new(rate: f64) -> Self {
        Self {
            bore: DelayLine::new((rate / 15.0) as usize + 16),
            jet: DelayLine::new((rate / 15.0) as usize + 16),
            dc: DcBlocker::new(10.0, rate),
            radiation: DcBlocker::new(80.0, rate),
            noise: Noise::new(1),
            active: false,
            scope: 0,
            note: 0,
            age: 0,
            held: false,
            sustained: false,
            velocity: 0.0,
            envelope: 0.0,
            release_step: 0.0,
            release_left: 0,
            period: 100.0,
            target: 100.0,
            filter: 0.0,
            phase: 0.0,
            growl_phase: 0.0,
            elapsed: 0,
            measured: 0.0,
            previous_noise: 0.0,
        }
    }
    fn clear(&mut self) {
        self.bore.reset();
        self.jet.reset();
        self.dc.reset();
        self.radiation.reset();
        self.filter = 0.0;
        self.envelope = 0.0;
        self.active = false;
        self.held = false;
        self.sustained = false;
        self.release_left = 0;
        self.phase = 0.0;
        self.growl_phase = 0.0;
        self.elapsed = 0;
        self.measured = 0.0;
        self.previous_noise = 0.0;
    }
    fn release(&mut self, rate: f64, seconds: f64) {
        self.release_left = (rate * seconds).max(1.0) as usize;
        self.release_step = self.envelope / self.release_left as f64;
    }
    fn sample(&mut self, rate: f64, p: &[f64; 14], expression: f64, wheel: f64, bend: f64) -> f64 {
        if !self.active {
            return 0.0;
        }
        if self.release_left > 0 {
            self.release_left -= 1;
            self.envelope = (self.envelope - self.release_step).max(0.0);
            if self.release_left == 0 {
                self.clear();
                return 0.0;
            }
        } else {
            self.envelope = (self.envelope + 1.0 / (rate * p[ATTACK])).min(1.0);
        }
        self.elapsed += 1;
        self.phase = (self.phase + TAU * p[VIBRATO_RATE] / rate) % TAU;
        self.growl_phase = (self.growl_phase + TAU * 83.0 / rate) % TAU;
        let onset = (self.elapsed as f64 / rate / 0.25).min(1.0);
        let vibrato = (p[VIBRATO] * 28.0 + wheel * 18.0) * onset * self.phase.sin();
        let desired = self.target * 2.0_f64.powf(-(bend + (p[TUNE] + vibrato) / 100.0) / 12.0);
        let glide = if p[GLIDE] == 0.0 {
            1.0
        } else {
            1.0 - (-1.0 / (rate * p[GLIDE])).exp()
        };
        self.period += (desired - self.period) * glide;
        let model = p[MODEL] as usize;
        // The reflection filter has a phase delay which must be removed from
        // the geometrical bore length, including at high notes/sample rates.
        let cutoff = (if model == 0 {
            1.5 + 2.0 * self.velocity
        } else {
            1.8 + 7.0 * p[BRIGHTNESS] + 5.0 * self.velocity
        }) * (0.6 + 0.8 * p[BRIGHTNESS])
            * rate
            / self.period;
        let pole = (-TAU * cutoff.min(rate * 0.42) / rate).exp();
        let omega = TAU / self.period;
        let filter_phase = (pole * omega.sin()).atan2(1.0 - pole * omega.cos());
        let loop_period = self.period * if model == 1 { 0.5 } else { 1.0 };
        let jet_length = if model == 0 {
            (self.period * 0.08).max(2.0)
        } else {
            0.0
        };
        let delay = loop_period - filter_phase / omega - jet_length;
        let returning = self.bore.read(delay.max(2.0));
        // A two-point cone/embouchure reflection rejects static flow without
        // introducing the pitch-dependent phase error of a DC pole in the loop.
        // At the fundamental these taps are opposite, so the gain is exactly 1.
        let reflection = if model == 1 {
            returning
        } else {
            0.8 * returning - 0.2 * self.bore.read((delay - self.period * 0.5).max(2.0))
        };
        self.filter = crate::flush_denormal((1.0 - pole) * reflection + pole * self.filter);
        let reflected = if model == 1 {
            -self.filter
        } else {
            self.filter
        };
        let pressure = (0.55 + 0.35 * self.velocity + 0.15 * p[BREATH] + 0.12 * expression)
            * (1.0 + 0.08 * p[GROWL] * self.growl_phase.sin());
        let flow = if model == 0 {
            let x = self.jet.read(jet_length);
            self.jet.push(reflected);
            // Cubic jet deflection near the labium. Negative differential
            // resistance supplies acoustic energy until jet saturation balances
            // radiation losses; there is no oscillator or injected periodic tone.
            let drive = 1.0 + (0.06 + 0.12 * pressure + 0.08 * p[EMBOUCHURE]) * self.envelope;
            let x = x.clamp(-1.5, 1.5);
            drive * x - (0.45 + 0.25 * p[EMBOUCHURE]) * x * x * x
        } else {
            // Reduced pressure-controlled reed table: the small-signal slope is
            // >1 and the closing reed reduces incremental flow at high pressure.
            // Cone-wave asymmetry introduces even partials in the sax model.
            let opening = 0.7 + 0.6 * p[EMBOUCHURE];
            let x = reflected / opening;
            let asymmetry = if model == 2 { 0.65 } else { 0.0 };
            opening * (1.0 + (0.12 + 0.18 * pressure) * self.envelope) * x / (1.0 + x.abs())
                + asymmetry * x * x / (1.0 + x * x)
        };
        let turbulent = self.noise.sample();
        let startup = if self.elapsed < (rate * 0.02) as usize {
            0.002
        } else {
            0.0
        };
        let noise = turbulent * (startup + p[NOISE] * 0.0006 * self.velocity);
        // A tongue-release pressure step is a finite, nonperiodic excitation.
        // It seeds the bore's low modes before turbulent airflow takes over.
        let tongue = if (self.elapsed as f64) < self.period * 0.5 {
            0.08
        } else {
            0.0
        };
        self.bore.push(flow + noise + tongue);
        let output = self.radiation.process(self.dc.process(returning));
        // Velocity changes pressure AND turbulent airflow, not just an output
        // filter; jet/reed operating point and radiation determine the spectrum.
        let air = (turbulent - self.previous_noise)
            * p[NOISE]
            * self.velocity.powi(2)
            * 0.12
            * (rate / 48_000.0).sqrt();
        self.previous_noise = turbulent;
        let output = (output * [0.35, 0.7, 0.5][model] + air)
            * self.envelope
            * self.velocity
            * (0.85 + 0.1 * expression);
        self.measured = self.measured * 0.999 + output.abs() * 0.001;
        output
    }
}

/// Four preallocated air columns with independently scoped mono legato.
pub struct Winds {
    voices: [AirColumn; 4],
    parameters: [f64; 14],
    rate: f64,
    age: u64,
    pedal: u32,
    wheel: [f64; 32],
    breath: [f64; 32],
    pressure: f64,
    bend: f64,
    bend_range: u8,
    held: [[u8; 128]; 32],
    repeats: [[u8; 128]; 32],
    order: [[u64; 128]; 32],
}
impl Winds {
    /// Allocates bore and jet delays outside realtime processing.
    pub fn new(sample_rate: u32) -> Self {
        let rate = f64::from(sample_rate.max(1));
        Self {
            voices: std::array::from_fn(|_| AirColumn::new(rate)),
            parameters: std::array::from_fn(|i| PARAMETERS[i].default),
            rate,
            age: 0,
            pedal: 0,
            wheel: [0.0; 32],
            breath: [0.0; 32],
            pressure: 0.0,
            bend: 0.0,
            bend_range: 2,
            held: [[0; 128]; 32],
            repeats: [[0; 128]; 32],
            order: [[0; 128]; 32],
        }
    }
    fn retune(v: &mut AirColumn, note: u8, velocity: u8, rate: f64) {
        v.note = note;
        v.velocity = f64::from(velocity.min(127)) / 127.0;
        v.target = rate / (440.0 * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0));
        v.held = true;
        v.sustained = false;
        v.release_left = 0;
    }
}
impl super::PhysicalModel for Winds {
    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        let Some(i) = PARAMETERS.iter().position(|p| p.id == id) else {
            return false;
        };
        let mut value = value.clamp(PARAMETERS[i].min, PARAMETERS[i].max);
        if i == MODEL || i == POLY {
            value = value.round();
        }
        if i == MODEL && value != self.parameters[i] {
            self.reset();
        }
        self.parameters[i] = value;
        true
    }
    fn parameter(&self, id: &str) -> Option<f64> {
        PARAMETERS
            .iter()
            .position(|p| p.id == id)
            .map(|i| self.parameters[i])
    }
    fn note_on_scoped(&mut self, note: u8, velocity: u8, scope: u8) {
        if scope > 31 || note > 127 {
            return;
        }
        if velocity == 0 {
            self.note_off_scoped(note, scope);
            return;
        }
        self.held[scope as usize][note as usize] = velocity.min(127);
        self.repeats[scope as usize][note as usize] =
            self.repeats[scope as usize][note as usize].saturating_add(1);
        self.age = self.age.wrapping_add(1);
        self.order[scope as usize][note as usize] = self.age;
        let count = self
            .voices
            .iter()
            .filter(|v| v.active && v.scope == scope)
            .count();
        if count > 0 && self.parameters[POLY] == 1.0 {
            let v = self
                .voices
                .iter_mut()
                .filter(|v| v.active && v.scope == scope)
                .max_by_key(|v| v.age)
                .unwrap();
            Self::retune(v, note, velocity, self.rate);
            v.age = self.age;
            return;
        }
        let index = if count >= self.parameters[POLY] as usize {
            self.voices
                .iter()
                .enumerate()
                .filter(|(_, v)| v.active && v.scope == scope)
                .min_by(|(_, a), (_, b)| {
                    (a.held || a.sustained)
                        .cmp(&(b.held || b.sustained))
                        .then_with(|| {
                            if !a.held && !a.sustained {
                                a.measured.total_cmp(&b.measured)
                            } else {
                                a.age.cmp(&b.age)
                            }
                        })
                })
                .unwrap()
                .0
        } else {
            self.voices
                .iter()
                .position(|v| !v.active)
                .unwrap_or_else(|| {
                    self.voices
                        .iter()
                        .enumerate()
                        .min_by(|(_, a), (_, b)| {
                            (a.held || a.sustained)
                                .cmp(&(b.held || b.sustained))
                                .then_with(|| {
                                    if !a.held && !a.sustained {
                                        a.measured.total_cmp(&b.measured)
                                    } else {
                                        a.age.cmp(&b.age)
                                    }
                                })
                        })
                        .unwrap()
                        .0
                })
        };
        let v = &mut self.voices[index];
        v.clear();
        Self::retune(v, note, velocity, self.rate);
        v.period = v.target;
        v.scope = scope;
        v.age = self.age;
        v.active = true;
        v.noise = Noise::new(0x718a_23c1 ^ u32::from(note) ^ (u32::from(scope) << 16));
    }
    fn note_off_scoped(&mut self, note: u8, scope: u8) {
        if scope > 31 || note > 127 {
            return;
        }
        let repeats = &mut self.repeats[scope as usize][note as usize];
        *repeats = repeats.saturating_sub(1);
        if *repeats == 0 {
            self.held[scope as usize][note as usize] = 0;
        }
        let Some(index) = self
            .voices
            .iter()
            .enumerate()
            .filter(|(_, v)| v.active && v.held && v.scope == scope && v.note == note)
            .min_by_key(|(_, v)| v.age)
            .map(|(i, _)| i)
        else {
            return;
        };
        let v = &mut self.voices[index];
        if self.parameters[POLY] == 1.0
            && let Some(n) = self.held[scope as usize]
                .iter()
                .enumerate()
                .filter(|(_, x)| **x > 0)
                .max_by_key(|(n, _)| self.order[scope as usize][*n])
                .map(|(n, _)| n)
        {
            Self::retune(v, n as u8, self.held[scope as usize][n], self.rate);
            return;
        }
        v.held = false;
        v.sustained = self.pedal & (1 << scope) != 0;
        if !v.sustained {
            v.release(self.rate, self.parameters[RELEASE]);
        }
    }
    fn control_change_scoped(&mut self, controller: u8, value: u8, scope: u8) {
        if scope > 31 {
            return;
        }
        match controller {
            1 => self.wheel[scope as usize] = f64::from(value.min(127)) / 127.0,
            2 => self.breath[scope as usize] = f64::from(value.min(127)) / 127.0,
            64 => {
                if value >= 64 {
                    self.pedal |= 1 << scope;
                } else {
                    self.pedal &= !(1 << scope);
                    for v in &mut self.voices {
                        if v.active && v.scope == scope && v.sustained && !v.held {
                            v.sustained = false;
                            v.release(self.rate, self.parameters[RELEASE]);
                        }
                    }
                }
            }
            120 | 123 => {
                for v in &mut self.voices {
                    if v.scope == scope {
                        v.clear();
                    }
                }
                self.held[scope as usize].fill(0);
                self.repeats[scope as usize].fill(0);
                self.order[scope as usize].fill(0);
                self.pedal &= !(1 << scope);
            }
            _ => {}
        }
    }
    fn pitch_bend(&mut self, value: u16) {
        self.bend = (f64::from(value.min(16383)) - 8192.0) / 8192.0;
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
        self.held.fill([0; 128]);
        self.repeats.fill([0; 128]);
        self.order.fill([0; 128]);
        self.pedal = 0;
        self.age = 0;
        self.wheel.fill(0.0);
        self.breath.fill(0.0);
        self.pressure = 0.0;
        self.bend = 0.0;
    }
    fn process_frame(&mut self, left: &mut f32, right: &mut f32) {
        let mut sum = 0.0;
        for v in &mut self.voices {
            let scope = v.scope as usize;
            sum += v.sample(
                self.rate,
                &self.parameters,
                self.breath[scope] + self.pressure * 0.5 + self.wheel[scope] * 0.25,
                self.wheel[scope],
                self.bend * f64::from(self.bend_range),
            );
        }
        let output = (sum
            * self.parameters[LEVEL]
            * [1.24, 1.05, 1.05][self.parameters[MODEL] as usize]) as f32;
        *left += output;
        *right += output;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::physical::PhysicalModel;

    fn render(p: &mut Winds, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|_| {
                let (mut l, mut r) = (0.0, 0.0);
                p.process_frame(&mut l, &mut r);
                assert_eq!(l, r);
                l
            })
            .collect()
    }

    #[test]
    fn controls_roundtrip_and_change_the_acoustic_output() {
        for model in 0..3 {
            for parameter in PARAMETERS.iter().filter(|p| p.id != "model") {
                let make = |value| {
                    let mut p = Winds::new(48_000);
                    assert!(p.set_parameter("model", f64::from(model)));
                    // Rate needs a nonzero depth; otherwise changing an LFO's
                    // speed correctly has no audible effect.
                    if parameter.id == "vibrato_rate" {
                        p.set_parameter("vibrato", 0.4);
                    }
                    assert!(p.set_parameter(parameter.id, value));
                    assert_eq!(p.parameter(parameter.id), Some(value));
                    assert!(!p.set_parameter(parameter.id, f64::NAN));
                    p.note_on_scoped(72, 100, 16);
                    let mut audio = render(&mut p, 9600);
                    p.note_on_scoped(69, 100, 16);
                    audio.extend(render(&mut p, 9600));
                    p.note_off_scoped(72, 16);
                    p.note_off_scoped(69, 16);
                    audio.extend(render(&mut p, 24_000));
                    audio
                };
                let a = make(parameter.min);
                let b = make(parameter.max);
                let difference: f64 = a
                    .iter()
                    .zip(&b)
                    .map(|(a, b)| f64::from(a - b).powi(2))
                    .sum();
                assert!(
                    difference > 1e-6,
                    "model={model} parameter={} difference={difference}",
                    parameter.id
                );
            }
        }
    }

    #[test]
    fn legato_last_note_priority_repeated_keys_and_polyphonic_release() {
        let mut p = Winds::new(48_000);
        p.note_on_scoped(72, 100, 16);
        render(&mut p, 4800);
        let envelope = p.voices[0].envelope;
        p.note_on_scoped(60, 100, 16);
        p.note_on_scoped(67, 100, 16);
        assert_eq!(p.voices.iter().filter(|v| v.active).count(), 1);
        assert_eq!(p.voices[0].envelope, envelope);
        p.note_off_scoped(67, 16);
        assert_eq!(p.voices[0].note, 60);
        p.note_off_scoped(60, 16);
        assert_eq!(p.voices[0].note, 72);
        p.note_on_scoped(72, 80, 16);
        p.note_off_scoped(72, 16);
        assert!(p.voices[0].held);
        p.note_off_scoped(72, 16);
        assert!(!p.voices[0].held);
        p.reset();
        p.set_parameter("poly", 4.0);
        p.note_on_scoped(60, 100, 0);
        p.note_on_scoped(60, 100, 0);
        p.note_off_scoped(60, 0);
        assert_eq!(p.voices.iter().filter(|v| v.active && v.held).count(), 1);
        p.note_off_scoped(60, 0);
        assert_eq!(p.voices.iter().filter(|v| v.active && v.held).count(), 0);
    }

    #[test]
    fn four_real_voices_chord_headroom_and_reset_reproducibility() {
        for model in 0..3 {
            let mut p = Winds::new(48_000);
            p.set_parameter("model", f64::from(model));
            p.set_parameter("poly", 4.0);
            p.control_change_scoped(1, 127, 16);
            p.control_change_scoped(2, 127, 16);
            p.channel_pressure(127);
            for note in 60..70 {
                p.note_on_scoped(note, 127, 16);
            }
            assert_eq!(p.voices.iter().filter(|v| v.active).count(), 4);
            let audio = render(&mut p, 96_000);
            let peak = audio.iter().map(|x| x.abs()).fold(0.0_f32, f32::max);
            eprintln!(
                "winds model={model} actual_polyphony=4 max_CC1_CC2_pressure chord_peak={peak}"
            );
            assert!(peak > 0.01 && peak <= 1.0);
            assert_eq!(p.voices.iter().filter(|v| v.active).count(), 4);
            p.reset();
            p.note_on_scoped(72, 100, 16);
            let a = render(&mut p, 9600);
            p.reset();
            p.note_on_scoped(72, 100, 16);
            assert_eq!(a, render(&mut p, 9600));
        }
    }

    #[test]
    #[ignore = "release-mode four-air-column performance measurement"]
    fn actual_full_polyphony_realtime_factor() {
        for model in 0..3 {
            let mut p = Winds::new(48_000);
            p.set_parameter("model", f64::from(model));
            p.set_parameter("poly", 4.0);
            for note in 60..64 {
                p.note_on_scoped(note, 127, 16);
            }
            let start = std::time::Instant::now();
            let mut energy = 0.0_f64;
            for _ in 0..96_000 {
                let (mut l, mut r) = (0.0, 0.0);
                p.process_frame(&mut l, &mut r);
                energy += f64::from(l).powi(2);
                std::hint::black_box((l, r));
            }
            let factor = start.elapsed().as_secs_f64() / 2.0;
            eprintln!(
                "winds model={model} actual_voices=4 realtime_factor={factor:.5} energy={energy:.4}"
            );
            assert!(factor <= 0.30 && energy > 0.01);
            assert_eq!(p.voices.iter().filter(|v| v.active).count(), 4);
        }
    }
}
