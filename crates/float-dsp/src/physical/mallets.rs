//! Struck bars, tubes and cantilever tines with velocity-dependent contact excitation.
use super::PhysicalModel;
use super::core::ModalBank;
use super::voice::{Voice, VoicePool};
use crate::ParameterMetadata;
use std::f64::consts::{PI, TAU};

/// Stable controls for Float Mallets.
pub const PARAMETERS: &[ParameterMetadata] = &[
    ParameterMetadata {
        id: "model",
        name: "Model",
        unit: "choice",
        min: 0.0,
        max: 4.0,
        default: 0.0,
        description: "Marimba, vibraphone, glockenspiel, tubular bells, kalimba.",
    },
    ParameterMetadata {
        id: "hardness",
        name: "Mallet hardness",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.5,
        description: "Contact stiffness; harder mallets shorten the force pulse.",
    },
    ParameterMetadata {
        id: "strike_position",
        name: "Strike position",
        unit: "",
        min: 0.05,
        max: 0.95,
        default: 0.38,
        description: "Excitation point along the bar or tine.",
    },
    ParameterMetadata {
        id: "decay",
        name: "Decay",
        unit: "",
        min: 0.25,
        max: 2.0,
        default: 1.0,
        description: "Scales material losses and mode lifetimes.",
    },
    ParameterMetadata {
        id: "resonator",
        name: "Resonator tubes",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.6,
        description: "Coupled air-column radiation for marimba and vibraphone.",
    },
    ParameterMetadata {
        id: "motor_rate",
        name: "Motor rate",
        unit: "Hz",
        min: 0.2,
        max: 12.0,
        default: 5.0,
        description: "Vibraphone resonator shutter rotation.",
    },
    ParameterMetadata {
        id: "motor_depth",
        name: "Motor depth",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.2,
        description: "Vibraphone shutter amplitude modulation.",
    },
    ParameterMetadata {
        id: "release",
        name: "Damper release",
        unit: "s",
        min: 0.03,
        max: 1.0,
        default: 0.18,
        description: "Vibraphone damper contact time; other instruments ring naturally.",
    },
    ParameterMetadata {
        id: "stereo_width",
        name: "Stereo width",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.2,
        description: "Keyboard-position stereo spread.",
    },
    ParameterMetadata {
        id: "dynamics",
        name: "Dynamics",
        unit: "",
        min: 0.3,
        max: 2.0,
        default: 1.0,
        description: "Velocity-to-strike-energy exponent.",
    },
    ParameterMetadata {
        id: "tune",
        name: "Tune",
        unit: "cent",
        min: -100.0,
        max: 100.0,
        default: 0.0,
        description: "Master tuning.",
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
// Tuned, undercut bars; free-free metal bars/tubes; clamped-free tongues.
const RATIOS: [[f64; 6]; 5] = [
    [1.0, 4.0, 10.0, 18.0, 28.0, 40.0],
    [1.0, 4.0, 10.0, 18.0, 28.0, 40.0],
    [1.0, 2.76, 5.40, 8.93, 13.34, 18.64],
    // Chime strike pitch is virtual: bending modes 4--6 approximate 2:3:4.
    // Normalize mode four to 2*f_MIDI, not the lowest flexural mode to f_MIDI.
    [
        2.0 / 8.933,
        5.512 / 8.933,
        10.808 / 8.933,
        2.0,
        26.70 / 8.933,
        37.30 / 8.933,
    ],
    [1.0, 6.267, 17.55, 34.39, 56.84, 84.91],
];
struct Bar {
    bank: ModalBank<6>,
    tube: ModalBank<2>,
    rate: f64,
    controls: [f64; 12],
    model: usize,
    frequency: f64,
    velocity: u8,
    bend: f64,
    excitation: bool,
    propagation_left: usize,
    remaining: usize,
    release_left: usize,
    release_gain: f64,
    release_step: f64,
    pan: f64,
    measured: f64,
}
impl Bar {
    fn new(rate: f64) -> Self {
        Self {
            bank: ModalBank::default(),
            tube: ModalBank::default(),
            rate,
            controls: std::array::from_fn(|i| PARAMETERS[i].default),
            model: 0,
            frequency: 440.0,
            velocity: 100,
            bend: 1.0,
            excitation: false,
            propagation_left: 0,
            remaining: 0,
            release_left: 0,
            release_gain: 1.0,
            release_step: 1.0,
            pan: 0.0,
            measured: 0.0,
        }
    }
    fn configure(&mut self, velocity: u8) {
        let v = f64::from(velocity) / 127.0;
        let t60 = [3.5, 9.0, 7.0, 14.0, 3.0][self.model]
            * (261.6256 / self.frequency).powf(0.22)
            * self.controls[3];
        // Gaussian approximation of a Hertz contact force. Its modal projection
        // exp(-omega^2 sigma^2/2) is the analytic convolution, not a post-filter.
        // Hertz contact duration scales as impact speed^(-1/5).
        let sigma = 0.006 / self.frequency * (1.7 - self.controls[1]) * v.max(0.01).powf(-0.2);
        for i in 0..6 {
            let ratio = RATIOS[self.model][i];
            let hz = self.frequency * ratio * self.bend;
            let omega = TAU * hz / self.rate;
            let shape = (PI * self.controls[2] * (i + 1) as f64).sin().abs();
            let contact = (-0.5 * (TAU * hz * sigma).powi(2)).exp();
            let weight = if self.model == 3 {
                [0.16, 0.22, 0.3, 0.8, 0.6, 0.45][i]
            } else {
                [1.0, 0.32, 0.19, 0.12, 0.08, 0.055][i]
            };
            let gain = if hz < self.rate * 0.499 {
                omega.sin() * weight * shape * contact * v.powf(self.controls[9])
            } else {
                0.0
            };
            self.bank
                .set_mode(i, self.rate, hz, t60 / (1.0 + 0.14 * i as f64), gain);
        }
        // A closed cylindrical resonator radiates at f, 3f, ... . Driven by the
        // bar, its finite buildup changes the attack without inventing harmonics.
        for i in 0..2 {
            let hz = self.frequency * self.bend * (1 + i * 2) as f64;
            self.tube.set_mode(
                i,
                self.rate,
                hz,
                0.055,
                (TAU * hz / self.rate).sin() * 0.0015,
            );
        }
        self.remaining = (self.rate * t60 * 2.0) as usize;
    }
    fn retune(&mut self, factor: f64) {
        // Change pole angles only; preserve the vibrating bar's histories.
        self.bend = factor;
        // Reconfiguration is only used for live pitch bend; excitation is not repeated.
        let remaining = self.remaining;
        self.configure(self.velocity);
        self.remaining = remaining;
    }
    fn sample(&mut self) -> f64 {
        if self.remaining == 0 {
            return 0.0;
        }
        if self.propagation_left > 0 {
            self.propagation_left -= 1;
            return 0.0;
        }
        self.remaining -= 1;
        let force = if self.excitation {
            self.excitation = false;
            1.0
        } else {
            0.0
        };
        let bar = self.bank.process(force);
        let tube = if self.model < 2 {
            self.tube.process(bar) * self.controls[4]
        } else {
            0.0
        };
        if self.release_left > 0 {
            self.release_left -= 1;
            self.release_gain *= self.release_step;
            if self.release_left == 0 {
                self.reset();
                return 0.0;
            }
        }
        let out = (bar + tube) * self.release_gain * 0.142;
        self.measured = 0.999 * self.measured + 0.001 * out.abs();
        out
    }
}
impl Voice for Bar {
    fn start(&mut self, note: u8, velocity: u8) {
        self.reset();
        self.model = self.controls[0].round() as usize;
        self.frequency = 440.0
            * 2.0_f64.powf((f64::from(note.min(127)) - 69.0 + self.controls[10] / 100.0) / 12.0);

        self.pan = ((f64::from(note) - 60.0) / 48.0).clamp(-1.0, 1.0);
        self.velocity = velocity;
        self.configure(velocity);
        // A close microphone at the treble end sees ~4 cm additional path
        // per lower key (343 m/s), rather than phase-locking every bar attack.
        self.propagation_left = (self.rate * 0.00012 * f64::from(127 - note.min(127))) as usize;
        self.excitation = true;
    }
    fn release(&mut self) {
        let time = if self.model == 1 {
            self.controls[7]
        } else {
            [3.5, 9.0, 7.0, 14.0, 3.0][self.model] * self.controls[3] * 2.0
        };
        self.release_left = (self.rate * time) as usize;
        self.release_step = if self.model == 1 {
            (-12.0 / (time * self.rate)).exp()
        } else {
            1.0
        };
    }
    fn reset(&mut self) {
        self.bank.reset();
        self.tube.reset();
        self.excitation = false;
        self.propagation_left = 0;
        self.remaining = 0;
        self.release_left = 0;
        self.release_gain = 1.0;
        self.measured = 0.0;
    }
    fn active(&self) -> bool {
        self.remaining > 0
    }
    fn level(&self) -> f64 {
        self.measured
    }
}
/// Twenty-four-voice modal mallet instrument, with scoped pedal damping.
pub struct Mallets {
    voices: VoicePool<Bar, 24>,
    controls: [f64; 12],
    rate: f64,
    bend: u16,
    bend_range: u8,
    modulation: f64,
    pressure: f64,
    phase: f64,
}
impl Mallets {
    /// Constructs the fixed-capacity bar and resonator bank outside the callback.
    pub fn new(sample_rate: u32) -> Self {
        let rate = f64::from(sample_rate.max(1));
        Self {
            voices: VoicePool::new(|| Bar::new(rate)),
            controls: std::array::from_fn(|i| PARAMETERS[i].default),
            rate,
            bend: 8192,
            bend_range: 2,
            modulation: 0.0,
            pressure: 0.0,
            phase: 0.0,
        }
    }
    fn bend_factor(&self) -> f64 {
        2.0_f64.powf((f64::from(self.bend) - 8192.0) / 8192.0 * f64::from(self.bend_range) / 12.0)
    }
}
impl PhysicalModel for Mallets {
    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        let Some(i) = PARAMETERS.iter().position(|p| p.id == id) else {
            return false;
        };
        let p = &PARAMETERS[i];
        self.controls[i] = if i == 0 { value.round() } else { value }.clamp(p.min, p.max);
        true
    }
    fn parameter(&self, id: &str) -> Option<f64> {
        PARAMETERS
            .iter()
            .position(|p| p.id == id)
            .map(|i| self.controls[i])
    }
    fn note_on_scoped(&mut self, n: u8, v: u8, s: u8) {
        let factor = self.bend_factor();
        self.voices.note_on_with(n, v, s, |voice| {
            voice.controls = self.controls;
            voice.bend = factor;
        });
    }
    fn note_off_scoped(&mut self, n: u8, s: u8) {
        self.voices.note_off(n, s);
    }
    fn control_change_scoped(&mut self, c: u8, v: u8, s: u8) {
        match c {
            1 => self.modulation = f64::from(v.min(127)) / 127.0,
            64 => self.voices.sustain(s, v >= 64),
            120 | 123 => self.voices.all_notes_off(s),
            _ => {}
        }
    }
    fn pitch_bend(&mut self, value: u16) {
        self.bend = value.min(16383);
        let factor = self.bend_factor();
        self.voices.for_each_mut(|v| {
            if v.active() {
                v.retune(factor);
            }
        });
    }
    fn set_pitch_bend_range(&mut self, value: u8) {
        self.bend_range = value.min(48);
        self.pitch_bend(self.bend);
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
        self.phase = (self.phase + TAU * self.controls[5] / self.rate) % TAU;
        let shutter = 0.5 + 0.5 * self.phase.cos();
        self.voices.for_each_mut(|v| {
            if !v.active() {
                return;
            }
            let depth = (self.controls[6] + self.modulation * 0.5).min(1.0);
            let motor = if v.model == 1 {
                1.0 - depth * shutter
            } else {
                1.0
            };
            let x = v.sample() * self.controls[11] * motor * (1.0 + 0.08 * self.pressure);
            let pan = v.pan * self.controls[8] * 0.5;
            *left += (x * (1.0 - pan)) as f32;
            *right += (x * (1.0 + pan)) as f32;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn render(model: usize, note: u8, velocity: u8, seconds: f64) -> Vec<f32> {
        let mut p = Mallets::new(48000);
        p.set_parameter("model", model as f64);
        p.note_on_scoped(note, velocity, 0);
        (0..(seconds * 48000.0) as usize)
            .map(|_| {
                let (mut l, mut r) = (0.0, 0.0);
                p.process_frame(&mut l, &mut r);
                l
            })
            .collect()
    }
    #[test]
    fn chord_measurements() {
        for model in 0..5 {
            for count in [1, 10] {
                let mut p = Mallets::new(48000);
                p.set_parameter("model", model as f64);
                p.control_change_scoped(1, 127, 0);
                p.channel_pressure(127);
                for n in 48..48 + count {
                    p.note_on_scoped(n, 127, 0);
                }
                let mut peak = 0.0_f32;
                for _ in 0..48000 {
                    let (mut l, mut r) = (0.0, 0.0);
                    p.process_frame(&mut l, &mut r);
                    peak = peak.max(l.abs()).max(r.abs());
                }
                eprintln!("LEVEL model={model} count={count} peak={peak}");
            }
        }
    }
    #[test]
    fn every_control_roundtrips_and_changes_audio() {
        for parameter in PARAMETERS {
            let model = if matches!(parameter.id, "motor_rate" | "motor_depth" | "release") {
                1
            } else {
                0
            };
            let render_control = |value: f64| {
                let mut p = Mallets::new(48000);
                p.set_parameter("model", model as f64);
                assert!(p.set_parameter(parameter.id, value));
                assert_eq!(p.parameter(parameter.id), Some(value));
                p.note_on_scoped(48, 100, 16);
                (0..48000)
                    .map(|i| {
                        if i == 12000 {
                            p.note_off_scoped(48, 16);
                        }
                        let (mut l, mut r) = (0.0, 0.0);
                        p.process_frame(&mut l, &mut r);
                        (l, r)
                    })
                    .collect::<Vec<_>>()
            };
            let a = render_control(parameter.min);
            // The mirrored ends of a symmetric bar have identical modal
            // magnitudes; compare a non-mirrored interior strike instead.
            let b = render_control(if parameter.id == "strike_position" {
                0.62
            } else {
                parameter.max
            });
            let delta = a
                .iter()
                .zip(&b)
                .map(|(a, b)| f64::from((a.0 - b.0).abs() + (a.1 - b.1).abs()))
                .sum::<f64>();
            assert!(delta > 0.00001, "inaudible control {}", parameter.id);
        }
    }
    #[test]
    fn full_polyphony_remains_active_and_bend_does_not_restart_a_tail() {
        let mut p = Mallets::new(48000);
        for model in 0..5 {
            p.reset();
            p.set_parameter("model", model as f64);
            for note in 48..72 {
                p.note_on_scoped(note, 127, 16);
            }
            for _ in 0..96000 {
                let (mut l, mut r) = (0.0, 0.0);
                p.process_frame(&mut l, &mut r);
            }
            let mut count = 0;
            p.voices.for_each_mut(|v| {
                if v.active() {
                    count += 1;
                }
            });
            assert_eq!(count, 24);
            p.voices.for_each_mut(|v| {
                let remaining = v.remaining;
                v.retune(1.01);
                assert_eq!(remaining, v.remaining);
            });
        }
    }
    #[test]
    fn write_analysis_probes() {
        let Ok(out) = std::env::var("FLOAT_MALLETS_PROBE_OUT") else {
            return;
        };
        std::fs::create_dir_all(&out).unwrap();
        for model in 0..5 {
            for velocity in [20, 60, 100, 127] {
                let x = render(model, 60, velocity, 6.0);
                let bytes: Vec<u8> = x.iter().flat_map(|s| s.to_le_bytes()).collect();
                std::fs::write(format!("{out}/{model}-{velocity}.f32"), bytes).unwrap();
            }
        }
    }
}
