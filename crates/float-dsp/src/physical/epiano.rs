//! Hammer-excited tine/tonebar and reed electric pianos with nonlinear pickups.
//!
//! Uses a reduced six-coordinate cantilever normal-mode system with finite
//! velocity-dependent hammer contact, followed by spatial flux/charge conversion
//! and its time derivative. The two near-fundamental coordinates approximate
//! coupled tine/tonebar sustain, not the isolated tonebar's eigenfrequency.
//! Physical reference: Pfeifle, DAFx-17, "Real-time Physical Model of a Wurlitzer
//! and Rhodes Electric Piano" (https://dafx.de/paper-archive/2017/papers/DAFx17_paper_79.pdf).
//! This compact reduction omits full beam geometry, reciprocal hammer contact,
//! measured pickup field maps, cabinet response, and key/pedal mechanical noise.
use super::core::{Biquad, DcBlocker, ModalBank};
use super::voice::{Voice, VoicePool};
use crate::ParameterMetadata;
use std::f64::consts::{PI, TAU};

/// Stable electric-piano parameter metadata.
pub const PARAMETERS: &[ParameterMetadata] = &[
    ParameterMetadata {
        id: "model",
        name: "Model",
        unit: "choice",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        description: "Tine electromagnetic or reed electrostatic pickup.",
    },
    ParameterMetadata {
        id: "hammer_hardness",
        name: "Hammer hardness",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.5,
        description: "Hammer contact stiffness; harder felt shortens the force pulse.",
    },
    ParameterMetadata {
        id: "tonebar",
        name: "Tonebar",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.4,
        description: "Long-lived tonebar contribution and tine beating.",
    },
    ParameterMetadata {
        id: "decay",
        name: "Decay",
        unit: "",
        min: 0.25,
        max: 2.0,
        default: 1.0,
        description: "Scales mechanical mode T60.",
    },
    ParameterMetadata {
        id: "pickup_symmetry",
        name: "Pickup symmetry",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.5,
        description: "Pickup offset controls even harmonics and bark.",
    },
    ParameterMetadata {
        id: "pickup_distance",
        name: "Pickup distance",
        unit: "",
        min: 0.2,
        max: 1.0,
        default: 0.55,
        description: "Gap between resonator and pickup; closer produces stronger nonlinear bark.",
    },
    ParameterMetadata {
        id: "tremolo_rate",
        name: "Tremolo rate",
        unit: "Hz",
        min: 0.1,
        max: 12.0,
        default: 4.5,
        description: "Stereo tremolo motor rate.",
    },
    ParameterMetadata {
        id: "tremolo_depth",
        name: "Tremolo depth",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        description: "Amplitude modulation depth; CC1 adds tremolo.",
    },
    ParameterMetadata {
        id: "stereo_width",
        name: "Stereo width",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 1.0,
        description: "Tremolo phase spread from mono to opposite-phase stereo.",
    },
    ParameterMetadata {
        id: "drive",
        name: "Drive",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        description: "Per-voice preamplifier saturation, with fixed headroom.",
    },
    ParameterMetadata {
        id: "release",
        name: "Release",
        unit: "s",
        min: 0.03,
        max: 0.6,
        default: 0.14,
        description: "Damper settling time after key release.",
    },
    ParameterMetadata {
        id: "dynamics",
        name: "Dynamics",
        unit: "",
        min: 0.5,
        max: 2.0,
        default: 1.0,
        description: "Hammer velocity response exponent.",
    },
    ParameterMetadata {
        id: "tune",
        name: "Tune",
        unit: "cent",
        min: -100.0,
        max: 100.0,
        default: 0.0,
        description: "Fine tuning relative to A4=440 Hz.",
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

// The six coordinates are mechanical normal modes, not continuously driven
// oscillators. A finite hammer force drives their displacement Green functions.
// The tine and tonebar share a near-degenerate fundamental, with different loss;
// cantilever bending modes supply the short, inharmonic strike transient.
// Reduced spatial flux/charge laws around the adjustable pickup resting point.
// This is not a measured per-key FEM field map (see the realism limitations).
fn pickup_flux(x: f64, reed: bool, gap: f64, offset: f64) -> f64 {
    if !reed {
        // Local magnetic-flux Taylor expansion: off-axis even harmonics and
        // cubic curvature, becoming appreciable at large tine displacement.
        x + offset * gap * x * x + 0.75 * gap * gap * x * x * x
    } else {
        // Differential electrostatic capacitance, regularized beyond normal
        // displacement; electrode imbalance creates the asymmetric reed bark.
        let z = gap * x;
        x * (1.0 + offset * z + z * z) / (1.0 + 0.18 * z * z)
    }
}

struct ElectricVoice {
    modes: ModalBank<6>,
    filters: [Biquad; 2],
    dc: DcBlocker,
    rate: f64,
    p: [f64; 14],
    note: u8,
    bend: f64,
    velocity: f64,
    contact: usize,
    strike: usize,
    flight: usize,
    age: usize,
    release_left: usize,
    release_gain: f64,
    release_step: f64,
    active: bool,
    measured: f64,
    previous_flux: f64,
    voltage_scale: f64,
}
impl ElectricVoice {
    fn new(rate: f64) -> Self {
        Self {
            modes: ModalBank::default(),
            filters: [Biquad::lowpass(rate * 2.0, rate * 0.40, 0.707); 2],
            dc: DcBlocker::new(12.0, rate * 2.0),
            rate,
            p: std::array::from_fn(|i| PARAMETERS[i].default),
            note: 60,
            bend: 0.0,
            velocity: 0.0,
            contact: 1,
            strike: 0,
            flight: 0,
            age: 0,
            release_left: 0,
            release_gain: 1.0,
            release_step: 1.0,
            active: false,
            measured: 0.0,
            previous_flux: 0.0,
            voltage_scale: 1.0,
        }
    }
    fn configure_modes(&mut self) {
        let f = 440.0
            * 2.0_f64.powf((f64::from(self.note) - 69.0 + self.bend + self.p[12] / 100.0) / 12.0);
        self.voltage_scale = self.rate * 2.0 / (TAU * f);
        let reed = self.p[0] >= 0.5;
        let t60 = (if reed { 3.5 } else { 6.5 })
            * (261.6256 / f).powf(0.23).clamp(0.48, 1.65)
            * self.p[3];
        let ratios = if reed {
            [1.0, 1.001, 6.267, 17.55, 34.39, 56.84]
        } else {
            [1.0, 1.0005, 6.267, 17.55, 34.39, 56.84]
        };
        let gains = [
            1.0,
            self.p[2] * if reed { 0.12 } else { 0.38 },
            0.035 * self.velocity,
            0.008 * self.velocity,
            0.002 * self.velocity,
            0.0005 * self.velocity,
        ];
        for i in 0..6 {
            let hz = f * ratios[i];
            // Suppress modes outside the useful mechanical/pickup bandwidth;
            // never fold a clamped resonator back into the audible range.
            let gain = if hz < self.rate * 0.40 { gains[i] } else { 0.0 };
            let loss = if i == 0 {
                1.0
            } else if i == 1 {
                1.6
            } else {
                0.055 / (i - 1) as f64
            };
            self.modes.set_mode(
                i,
                self.rate * 2.0,
                hz,
                t60 * loss,
                gain * (TAU * hz / (self.rate * 2.0)).sin(),
            );
        }
    }
    fn sample(&mut self, pressure: f64) -> f64 {
        if !self.active {
            return 0.0;
        }
        if self.release_left > 0 {
            self.release_left -= 1;
            self.release_gain *= self.release_step;
            if self.release_left == 0 {
                self.reset();
                return 0.0;
            }
        }
        // Hammer travel is not electronic latency: heavier bass actions take
        // longer to reach the resonator, and soft strikes travel more slowly.
        // Its register dependence also avoids unrealistically phase-locked attacks.
        if self.flight > 0 {
            self.flight -= 1;
            return 0.0;
        }
        let mut out = 0.0;
        for _ in 0..2 {
            let force = if self.strike < self.contact {
                self.strike += 1;
                (PI * self.strike as f64 / (self.contact + 1) as f64).sin() * PI
                    / (2.0 * self.contact as f64)
                    * self.velocity
            } else {
                0.0
            };
            let x = self.modes.process(force) * self.release_gain;
            let gap = 0.20 + 0.62 * (1.0 - self.p[5]);
            let offset = self.p[4] * (1.0 + pressure * 0.15);
            let pickup = pickup_flux(x, self.p[0] >= 0.5, gap, offset);
            // Faraday induction (tine), or capacitive charge current (reed):
            // voltage follows the time derivative, not the displacement itself.
            // Divide by fundamental angular frequency for keyboard gain balance.
            let voltage = (pickup - self.previous_flux) * self.voltage_scale;
            self.previous_flux = pickup;
            let preamp = 1.0 + 4.0 * self.p[9];
            let driven =
                voltage * preamp / ((1.0 + self.p[9] * (voltage * preamp).abs()) * preamp.sqrt());
            out = self.dc.process(driven);
            for filter in &mut self.filters {
                out = filter.process(out);
            }
        }
        self.age += 1;
        if self.age > (self.rate * 50.0 * self.p[3]) as usize {
            self.reset();
            return 0.0;
        }
        self.measured = self.measured * 0.999 + out.abs() * 0.001;
        // Fixed per-voice gain, never normalized by concurrent voice count.
        out * if self.p[0] < 0.5 { 0.165 } else { 0.19 }
    }
}
impl Voice for ElectricVoice {
    fn start(&mut self, note: u8, velocity: u8) {
        self.reset();
        self.note = note.min(127);
        self.velocity = (f64::from(velocity.min(127)) / 127.0).powf(self.p[11]);
        let f = 440.0 * 2.0_f64.powf((f64::from(self.note) - 69.0) / 12.0);
        // Felt compression shortens contact with hammer speed. Contact is
        // expressed in seconds and scaled for the shorter treble tines/reeds.
        let seconds = (0.00018 + 0.00075 * (1.0 - self.p[1])) / (0.35 + self.velocity.sqrt())
            * (261.6256 / f).sqrt().clamp(0.22, 2.5);
        self.contact = (seconds * self.rate * 2.0).round().max(2.0) as usize;
        self.flight = (self.rate * 0.012 * (261.6256 / f).sqrt().clamp(0.35, 2.5)
            / (0.5 + 0.5 * self.velocity.sqrt())) as usize;
        self.configure_modes();
        self.active = true;
    }
    fn release(&mut self) {
        self.release_left = (self.rate * self.p[10]).max(1.0) as usize;
        self.release_step = (-12.0 / self.release_left as f64).exp();
    }
    fn reset(&mut self) {
        self.modes.reset();
        self.dc.reset();
        for filter in &mut self.filters {
            filter.reset();
        }
        self.strike = 0;
        self.flight = 0;
        self.age = 0;
        self.release_left = 0;
        self.release_gain = 1.0;
        self.measured = 0.0;
        self.previous_flux = 0.0;
        self.active = false;
    }
    fn active(&self) -> bool {
        self.active
    }
    fn level(&self) -> f64 {
        self.measured
    }
}

/// Thirty-two-voice physical electric piano, with stereo tremolo and drive.
pub struct Epiano {
    voices: VoicePool<ElectricVoice, 32>,
    p: [f64; 14],
    rate: f64,
    phase: f64,
    bend_value: u16,
    bend_range: u8,
    modulation: f64,
    pressure: f64,
}
impl Epiano {
    /// Constructs all modal voices outside the audio callback.
    pub fn new(sample_rate: u32) -> Self {
        let rate = f64::from(sample_rate.max(1));
        Self {
            voices: VoicePool::new(|| ElectricVoice::new(rate)),
            p: std::array::from_fn(|i| PARAMETERS[i].default),
            rate,
            phase: 0.0,
            bend_value: 8192,
            bend_range: 2,
            modulation: 0.0,
            pressure: 0.0,
        }
    }
    fn bend(&self) -> f64 {
        (f64::from(self.bend_value) - 8192.0) / 8192.0 * f64::from(self.bend_range)
    }
}
impl super::PhysicalModel for Epiano {
    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        let Some(i) = PARAMETERS.iter().position(|p| p.id == id) else {
            return false;
        };
        self.p[i] =
            if i == 0 { value.round() } else { value }.clamp(PARAMETERS[i].min, PARAMETERS[i].max);
        self.voices.for_each_mut(|v| {
            // Model and contact geometry are latched at strike; output and
            // pickup controls can be automated while a note rings.
            if i != 0 {
                v.p[i] = self.p[i];
            }
            if v.active && matches!(i, 2 | 3 | 12) {
                v.configure_modes();
            }
        });
        true
    }
    fn parameter(&self, id: &str) -> Option<f64> {
        PARAMETERS
            .iter()
            .position(|p| p.id == id)
            .map(|i| self.p[i])
    }
    fn note_on_scoped(&mut self, note: u8, velocity: u8, scope: u8) {
        let bend = self.bend();
        self.voices.note_on_with(note, velocity, scope, |v| {
            v.p = self.p;
            v.bend = bend;
        });
    }
    fn note_off_scoped(&mut self, note: u8, scope: u8) {
        self.voices.note_off(note, scope);
    }
    fn control_change_scoped(&mut self, controller: u8, value: u8, scope: u8) {
        match controller {
            1 => self.modulation = f64::from(value.min(127)) / 127.0,
            64 => self.voices.sustain(scope, value >= 64),
            120 | 123 => self.voices.all_notes_off(scope),
            _ => {}
        }
    }
    fn pitch_bend(&mut self, value: u16) {
        self.bend_value = value.min(16383);
        let bend = self.bend();
        self.voices.for_each_mut(|v| {
            v.bend = bend;
            if v.active {
                v.configure_modes();
            }
        });
    }
    fn set_pitch_bend_range(&mut self, value: u8) {
        self.bend_range = value.min(48);
        self.pitch_bend(self.bend_value);
    }
    fn channel_pressure(&mut self, value: u8) {
        self.pressure = f64::from(value.min(127)) / 127.0;
    }
    fn has_live_notes(&self) -> bool {
        self.voices.has_live_notes()
    }
    fn reset(&mut self) {
        self.voices.reset();
        self.phase = 0.0;
    }
    fn process_frame(&mut self, left: &mut f32, right: &mut f32) {
        if !self.voices.active() {
            return;
        }
        let mut sum = 0.0;
        self.voices.for_each_mut(|v| sum += v.sample(self.pressure));
        let depth = (self.p[7] + self.modulation * 0.6).min(1.0);
        let l = 1.0 - depth * 0.5 * (1.0 + self.phase.sin());
        let r = 1.0 - depth * 0.5 * (1.0 + (self.phase + PI * self.p[8]).sin());
        self.phase = (self.phase + TAU * self.p[6] / self.rate) % TAU;
        *left += (sum * self.p[13] * l) as f32;
        *right += (sum * self.p[13] * r) as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::super::PhysicalModel;
    use super::*;

    #[test]
    fn pickup_oversampling_reduces_folded_third_harmonic() {
        fn alias(reed: bool, oversampling: usize) -> f64 {
            let rate = 48_000.0 * oversampling as f64;
            let mut filters = [Biquad::lowpass(rate, 19_200.0, 0.707); 2];
            let (mut re, mut im, mut prev) = (0.0, 0.0, 0.0);
            // 9 kHz fundamental: the third harmonic folds to 21 kHz at 1x.
            // Coherent one-second analysis after a 100 ms filter warm-up.
            for i in 0..52_800 {
                let mut y = 0.0;
                for sub in 0..oversampling {
                    let time = (i * oversampling + sub) as f64 / rate;
                    let x = 0.9 * (TAU * 9000.0 * time).sin();
                    let flux = pickup_flux(x, reed, 0.7, 0.5);
                    y = (flux - prev) * rate / (TAU * 9000.0);
                    prev = flux;
                    if oversampling > 1 {
                        for filter in &mut filters {
                            y = filter.process(y);
                        }
                    }
                }
                if i >= 4800 {
                    let phase = TAU * 21_000.0 * i as f64 / 48_000.0;
                    re += y * phase.cos();
                    im += y * phase.sin();
                }
            }
            re.hypot(im) / 24_000.0
        }
        for reed in [false, true] {
            let (native, doubled) = (alias(reed, 1), alias(reed, 2));
            let reduction = 20.0 * (doubled / native).log10();
            eprintln!(
                "pickup reed={reed} alias21k_1x={native:.6} alias21k_2x={doubled:.6} reduction_db={reduction:.2}"
            );
            assert!(reduction < -10.0);
        }
    }
    #[test]
    fn headroom_at_all_rates_without_a_limiter() {
        for rate in [44_100, 48_000, 88_200, 96_000] {
            for model in 0..2 {
                for count in [1, 10] {
                    let mut p = Epiano::new(rate);
                    p.set_parameter("model", model as f64);
                    for note in 48..48 + count {
                        p.note_on_scoped(note, 127, 0);
                    }
                    let mut peak = 0.0_f32;
                    for _ in 0..rate {
                        let (mut l, mut r) = (0.0, 0.0);
                        p.process_frame(&mut l, &mut r);
                        peak = peak.max(l.abs()).max(r.abs());
                    }
                    eprintln!("headroom rate={rate} model={model} count={count} peak={peak}");
                    assert!(peak > 0.0 && peak < 1.0);
                }
            }
        }
    }

    fn audio(model: usize, parameter: Option<(&str, f64)>) -> Vec<f32> {
        let mut p = Epiano::new(48_000);
        p.set_parameter("model", model as f64);
        // Rate and width require nonzero tremolo to be observable.
        p.set_parameter("tremolo_depth", 0.45);
        if let Some((id, value)) = parameter {
            assert!(p.set_parameter(id, value));
        }
        p.note_on_scoped(60, 100, 16);
        (0..24_000)
            .flat_map(|i| {
                if i == 12_000 {
                    p.note_off_scoped(60, 16);
                }
                let (mut l, mut r) = (0.0, 0.0);
                p.process_frame(&mut l, &mut r);
                [l, r]
            })
            .collect()
    }
    #[test]
    fn every_parameter_roundtrips_and_changes_audio() {
        for model in 0..2 {
            for meta in PARAMETERS {
                let mut p = Epiano::new(48_000);
                for value in [meta.min, meta.max, meta.default] {
                    assert!(p.set_parameter(meta.id, value));
                    assert_eq!(p.parameter(meta.id), Some(value));
                }
                assert!(!p.set_parameter(meta.id, f64::NAN));
                assert_ne!(
                    audio(model, Some((meta.id, meta.min))),
                    audio(model, Some((meta.id, meta.max))),
                    "{}",
                    meta.id
                );
            }
        }
    }
    #[test]
    fn scoped_all_notes_off_preserves_other_pickups() {
        for model in 0..2 {
            let (mut a, mut b) = (Epiano::new(48_000), Epiano::new(48_000));
            for p in [&mut a, &mut b] {
                p.set_parameter("model", model as f64);
                p.note_on_scoped(64, 127, 16);
            }
            a.note_on_scoped(48, 127, 0);
            for _ in 0..4800 {
                for p in [&mut a, &mut b] {
                    let (mut l, mut r) = (0.0, 0.0);
                    p.process_frame(&mut l, &mut r);
                }
            }
            a.control_change_scoped(120, 0, 0);
            for _ in 0..4800 {
                let (mut l, mut r, mut bl, mut br) = (0.0, 0.0, 0.0, 0.0);
                a.process_frame(&mut l, &mut r);
                b.process_frame(&mut bl, &mut br);
                assert_eq!((l, r), (bl, br));
            }
            a.control_change_scoped(123, 0, 16);
            assert!(!a.has_live_notes());
            let (mut l, mut r) = (0.0, 0.0);
            a.process_frame(&mut l, &mut r);
            assert_eq!((l, r), (0.0, 0.0));
        }
    }
    #[test]
    fn full_polyphony_remains_mechanical_and_active() {
        let mut p = Epiano::new(48_000);
        for note in 48..80 {
            p.note_on_scoped(note, 127, 16);
        }
        for _ in 0..96_000 {
            let (mut l, mut r) = (0.0, 0.0);
            p.process_frame(&mut l, &mut r);
        }
        let mut count = 0;
        p.voices.for_each_mut(|v| count += usize::from(v.active()));
        assert_eq!(count, 32);
    }
    #[test]
    #[ignore = "writes measurement probes inside the owned worktree"]
    fn measurement_probes() {
        use std::io::Write;
        std::fs::create_dir_all("../../tmp/epiano/probes").unwrap();
        for model in 0..2 {
            for velocity in [20, 60, 100, 127] {
                let mut p = Epiano::new(48_000);
                p.set_parameter("model", model as f64);
                p.note_on_scoped(60, velocity, 0);
                let mut file = std::io::BufWriter::new(
                    std::fs::File::create(format!(
                        "../../tmp/epiano/probes/{model}-{velocity}.f32"
                    ))
                    .unwrap(),
                );
                for _ in 0..480_000 {
                    let (mut l, mut r) = (0.0, 0.0);
                    p.process_frame(&mut l, &mut r);
                    file.write_all(&l.to_le_bytes()).unwrap();
                }
            }
            for note in 48..58 {
                let mut p = Epiano::new(48_000);
                p.set_parameter("model", model as f64);
                p.note_on_scoped(note, 127, 0);
                let mut file = std::io::BufWriter::new(
                    std::fs::File::create(format!(
                        "../../tmp/epiano/probes/key-{model}-{note}.f32"
                    ))
                    .unwrap(),
                );
                for _ in 0..48_000 {
                    let (mut l, mut r) = (0.0, 0.0);
                    p.process_frame(&mut l, &mut r);
                    file.write_all(&l.to_le_bytes()).unwrap();
                }
            }
            for count in [1, 10] {
                let mut p = Epiano::new(48_000);
                p.set_parameter("model", model as f64);
                for note in 48..48 + count {
                    p.note_on_scoped(note, 127, 0);
                }
                let mut peak = 0.0_f32;
                for _ in 0..48_000 {
                    let (mut l, mut r) = (0.0, 0.0);
                    p.process_frame(&mut l, &mut r);
                    peak = peak.max(l.abs()).max(r.abs());
                }
                eprintln!(
                    "epiano model={model} notes={count} peak={peak} dbfs={}",
                    20.0 * peak.log10()
                );
            }
        }
    }
}
