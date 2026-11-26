//! Modal piano: a felt hammer strikes a stiff, multi-string modal string whose
//! partials radiate through a measured-style stereo soundboard response.
//!
//! Every partial of the note is a damped complex resonator ([`ModeBank`]), so
//! inharmonic tuning and per-partial decay are exact at every sample rate and
//! nothing above the Nyquist frequency is ever generated. Unison strings and
//! the second polarisation appear as extra, slightly detuned slow-decaying
//! modes: together with the fast "prompt" mode they give the two-stage decay
//! and the slow beating of a real unison. The hammer is a nonlinear,
//! hysteretic felt spring (Hunt–Crossley power law) integrated against the
//! displacement of the modal string at the strike point, so contact time,
//! spectrum and re-contact in the bass follow velocity instead of a table.
//! The hammer force also drives the per-scope soundboard knock modes; the
//! bridge signal drives open-string and duplex resonators.
//!
//! Decay rates, inharmonicity and the radiated spectrum tilt were fitted to
//! the University of Iowa MIS Steinway recordings (pp/mf/ff, 16 keys).
use super::PhysicalModel;
use super::core::{ChordShare, ChordTable};
use super::modal::{Mode, ModeBank, hash01, interpolate};
use super::voice::{Voice, VoicePool};
use crate::ParameterMetadata;
use std::f64::consts::{PI, TAU};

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

const P_MODEL: usize = 0;
const P_HARDNESS: usize = 1;
const P_BRIGHT: usize = 2;
const P_DETUNE: usize = 3;
const P_SYMPATHETIC: usize = 4;
const P_SIZE: usize = 5;
const P_WIDTH: usize = 6;
const P_DYNAMICS: usize = 7;
const P_RELEASE: usize = 8;
const P_NOISE: usize = 9;
const P_TUNE: usize = 10;
const P_LEVEL: usize = 11;

const VOICES: usize = 48;
/// Mode capacity of one voice.
const VOICE_MODES: usize = 176;
/// Inclusive range of the modelled acoustic keyboard; MIDI outside still plays.
pub(super) const NOTE_RANGE: [u8; 2] = [21, 108];

/// Highest transverse partials modelled per note.
const MAX_PARTIALS: usize = 132;
/// Partials that receive unison/polarisation aftersound modes.
const AFTERSOUND_PARTIALS: usize = 24;
/// Partials are not generated above this frequency at any sample rate.
const TOP_HZ: f64 = 16_000.0;
/// A voice below this output level is switched off.
const SILENCE: f32 = 1.0e-8;
/// The soundboard resonators of a scope fall asleep below this level.
const BOARD_SILENCE: f32 = 2.0e-7;
/// Nepers per decibel.
const NEPER: f64 = 0.115_129_254_649_702_3;
/// Converts modal string velocity times impedance to output level.
const OUTPUT: f64 = 0.0125;

/// log10 of the inharmonicity coefficient B fitted to the Iowa MIS Steinway
/// (`Piano.{ff,mf}.*.aiff`, tools/piano/out/ref_fit2.txt), by MIDI note: the
/// mean of the ff and mf fits. At Gb6 and C7 the ff fits (9.9e-4, 1.5e-2)
/// disagree with their neighbours and the mf fits are used. C8 continues the
/// octave ratio of the treble; the single C8 fit (5.9e-2) is not used.
const INHARMONICITY: [(f64, f64); 15] = [
    (21.0, -3.5686),
    (24.0, -3.5935),
    (30.0, -3.9393),
    (36.0, -3.9031),
    (42.0, -3.8539),
    (48.0, -3.9208),
    (54.0, -3.7212),
    (60.0, -3.4815),
    (66.0, -3.2291),
    (72.0, -2.9788),
    (78.0, -2.7959),
    (84.0, -2.5768),
    (90.0, -2.3665),
    (96.0, -2.0),
    (108.0, -1.5272),
];
/// Inharmonicity coefficient B of a key. No upright was measured: its shorter
/// strings are taken to be 2.2 times stiffer at A0, falling to 1.15 times from
/// C3 upwards.
pub fn inharmonicity(note: u8, upright: bool) -> f64 {
    let m = f64::from(note);
    let mut log = INHARMONICITY[INHARMONICITY.len() - 1].1;
    if m <= INHARMONICITY[0].0 {
        log = INHARMONICITY[0].1;
    } else {
        for pair in INHARMONICITY.windows(2) {
            if m <= pair[1].0 {
                let t = (m - pair[0].0) / (pair[1].0 - pair[0].0);
                log = pair[0].1 + t * (pair[1].1 - pair[0].1);
                break;
            }
        }
    }
    let b = 10.0_f64.powf(log);
    if upright {
        b * (2.2 - 1.05 * ((m - 21.0) / 27.0).clamp(0.0, 1.0))
    } else {
        b
    }
}
/// Frequency of transverse partial `n` (1-based) of an equal-tempered key.
pub fn partial_frequency(note: u8, n: usize, upright: bool) -> f64 {
    let n = n as f64;
    440.0
        * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0)
        * n
        * (1.0 + inharmonicity(note, upright) * n * n).sqrt()
}

// Anchors by MIDI note: total string mass (kg), hammer mass (kg), log10 felt
// stiffness, felt exponent, strike position. Derived from Chaigne & Askenfelt
// (1994) C2/C4/C7 data, extended to the ends of the keyboard.
const STRING_MASS: [(f64, f64); 5] = [
    (21.0, -0.52),
    (36.0, -1.155),
    (60.0, -1.93),
    (96.0, -2.85),
    (108.0, -3.1),
];
const HAMMER_MASS: [(f64, f64); 5] = [
    (21.0, -1.98),
    (36.0, -2.31),
    (60.0, -2.53),
    (96.0, -2.66),
    (108.0, -2.70),
];
const FELT_STIFFNESS: [(f64, f64); 5] = [
    (21.0, 8.9),
    (36.0, 9.2),
    (60.0, 9.65),
    (72.0, 9.9),
    (96.0, 10.5),
];
const FELT_EXPONENT: [(f64, f64); 4] = [(21.0, 2.2), (36.0, 2.3), (60.0, 2.5), (96.0, 2.5)];
const STRIKE: [(f64, f64); 4] = [(21.0, 0.12), (60.0, 0.12), (96.0, 0.0625), (108.0, 0.05)];
// Prompt-to-aftersound level (dB) of the fundamental and of partial five and above.
const AFTER_LOW: [(f64, f64); 4] = [(24.0, -10.0), (48.0, -20.0), (72.0, -17.0), (96.0, -15.0)];
const AFTER_HIGH: [(f64, f64); 4] = [(24.0, -11.0), (48.0, -12.0), (72.0, -14.0), (96.0, -14.0)];
// Loudness trim (dB) by key so ff peaks follow the reference instrument.
const KEY_TRIM: [(f64, f64); 6] = [
    (21.0, -9.0),
    (36.0, -7.0),
    (48.0, -5.0),
    (60.0, -5.0),
    (84.0, -2.0),
    (108.0, 3.0),
];

/// Decay of the prompt (in-phase) part of partial `n` in dB/s.
fn prompt_rate(m: f64, n: f64, hz: f64, upright: bool) -> f64 {
    let top = ((m - 96.0) / 12.0).max(0.0);
    let base = 3.0 + 0.33 * (m - 21.0).max(0.0) + 90.0 * top * top;
    let khz = hz / 1000.0;
    let rate = base * (1.0 + 0.18 * (n - 1.0)) + 1.5 * khz * khz;
    rate.min(150.0 + base) * if upright { 1.25 } else { 1.0 }
}
/// Decay of the aftersound (out-of-phase / second polarisation) in dB/s.
fn late_rate(m: f64, n: f64, upright: bool) -> f64 {
    let rate = 0.3 * 2.0_f64.powf((m - 24.0) / 13.5) * (1.0 + 0.6 * (n - 1.0));
    rate.clamp(0.4, 90.0) * if upright { 1.3 } else { 1.0 }
}

/// Formant-like soundboard ripple (dB), fixed in frequency so neighbouring keys share it.
fn ripple_db(hz: f64, size: f64, upright: bool, channel: u32) -> f64 {
    let u = (hz * size / 100.0).log2();
    let model = if upright { 40 } else { 0 };
    let phase = |k: u32| TAU * hash01(model + channel * 8 + k, 77);
    3.4 * (TAU * u * 2.9 + phase(0)).sin()
        + 2.4 * (TAU * u * 7.1 + phase(1)).sin()
        + 1.6 * (TAU * u * 17.3 + phase(2)).sin()
}
/// Voicing: a technician evens out key-to-key loudness, so the board ripple
/// colours each note without making one key louder than its neighbour.
fn voicing(f0: f64, b: f64, size: f64, upright: bool) -> f64 {
    let mean = (1..=6)
        .map(|n| {
            let n = f64::from(n);
            let hz = f0 * n * (1.0 + b * n * n).sqrt();
            0.5 * (ripple_db(hz, size, upright, 0) + ripple_db(hz, size, upright, 1))
        })
        .sum::<f64>()
        / 6.0;
    10.0_f64.powf(-mean.clamp(-6.0, 6.0) / 20.0)
}
/// Stereo soundboard response sampled at one partial frequency.
struct Radiation {
    left: (f64, f64),
    right: (f64, f64),
}
fn radiation(hz: f64, params: &[f64; 12], key: f64, seed: u32, spread: f64) -> Radiation {
    let upright = params[P_MODEL] > 0.5;
    let size = params[P_SIZE];
    // Fourth-order roll-off below the lowest efficiently radiating board modes.
    let corner = if upright { 115.0 } else { 85.0 } / size;
    let x = (hz / corner).powi(4);
    let low = x / (1.0 + x);
    // Bridge mobility and radiation fall above the board's coincidence region.
    let knee = if upright { 1900.0 } else { 2600.0 };
    let high = 1.0 / ((1.0 + (hz / knee).powi(2)).sqrt() * (1.0 + (hz / 4500.0).powi(2)));
    let lid = (1.0 + (hz / 700.0).powi(2)).powf(0.6 * (params[P_BRIGHT] - 0.65));
    let boxy = if upright {
        1.0 + 0.9 / (1.0 + ((hz - 420.0) / 260.0).powi(2))
    } else {
        1.0
    };
    let ripple = |channel: u32| ripple_db(hz, size, upright, channel);
    let gain = OUTPUT * low * high * lid * boxy;
    let width = params[P_WIDTH] / 0.65;
    let pan = (0.30 * key * width).clamp(-0.6, 0.6);
    let common = 0.5 * (ripple(0) + ripple(1));
    let side = 0.5 * (ripple(0) - ripple(1)) * width.min(1.4);
    // The board is dispersive: every partial arrives with its own phase, and
    // the two pickup positions differ by a width-dependent amount.
    let phase = TAU * hash01(seed, 1);
    let rho = PI * (0.5 * width).min(0.85) * spread * (2.0 * hash01(seed, 2) - 1.0);
    Radiation {
        left: (
            gain * (1.0 - pan) * 10.0_f64.powf((common + side) / 20.0),
            phase + 0.5 * rho,
        ),
        right: (
            gain * (1.0 + pan) * 10.0_f64.powf((common - side) / 20.0),
            phase - 0.5 * rho,
        ),
    }
}

/// Time constant, in seconds, of the fade that carries a stolen voice's last
/// output to zero.
const STEAL_FADE: f64 = 0.002;

struct PianoVoice {
    bank: ModeBank,
    rate: f64,
    params: [f64; 12],
    note: u8,
    live: bool,
    released: bool,
    soft: bool,
    bend: f64,
    base_bend: f64,
    // Hammer state in SI units.
    hammer_left: usize,
    hammer_x: f64,
    hammer_v: f64,
    hammer_mass: f64,
    felt_k: f64,
    felt_p: f64,
    compression: f64,
    string_x: f64,
    peak_force: f64,
    touched: bool,
    longitudinal: Option<(usize, f64)>,
    knock: f64,
    countdown: u32,
    /// Last output, and what is left of it after the voice was taken for a
    /// new note: a stolen voice fades over a few milliseconds instead of
    /// stepping to zero.
    last: (f32, f32),
    steal: (f32, f32),
    chord: ChordShare,
    steal_decay: f32,
}
impl PianoVoice {
    fn new(rate: f64) -> Self {
        Self {
            bank: ModeBank::new(VOICE_MODES),
            rate,
            params: std::array::from_fn(|i| PARAMETERS[i].default),
            note: 0,
            live: false,
            released: false,
            soft: false,
            bend: 1.0,
            base_bend: 1.0,
            hammer_left: 0,
            hammer_x: 0.0,
            hammer_v: 0.0,
            hammer_mass: 1.0,
            felt_k: 0.0,
            felt_p: 2.5,
            compression: 0.0,
            string_x: 0.0,
            peak_force: 0.0,
            touched: false,
            longitudinal: None,
            knock: 0.0,
            countdown: 0,
            last: (0.0, 0.0),
            steal: (0.0, 0.0),
            chord: ChordShare::NONE,
            steal_decay: (-1.0 / (STEAL_FADE * rate)).exp() as f32,
        }
    }
    /// Returns left, right and the hammer force scaled for the soundboard knock.
    #[inline]
    fn sample(&mut self) -> (f32, f32, f32) {
        if !self.live {
            return (0.0, 0.0, 0.0);
        }
        let mut knock = 0.0;
        let (mut left, mut right) = if self.hammer_left > 0 {
            self.hammer_left -= 1;
            let dt = 1.0 / self.rate;
            let compression = (self.hammer_x - self.string_x).clamp(-1.0, 0.004);
            let mut force = 0.0;
            if compression > 0.0 {
                // Hunt–Crossley felt: stiffer while loading than while unloading.
                let speed = (compression - self.compression) * self.rate;
                force = self.felt_k
                    * compression.powf(self.felt_p)
                    * (1.0 + 0.12 * speed).clamp(0.3, 1.8);
                self.touched = true;
                self.peak_force = self.peak_force.max(force);
            } else if self.touched && self.hammer_v < 0.0 && compression < -2.0e-4 {
                self.hammer_left = 0;
            }
            self.compression = compression;
            self.hammer_v -= force / self.hammer_mass * dt;
            self.hammer_x += self.hammer_v * dt;
            let frame = self.bank.step(force as f32);
            self.string_x = f64::from(frame.tap_a);
            knock = (force * self.knock) as f32;
            if self.hammer_left == 0
                && let Some((index, scale)) = self.longitudinal.take()
            {
                // Longitudinal string motion grows with the square of the
                // transverse amplitude, so it only speaks in loud playing.
                let kick = scale * self.peak_force * self.peak_force;
                self.bank.kick(index, kick);
                self.bank.kick(index + 1, 0.6 * kick);
            }
            (frame.left, frame.right)
        } else {
            self.bank.step_free()
        };
        self.countdown += 1;
        if self.countdown >= 64 {
            self.countdown = 0;
            self.chord.track(f64::from(self.bank.level()).sqrt());
            if self.bank.trim(SILENCE) == 0 && self.hammer_left == 0 && self.steal == (0.0, 0.0) {
                self.live = false;
            }
        }
        let share = self.chord.gain() as f32;
        left *= share;
        right *= share;
        knock *= share;
        if self.steal.0 != 0.0 || self.steal.1 != 0.0 {
            left += self.steal.0;
            right += self.steal.1;
            self.steal.0 *= self.steal_decay;
            self.steal.1 *= self.steal_decay;
            if self.steal.0.abs() + self.steal.1.abs() < 1.0e-9 {
                self.steal = (0.0, 0.0);
            }
        }
        self.last = if self.live { (left, right) } else { (0.0, 0.0) };
        (left, right, knock)
    }
    /// Lets a damper (or a new strike of the same key) absorb the vibration.
    fn damp(&mut self, seconds: f64) {
        let lanes = self.bank.len();
        for index in 0..lanes {
            // Felt seats unevenly: every partial is caught at a slightly different speed.
            let t60 = seconds * (0.6 + 0.8 * hash01(index as u32, u32::from(self.note)));
            self.bank
                .damp(index, (-6.907_755 / (t60 * self.rate)).exp());
        }
    }
    fn set_bend(&mut self, bend: f64) {
        self.bend = bend;
        if self.live {
            self.bank.retune(bend / self.base_bend);
        }
    }
}
impl Voice for PianoVoice {
    fn start(&mut self, note: u8, velocity: u8) {
        let carried = self.last;
        self.reset();
        self.steal = carried;
        self.note = note;
        let params = self.params;
        let upright = params[P_MODEL] > 0.5;
        self.chord.begin(
            &CHORD_COST[usize::from(upright)],
            f64::from(note),
            f64::from(velocity.clamp(1, 127)) / 127.0,
        );
        let [low, high] = NOTE_RANGE;
        let m = f64::from(note).clamp(f64::from(low), f64::from(high));
        let key = (m - 64.5) / 43.5;
        let tune = 2.0_f64.powf(params[P_TUNE] / 1200.0) * self.bend;
        self.base_bend = self.bend;
        let f0 = 440.0 * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0) * tune;
        let b = inharmonicity(m as u8, upright);
        let strings = if note < 31 {
            1
        } else if note < 46 {
            2
        } else {
            3
        };
        let string_mass =
            10.0_f64.powf(interpolate(&STRING_MASS, m)) * if upright { 0.8 } else { 1.0 };
        self.hammer_mass =
            10.0_f64.powf(interpolate(&HAMMER_MASS, m)) * if upright { 0.9 } else { 1.0 };
        let soft = if self.soft { 0.45 } else { 1.0 };
        self.felt_k = 10.0_f64.powf(interpolate(&FELT_STIFFNESS, m))
            * 2.0_f64.powf((params[P_HARDNESS] - 0.5) * 4.0)
            * if upright { 1.8 } else { 1.0 }
            * soft;
        self.felt_p = interpolate(&FELT_EXPONENT, m);
        let beta = interpolate(&STRIKE, m) * if upright { 0.9 } else { 1.0 };
        let touch = (f64::from(velocity.min(127)) / 127.0).powf(params[P_DYNAMICS]);
        self.hammer_v = (0.25 + 5.25 * touch.powf(1.7)) * if self.soft { 0.85 } else { 1.0 };
        self.hammer_x = 0.0;
        self.hammer_left =
            (self.rate * (0.03 * 2.0_f64.powf(-(m - 21.0) / 30.0)).clamp(0.004, 0.03)) as usize;
        let impedance = 2.0 * f0 / tune * string_mass;
        let trim = 10.0_f64.powf(interpolate(&KEY_TRIM, m) / 20.0)
            * voicing(f0 / tune, b, params[P_SIZE], upright)
            * if upright { 1.03 } else { 1.0 };
        self.knock = (0.4 + 4.0 * params[P_NOISE])
            * 10.0_f64.powf((-30.0 + 0.36 * (m - 21.0)) / 20.0)
            * if upright { 1.5 } else { 1.0 }
            * trim;
        let dt = 1.0 / self.rate;
        let detune = params[P_DETUNE] * 5.776e-4;
        let after_low = interpolate(&AFTER_LOW, m);
        let after_high = interpolate(&AFTER_HIGH, m);
        let mut index = 0;
        let seed = u32::from(note) * 131 + if upright { 7919 } else { 0 };
        for partial in 1..=MAX_PARTIALS {
            let n = partial as f64;
            let ratio = n * (1.0 + b * n * n).sqrt();
            let hz = f0 * ratio;
            // The audible partial set is the same at every sample rate.
            if hz / tune > TOP_HZ || index + 3 > VOICE_MODES - 2 {
                break;
            }
            let omega = TAU * hz * dt;
            // The felt touches a finite length of string, which smooths the
            // excitation of partials whose wavelength approaches that width.
            let width = n * PI * (0.0045 * 2.0_f64.powf((m - 21.0) / 24.0)).min(0.07);
            let shape = (n * PI * beta).sin() * width.sin() / width;
            let drive = dt * 2.0 / string_mass * shape;
            let tap = shape / (TAU * hz);
            let prompt = prompt_rate(m, n, hz / tune, upright);
            let out = radiation(hz / tune, &params, key, seed + partial as u32 * 3, 1.0);
            let scale = impedance * trim;
            self.bank.set(
                index,
                Mode {
                    omega,
                    decay: prompt
                        * NEPER
                        * dt
                        * if partial > AFTERSOUND_PARTIALS {
                            0.55
                        } else {
                            1.0
                        },
                    drive,
                    left: (out.left.0 * scale, out.left.1),
                    right: (out.right.0 * scale, out.right.1),
                    tap_a: tap,
                    tap_b: 0.0,
                },
            );
            index += 1;
            if partial <= AFTERSOUND_PARTIALS {
                let extra = if strings == 3 { 2 } else { 1 };
                let blend = ((n - 1.0) / 4.0).min(1.0);
                let level = 10.0_f64.powf((after_low + (after_high - after_low) * blend) / 20.0)
                    / (extra as f64).sqrt();
                for string in 0..extra {
                    let id = seed + partial as u32 * 3 + 1 + string;
                    let sign = if string == 0 { 1.0 } else { -1.0 };
                    let cents = sign * detune * (0.55 + 0.9 * hash01(id, 5));
                    let late = late_rate(m, n, upright) * (0.8 + 0.4 * hash01(id, 6));
                    let out = radiation(hz / tune, &params, key, id, 1.6);
                    self.bank.set(
                        index,
                        Mode {
                            omega: omega * (1.0 + cents),
                            decay: late.min(prompt) * NEPER * dt,
                            drive: drive * level,
                            left: (out.left.0 * scale, out.left.1),
                            right: (out.right.0 * scale, out.right.1),
                            tap_a: tap,
                            tap_b: 0.0,
                        },
                    );
                    index += 1;
                }
            }
        }
        self.longitudinal = None;
        if note < 58 && index + 2 <= VOICE_MODES {
            // Two lowest longitudinal modes: inharmonic to the transverse series.
            let ratio = 13.3 + 4.0 * hash01(seed, 9);
            for (k, multiple) in [1.0, 2.03].into_iter().enumerate() {
                let hz = f0 * ratio * multiple;
                let out = radiation(hz / tune, &params, key, seed + 900 + k as u32, 1.0);
                self.bank.set(
                    index + k,
                    Mode {
                        omega: TAU * hz * dt,
                        decay: (9.0 + 0.004 * hz) * NEPER * dt,
                        drive: 0.0,
                        left: (out.left.0, 0.0),
                        right: (out.right.0, 0.0),
                        tap_a: 0.0,
                        tap_b: 0.0,
                    },
                );
            }
            self.longitudinal = Some((index, 2.2e-4 * trim / (1.0 + ((m - 21.0) / 16.0).powi(2))));
            index += 2;
        }
        self.bank.set_len(index);
        self.live = true;
    }
    fn release(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        // The top one and a half octaves have no dampers.
        if self.note >= 90 {
            return;
        }
        let bass = (60.0 - f64::from(self.note)).max(0.0) / 39.0;
        let treble = (f64::from(self.note) - 60.0).max(0.0) / 30.0;
        self.damp((0.09 + 0.14 * self.params[P_RELEASE] + 0.22 * bass - 0.04 * treble).max(0.04));
    }
    fn reset(&mut self) {
        self.bank.clear();
        self.live = false;
        self.released = false;
        self.hammer_left = 0;
        self.compression = 0.0;
        self.string_x = 0.0;
        self.peak_force = 0.0;
        self.touched = false;
        self.longitudinal = None;
        self.countdown = 0;
        self.last = (0.0, 0.0);
        self.steal = (0.0, 0.0);
    }
    fn active(&self) -> bool {
        self.live
    }
    fn level(&self) -> f64 {
        f64::from(self.bank.level())
    }
    fn chord_level(&self) -> f64 {
        // The bank reports a squared magnitude.
        f64::from(self.bank.level()).sqrt()
    }
    fn chord(&mut self) -> Option<&mut ChordShare> {
        Some(&mut self.chord)
    }
}

/// Chord budget tables, one per model.
/// Source: tools/chord/calibrate.py on the raw chord peaks in
/// reports/gates/boundsfix-chord-RED-models-at-27dc2a35.log (ten notes) and
/// boundsfix-chord-raw-subsets-at-27dc2a35.log (one to eight notes), target 0.94.
/// The grand's costs at C5 and C6 were then raised by 8 %: with the measured
/// inharmonicity table the C5 cluster reached 1.002 at 44.1 kHz.
const CHORD_COST: [ChordTable; 2] = [
    ChordTable {
        exponent: 2.0,
        cost: [
            0.2961, 0.2146, 0.5002, 0.3424, 0.3077, 0.8240, 0.5431, 0.5431,
        ],
    },
    ChordTable {
        exponent: 2.0,
        cost: [
            0.3040, 0.2791, 0.3892, 0.5421, 0.5385, 0.7689, 0.4518, 0.4518,
        ],
    },
];

const KNOCK_MODES: usize = 48;
const OPEN_MODES: usize = 96;
const DUPLEX_MODES: usize = 24;

/// Per-scope soundboard knock, open-string and duplex resonators.
struct Board {
    knock: ModeBank,
    open: ModeBank,
    duplex: ModeBank,
    awake: bool,
    pedal: bool,
    impulse: f32,
    countdown: u32,
}
impl Board {
    fn new(rate: f64, params: &[f64; 12]) -> Self {
        let mut board = Self {
            knock: ModeBank::new(KNOCK_MODES),
            open: ModeBank::new(OPEN_MODES),
            duplex: ModeBank::new(DUPLEX_MODES),
            awake: false,
            pedal: false,
            impulse: 0.0,
            countdown: 0,
        };
        board.configure(rate, params);
        board
    }
    fn configure(&mut self, rate: f64, params: &[f64; 12]) {
        let upright = params[P_MODEL] > 0.5;
        let size = params[P_SIZE];
        let dt = 1.0 / rate;
        let width = (params[P_WIDTH] / 0.65).min(1.5);
        let seed = if upright { 500 } else { 0 };
        for i in 0..KNOCK_MODES {
            let id = seed + i as u32;
            let hz = (if upright { 78.0 } else { 62.0 }) / size
                * ((i + 1) as f64).powf(1.02)
                * (0.88 + 0.24 * hash01(id, 11));
            let t60 = (0.32 / (1.0 + hz / 350.0) + 0.035) * if upright { 0.8 } else { 1.0 };
            let gain = (0.6 + 0.8 * hash01(id, 12)) / (1.0 + (hz / 900.0).powi(2)).sqrt();
            let spread = PI * 0.5 * width;
            self.knock.set(
                i,
                Mode {
                    omega: TAU * hz * dt,
                    decay: 6.907_755 / (t60 * rate),
                    // Impulse-invariant: a force impulse in N·ms excites the same level at any rate.
                    drive: 1000.0 * dt,
                    left: (gain, spread * (2.0 * hash01(id, 13) - 1.0)),
                    right: (gain, spread * (2.0 * hash01(id, 14) - 1.0)),
                    tap_a: 0.0,
                    tap_b: 0.0,
                },
            );
        }
        self.knock.set_len(KNOCK_MODES);
        for i in 0..DUPLEX_MODES {
            // Undamped top strings and duplex segments.
            let note = 90 + (i as u8 % 19);
            let hz = partial_frequency(note, 1, upright) * if i < 19 { 1.0 } else { 2.76 };
            let id = seed + 100 + i as u32;
            self.duplex.set(
                i,
                Mode {
                    omega: TAU * hz * dt,
                    decay: 6.907_755 / ((0.5 + 0.7 * hash01(id, 15)) * rate),
                    drive: 1000.0 * dt,
                    left: (1.0, PI * hash01(id, 16)),
                    right: (1.0, PI * hash01(id, 17)),
                    tap_a: 0.0,
                    tap_b: 0.0,
                },
            );
        }
        self.duplex.set_len(DUPLEX_MODES);
        self.configure_open(rate, upright);
    }
    fn configure_open(&mut self, rate: f64, upright: bool) {
        let dt = 1.0 / rate;
        for i in 0..OPEN_MODES {
            let (note, partial) = if i < 69 {
                (21 + i as u8, 1)
            } else {
                (21 + (i - 69) as u8, 2)
            };
            let hz = partial_frequency(note, partial, upright);
            let id = 300 + i as u32;
            let m = f64::from(note);
            let sustain = (12.0 * 2.0_f64.powf(-(m - 21.0) / 24.0)).clamp(1.5, 12.0);
            let t60 = if self.pedal { sustain } else { 0.22 };
            let gain = (0.5 + hash01(id, 18)) / partial as f64;
            self.open.set(
                i,
                Mode {
                    omega: TAU * hz * dt,
                    decay: 6.907_755 / (t60 * rate),
                    drive: 1000.0 * dt,
                    left: (gain, TAU * hash01(id, 19)),
                    right: (gain, TAU * hash01(id, 20)),
                    tap_a: 0.0,
                    tap_b: 0.0,
                },
            );
        }
        self.open.set_len(OPEN_MODES);
    }
    /// Queues a mechanical impulse (N·ms) into the knock modes.
    fn thump(&mut self, amount: f64, rate: f64) {
        self.impulse += (amount * rate / 1000.0) as f32;
        self.awake = true;
    }
    fn set_pedal(&mut self, down: bool, rate: f64, params: &[f64; 12]) {
        if self.pedal == down {
            return;
        }
        self.pedal = down;
        self.configure_open(rate, params[P_MODEL] > 0.5);
        let noise = params[P_NOISE];
        if down {
            // Dampers leaving the strings pluck every one of them a little.
            for i in 0..OPEN_MODES {
                self.open
                    .kick(i, noise * 0.012 * (hash01(i as u32, 21) - 0.5));
            }
        }
        self.thump(noise * if down { 9.0 } else { 14.0 }, rate);
    }
    fn reset(&mut self) {
        self.knock.silence();
        self.open.silence();
        self.duplex.silence();
        self.awake = false;
        self.impulse = 0.0;
        self.countdown = 0;
    }
    #[inline]
    fn process(&mut self, force: f32, bridge: f32, sympathetic: f32, busy: bool) -> (f32, f32) {
        let knock = self.knock.step(force + self.impulse);
        self.impulse = 0.0;
        let duplex = self.duplex.step(bridge * 0.05);
        let open = self.open.step(if self.pedal { bridge } else { 0.0 });
        self.countdown += 1;
        if self.countdown >= 256 {
            self.countdown = 0;
            if !busy
                && self.knock.level() < BOARD_SILENCE
                && self.open.level() * sympathetic < BOARD_SILENCE
                && self.duplex.level() * sympathetic < BOARD_SILENCE
            {
                self.reset();
            }
        }
        (
            knock.left * KNOCK_OUT + (open.left + duplex.left) * sympathetic,
            knock.right * KNOCK_OUT + (open.right + duplex.right) * sympathetic,
        )
    }
}
/// Output gain of the knock modes per N·ms of hammer impulse.
const KNOCK_OUT: f32 = 2.0e-4;
/// Gain of the open strings at full sympathetic resonance.
const SYMPATHETIC_OUT: f64 = 0.005;

/// Forty-eight-voice acoustic piano with scoped soundboard and sustain resonance.
pub struct Piano {
    voices: VoicePool<PianoVoice, VOICES>,
    boards: Vec<Board>,
    params: [f64; 12],
    rate: f64,
    pedal: u32,
    soft: u32,
    bend: f64,
    bend_range: u8,
    modulation: f64,
    pressure: f64,
}
impl Piano {
    /// Allocates every resonator bank outside the audio callback.
    pub fn new(sample_rate: u32) -> Self {
        let rate = f64::from(sample_rate.max(1));
        let params: [f64; 12] = std::array::from_fn(|i| PARAMETERS[i].default);
        Self {
            voices: VoicePool::new(|| PianoVoice::new(rate)),
            boards: (0..32).map(|_| Board::new(rate, &params)).collect(),
            params,
            rate,
            pedal: 0,
            soft: 0,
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
        let mut value = value.clamp(PARAMETERS[i].min, PARAMETERS[i].max);
        if i == P_MODEL {
            value = value.round();
        }
        if self.params[i] == value {
            return true;
        }
        self.params[i] = value;
        if matches!(i, P_MODEL | P_SIZE | P_WIDTH) {
            for board in &mut self.boards {
                board.configure(self.rate, &self.params);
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
        if s > 31 {
            return;
        }
        if v > 0 {
            // A new strike of a ringing key takes over its strings.
            self.voices.for_each_scoped_mut(|scope, voice| {
                if scope == s && voice.note == n {
                    voice.damp(0.35);
                }
            });
            self.boards[s as usize].awake = true;
        }
        let soft = self.soft & (1 << s) != 0;
        self.voices.note_on_with(n, v, s, |voice| {
            voice.params = self.params;
            voice.bend = self.bend;
            voice.soft = soft;
        });
    }
    fn note_off_scoped(&mut self, n: u8, s: u8) {
        if s > 31 {
            return;
        }
        let mut sounding = false;
        self.voices.for_each_scoped_mut(|scope, voice| {
            sounding |= scope == s && voice.note == n && !voice.released;
        });
        self.voices.note_off(n, s);
        if sounding {
            // Key return and damper felt landing on the strings.
            let weight = 1.0 + (60.0 - f64::from(n)).max(0.0) / 30.0;
            self.boards[s as usize].thump(self.params[P_NOISE] * 5.0 * weight, self.rate);
        }
    }
    fn control_change_scoped(&mut self, c: u8, v: u8, s: u8) {
        if s >= 32 {
            return;
        }
        match c {
            1 => self.modulation = f64::from(v.min(127)) / 127.0,
            64 => {
                let down = v >= 64;
                self.boards[s as usize].set_pedal(down, self.rate, &self.params);
                self.voices.sustain(s, down);
                if down {
                    self.pedal |= 1 << s;
                } else {
                    self.pedal &= !(1 << s);
                }
            }
            67 => {
                if v >= 64 {
                    self.soft |= 1 << s;
                } else {
                    self.soft &= !(1 << s);
                }
            }
            120 | 123 => {
                self.voices.all_notes_off(s);
                let board = &mut self.boards[s as usize];
                board.reset();
                if board.pedal {
                    board.pedal = false;
                    board.configure_open(self.rate, self.params[P_MODEL] > 0.5);
                }
                self.pedal &= !(1 << s);
            }
            _ => {}
        }
    }
    fn pitch_bend(&mut self, v: u16) {
        let semis = (f64::from(v.min(16383)) - 8192.0) / 8192.0 * f64::from(self.bend_range);
        self.bend = 2.0_f64.powf(semis / 12.0);
        let bend = self.bend;
        self.voices.for_each_mut(|voice| voice.set_bend(bend));
    }
    fn set_pitch_bend_range(&mut self, v: u8) {
        self.bend_range = v.min(48);
    }
    fn channel_pressure(&mut self, v: u8) {
        self.pressure = f64::from(v.min(127)) / 127.0;
    }
    fn has_live_notes(&self) -> bool {
        self.voices.has_live_notes() || self.boards[16..].iter().any(|b| b.awake)
    }
    fn reset(&mut self) {
        self.voices.reset();
        let upright = self.params[P_MODEL] > 0.5;
        for board in &mut self.boards {
            board.reset();
            if board.pedal {
                board.pedal = false;
                board.configure_open(self.rate, upright);
            }
        }
        self.pedal = 0;
        self.soft = 0;
    }
    fn process_frame(&mut self, l: &mut f32, r: &mut f32) {
        self.voices.settle_chord();
        let mut force = [0.0_f32; 32];
        let mut bridge = [0.0_f32; 32];
        let mut busy = 0_u32;
        let mut left = 0.0_f32;
        let mut right = 0.0_f32;
        self.voices.for_each_scoped_mut(|s, voice| {
            let (a, b, knock) = voice.sample();
            left += a;
            right += b;
            force[s as usize] += knock;
            bridge[s as usize] += a + b;
            busy |= 1 << s;
        });
        let sympathetic = (self.params[P_SYMPATHETIC] * SYMPATHETIC_OUT) as f32;
        for (s, board) in self.boards.iter_mut().enumerate() {
            if board.awake {
                let (a, b) = board.process(force[s], bridge[s], sympathetic, busy & (1 << s) != 0);
                left += a;
                right += b;
            }
        }
        // An acoustic piano has no aftertouch or modulation response.
        let gain = self.params[P_LEVEL] as f32;
        *l += left * gain;
        *r += right * gain;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frames(p: &mut Piano, count: usize) -> Vec<(f32, f32)> {
        (0..count)
            .map(|_| {
                let (mut l, mut r) = (0.0, 0.0);
                p.process_frame(&mut l, &mut r);
                (l, r)
            })
            .collect()
    }
    /// Restored from the model before the rewrite, which checked the top key
    /// at four rates; the battery's piano notes stop at C7. The expectation is
    /// the stiff-string closed form `f0 sqrt(1 + B)` with B written out here
    /// (2.97e-2: the treble trend of the Iowa fits continued to C8, see
    /// `INHARMONICITY`), not taken from the model's own function.
    /// Tolerance: 5 cents, as before.
    #[test]
    fn piano_top_key_tuning() {
        for rate in [44_100_u32, 48_000, 88_200, 96_000] {
            let mut p = Piano::new(rate);
            p.note_on_scoped(108, 100, 0);
            let x: Vec<f32> = frames(&mut p, rate as usize)
                .into_iter()
                .map(|(l, _)| l)
                .collect();
            let target = 4186.009 * (1.0_f64 + 2.97e-2).sqrt();
            // Largest spectral line within 2 % of the target, 1 Hz grid then
            // parabolic refinement, on 0.2-1.0 s.
            let tail = &x[(rate / 5) as usize..];
            let line = |hz: f64| {
                let (mut re, mut im) = (0.0, 0.0);
                for (i, &v) in tail.iter().enumerate() {
                    let w =
                        0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / tail.len() as f64).cos();
                    let phase = std::f64::consts::TAU * hz * i as f64 / f64::from(rate);
                    re += w * f64::from(v) * phase.cos();
                    im += w * f64::from(v) * phase.sin();
                }
                re.hypot(im)
            };
            let (mut best, mut top) = (target, 0.0);
            let mut hz = target * 0.98;
            while hz <= target * 1.02 {
                let level = line(hz);
                if level > top {
                    (best, top) = (hz, level);
                }
                hz += 1.0;
            }
            let (a, c) = (line(best - 1.0), line(best + 1.0));
            let actual = best + 0.5 * (a - c) / (a - 2.0 * top + c);
            let cents = 1200.0 * (actual / target).log2();
            eprintln!("C8 rate={rate} hz={actual:.3} cents={cents:.3}");
            assert!(
                top > 0.0 && cents.abs() < 5.0,
                "C8 rate={rate} cents={cents}"
            );
        }
    }
    #[test]
    fn projected_keyboard_matches_piano_calibration_endpoints() {
        assert_eq!(
            super::super::note_range("float.piano"),
            Some([STRIKE[0].0 as u8, STRIKE[STRIKE.len() - 1].0 as u8])
        );
        assert_eq!(super::super::note_range("float.winds"), None);
    }

    #[test]
    fn hammer_contact_shortens_with_velocity_and_register() {
        for rate in [44_100.0, 48_000.0, 88_200.0, 96_000.0] {
            let mut previous_ff = f64::MAX;
            for note in [21, 36, 60, 84, 108] {
                let mut durations = [0.0; 2];
                for (i, velocity) in [20, 127].into_iter().enumerate() {
                    let mut voice = PianoVoice::new(rate);
                    voice.start(note, velocity);
                    let mut contact = 0;
                    let mut left = false;
                    for frame in 0..(rate as usize / 10) {
                        let (l, r, _) = voice.sample();
                        assert!(l.is_finite() && r.is_finite() && l.abs() < 1.0);
                        // First contact only: bass hammers are re-struck by the returning wave.
                        if voice.compression > 0.0 && !left {
                            contact = frame + 1;
                        } else if contact > 0 {
                            left = true;
                        }
                    }
                    durations[i] = contact as f64 / rate * 1000.0;
                }
                eprintln!(
                    "contact rate={rate} note={note} pp_ms={:.3} ff_ms={:.3}",
                    durations[0], durations[1]
                );
                assert!(durations[1] < durations[0], "note={note}");
                assert!(durations[1] > 0.08 && durations[0] < 30.0, "note={note}");
                assert!(durations[1] < previous_ff, "note={note}");
                previous_ff = durations[1];
            }
        }
    }
    #[test]
    fn pedal_mechanism_is_a_scoped_bounded_transient() {
        let mut p = Piano::new(48_000);
        p.set_parameter("mechanical_noise", 1.0);
        p.control_change_scoped(64, 127, 16);
        let peak = frames(&mut p, 4800)
            .iter()
            .fold(0.0_f32, |m, f| m.max(f.0.abs()).max(f.1.abs()));
        assert!(peak > 0.001 && peak < 0.2, "pedal peak={peak}");
        assert!(p.has_live_notes());
        p.control_change_scoped(64, 0, 16);
        frames(&mut p, 96_000);
        assert!(!p.has_live_notes());
        assert!(frames(&mut p, 1000).iter().all(|f| *f == (0.0, 0.0)));
        p.control_change_scoped(64, 127, 16);
        p.control_change_scoped(120, 0, 16);
        assert!(frames(&mut p, 10).iter().all(|f| *f == (0.0, 0.0)));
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
            for _ in 0..20 {
                frames(&mut p, 4800);
                let mut count = 0;
                p.voices.for_each_mut(|v| count += usize::from(v.active()));
                assert_eq!(count, 48);
            }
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
            let mut out = frames(&mut p, 12_000);
            p.control_change_scoped(64, 0, 16);
            p.note_off_scoped(60, 16);
            out.extend(frames(&mut p, 84_000));
            out
        };
        for (i, param) in PARAMETERS.iter().enumerate() {
            let a = render(i, param.min);
            let b = render(i, param.max);
            let difference = a
                .iter()
                .zip(&b)
                .map(|(a, b)| f64::from(a.0 - b.0).powi(2) + f64::from(a.1 - b.1).powi(2))
                .sum::<f64>();
            assert!(difference > 1e-8, "inaudible control {}", param.id);
        }
    }
    fn energy(x: &[(f32, f32)]) -> f64 {
        x.iter()
            .map(|f| f64::from(f.0).powi(2) + f64::from(f.1).powi(2))
            .sum::<f64>()
            / x.len() as f64
    }
    #[test]
    fn decay_is_two_stage_and_damper_stops_the_string() {
        let mut p = Piano::new(48_000);
        p.note_on_scoped(60, 100, 16);
        let x = frames(&mut p, 48_000 * 6);
        let db = |from: usize, to: usize| 10.0 * energy(&x[from * 4800..to * 4800]).log10();
        let early = (db(2, 4) - db(7, 9)) / 0.5;
        let late = (db(40, 45) - db(55, 60)) / 1.5;
        eprintln!("C4 early={early:.1} dB/s late={late:.1} dB/s");
        assert!(
            early > 2.5 * late && late > 0.5,
            "early={early} late={late}"
        );
        p.note_off_scoped(60, 16);
        let tail = frames(&mut p, 48_000);
        let after = 10.0 * energy(&tail[14_400..19_200]).log10();
        assert!(after < db(55, 60) - 30.0, "damper left {after} dB");
        assert!(tail[47_000..].iter().all(|f| *f == (0.0, 0.0)));
    }
    #[test]
    fn sustain_pedal_adds_sympathetic_resonance_and_soft_pedal_darkens() {
        let render = |pedal: bool, soft: bool| {
            let mut p = Piano::new(48_000);
            p.set_parameter("mechanical_noise", 0.0);
            if pedal {
                p.control_change_scoped(64, 127, 16);
                frames(&mut p, 48_000);
            }
            if soft {
                p.control_change_scoped(67, 127, 16);
            }
            p.note_on_scoped(48, 110, 16);
            frames(&mut p, 48_000)
        };
        let dry = render(false, false);
        let wet = render(true, false);
        let gain = 10.0 * (energy(&wet[24_000..]) / energy(&dry[24_000..])).log10();
        eprintln!("pedal gain={gain:.2} dB");
        assert!(gain > 0.1 && gain < 6.0, "gain={gain}");
        let soft = render(false, true);
        let brightness = |x: &[(f32, f32)]| {
            let diff: f64 = x
                .windows(2)
                .map(|w| f64::from(w[1].0 - w[0].0).powi(2))
                .sum();
            diff / x.iter().map(|f| f64::from(f.0).powi(2)).sum::<f64>()
        };
        assert!(brightness(&soft[2400..9600]) < 0.8 * brightness(&dry[2400..9600]));
    }
    #[test]
    fn pitch_bend_retunes_ringing_strings_without_clicks() {
        let mut p = Piano::new(48_000);
        p.note_on_scoped(69, 100, 16);
        let mut x = frames(&mut p, 24_000);
        p.pitch_bend(16_383);
        x.extend(frames(&mut p, 24_000));
        let step = x
            .windows(2)
            .skip(23_990)
            .take(20)
            .map(|w| (w[1].0 - w[0].0).abs())
            .fold(0.0_f32, f32::max);
        let usual = x
            .windows(2)
            .skip(23_000)
            .take(900)
            .map(|w| (w[1].0 - w[0].0).abs())
            .fold(0.0_f32, f32::max);
        assert!(step < 1.5 * usual, "step={step} usual={usual}");
        let crossings = |s: &[(f32, f32)]| {
            s.windows(2)
                .filter(|w| w[0].0 <= 0.0 && w[1].0 > 0.0)
                .count()
        };
        let (before, after) = (crossings(&x[12_000..24_000]), crossings(&x[36_000..]));
        assert!(after > before, "before={before} after={after}");
    }
}
