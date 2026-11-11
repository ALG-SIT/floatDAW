//! Bowed violin-family strings: a stick-slip friction junction between
//! travelling waves, radiated through a modal instrument body.
//!
//! Each string is a pair of transverse and a pair of torsional delay lines
//! split at the bow. The bow joins them through a hyperbolic rosin friction
//! curve that is solved exactly every sample, with the stick/slip hysteresis
//! of the Friedlander construction (McIntyre, Schumacher & Woodhouse 1983).
//! Bow force is specified as a fraction of the Schelleng maximum, so Helmholtz
//! motion is reachable at every pitch, dynamic and bow position; brightness
//! follows bow force and position through the corner sharpening of the
//! junction rather than through a filter. Friction-coefficient noise produces
//! slip-synchronous bow hiss. The strings run oversampled and are decimated
//! per voice into a body of band-pass modes: the signature modes (A0, CBR,
//! B1-, B1+) and a plate-mode field shaped by a radiation envelope, with
//! per-mode stereo gains so vibrato modulates level and timbre as harmonics
//! cross resonances.
use super::PhysicalModel;
use super::core::{ChordShare, ChordTable, settle_chord};
use crate::ParameterMetadata;
use std::f64::consts::{PI, TAU};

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

const P_MODEL: usize = 0;
const P_PRESSURE: usize = 1;
const P_SPEED: usize = 2;
const P_POSITION: usize = 3;
const P_VIBRATO: usize = 4;
const P_VIBRATO_RATE: usize = 5;
const P_VIBRATO_DELAY: usize = 6;
const P_ATTACK: usize = 7;
const P_RELEASE: usize = 8;
const P_BODY_SIZE: usize = 9;
const P_BODY_AMOUNT: usize = 10;
const P_ENSEMBLE: usize = 11;
const P_LEGATO: usize = 12;
const P_LEVEL: usize = 13;

/// Static and limiting-dynamic rosin friction coefficients and the sliding
/// speed (in bow-speed units, m/s-like) at which the hyperbolic curve has
/// fallen half way. Values follow the steady-sliding rosin measurements
/// summarised by Woodhouse & Galluzzo (2004), with a gentler knee than the
/// measured curve because the pure velocity curve is known to overstate
/// hysteresis relative to real (thermally mediated) rosin.
const MU_STATIC: f64 = 0.8;
const MU_DYNAMIC: f64 = 0.3;
const SLIDE_KNEE: f64 = 0.0175;
const TRIM_POINTS: usize = 50;
/// Level trim (dB) on a semitone grid from each instrument's lowest
/// note (generated by `tools/strings/calib.py`): 0.6 of of each note's deviation from the
/// instrument's median loudness, so body resonances colour the scale without
/// making single notes jump out.
static LEVEL_TRIM: [[f64; TRIM_POINTS]; 4] = [
    [
        4.15, 4.40, 3.75, 1.12, 2.46, 1.24, -1.61, 1.28, 2.59, 2.36, 1.98, 1.79, 1.56, 2.05, 1.36,
        -1.65, -0.00, -0.78, -3.57, -0.38, 1.82, -0.09, 0.32, -0.56, -0.11, 1.02, -0.12, -1.17,
        -1.20, -1.91, -0.73, -2.52, 0.00, -1.85, 0.43, -1.28, -1.34, -0.40, 1.24, 0.94, 0.29, 0.17,
        3.59, -1.22, 0.72, -3.24, -3.24, -3.24, -3.24, -3.24,
    ],
    [
        1.84, 4.42, 3.82, 1.56, 3.15, 4.15, 1.64, 0.35, 2.38, -0.08, -1.51, 1.21, 2.08, 1.45, 2.19,
        2.04, 0.08, 2.80, -0.53, -2.80, 0.56, -0.24, -4.10, 0.77, 0.38, -1.52, -0.59, 1.17, -2.76,
        2.55, -2.65, 0.37, -0.76, -0.35, -2.70, 2.59, 1.10, -1.28, -0.72, 1.63, -2.95, -2.95,
        -2.95, -2.95, -2.95, -2.95, -2.95, -2.95, -2.95, -2.95,
    ],
    [
        0.49, 2.64, 3.21, 3.78, 2.01, -0.57, -0.61, -3.40, 0.10, 2.04, 1.61, 1.74, 2.17, 0.56,
        0.64, 1.87, -0.81, -3.41, -1.59, -4.94, -0.67, 1.50, 1.20, -0.54, -0.62, -2.31, -1.41,
        0.67, 0.06, -2.48, -1.44, 0.17, -2.09, -0.50, 1.19, -3.41, 3.24, -0.93, 0.46, -1.35, 1.47,
        -0.06, -1.08, -0.47, -3.84, -0.92, 1.70, -1.00, 1.80, 1.80,
    ],
    [
        3.85, 3.38, 3.51, 1.37, 1.46, 0.50, 0.85, -0.50, 1.00, 1.93, 0.31, 1.34, 1.31, 0.55, 0.96,
        0.62, -0.73, -2.36, 0.87, -0.37, 1.23, -0.09, -2.80, -1.93, 0.42, -1.80, 0.04, -0.35,
        -0.34, -0.02, -0.29, -3.11, -0.91, -1.14, -1.45, -0.85, 0.64, 0.01, 2.70, -0.00, -0.00,
        -0.00, -0.00, -0.00, -0.00, -0.00, -0.00, -0.00, -0.00, -0.00,
    ],
];

fn level_trim(model: usize, hertz: f64) -> f64 {
    let note = 69.0 + 12.0 * (hertz / 440.0).log2();
    let x = (note - FAMILIES[model].low_note).clamp(0.0, (TRIM_POINTS - 1) as f64);
    let i = (x as usize).min(TRIM_POINTS - 2);
    let t = x - i as f64;
    let db = LEVEL_TRIM[model][i] + t * (LEVEL_TRIM[model][i + 1] - LEVEL_TRIM[model][i]);
    (db * std::f64::consts::LN_10 / 20.0).exp()
}

/// Periods bowed on the ideal schedule at the start of a stroke.
const LEAD_IN: f64 = 8.0;
/// Pitch-servo correction per period.
const SERVO_GAIN: f64 = 0.08;
/// Bow speed in model units; the regime is fixed and loudness is applied after the string.
const BOW_SPEED: f64 = 0.6;
/// Lowest playable fundamental; lower MIDI notes are clamped to it.
const LOWEST_HZ: f64 = 15.0;
/// Resonators per body, including the four signature modes.
const MODES: usize = 64;
const SIGNATURE_MODES: usize = 4;
/// Half-octave grid (Hz of the nominal body) for the radiation envelope.
const ENVELOPE_POINTS: usize = 17;
const ENVELOPE_BASE_HZ: f64 = 50.0;

/// Per-instrument string and body constants.
struct Family {
    /// Free decay (s) of a stopped string at `decay_hz`; scales with 1/sqrt(f).
    decay: f64,
    decay_hz: f64,
    /// Bridge-loss corner as a multiple of the fundamental, and its limits (Hz).
    corner: f64,
    corner_limits: (f64, f64),
    /// Torsional/transverse wave-speed ratio, torsional share of the bow-point
    /// admittance, and torsional end reflection.
    torsion_ratio: f64,
    torsion_admittance: f64,
    torsion_reflection: f64,
    /// Finger-damped ring time per second of the `release` parameter.
    ring: f64,
    /// Output calibration.
    gain: f64,
    /// A0, CBR, B1-, B1+ as (Hz, Q, dB relative to the envelope, sign).
    signature: [(f64, f64, f64, f64); SIGNATURE_MODES],
    /// Plate-mode range (Hz).
    plate: (f64, f64),
    /// Radiation envelope (dB) on the half-octave grid starting at 50 Hz.
    envelope: [f64; ENVELOPE_POINTS],
    /// Frequency (nominal Hz) above which radiation becomes directional.
    directional: f64,
    /// Bow-noise amount.
    noise: f64,
    /// Corner of the dynamic spectral tilt (Hz).
    tilt_hz: f64,
    /// Lowest note of the level-trim table.
    low_note: f64,
}

static FAMILIES: [Family; 4] = [
    // Violin. Signature modes after Bissinger (2008): A0 ~275 Hz, CBR ~400 Hz,
    // B1- ~470 Hz, B1+ ~550 Hz; bridge hill 2-3 kHz.
    Family {
        decay: 0.8,
        decay_hz: 440.0,
        corner: 30.0,
        corner_limits: (5000.0, 18_000.0),
        torsion_ratio: 5.3,
        torsion_admittance: 0.35,
        torsion_reflection: 0.82,
        ring: 3.0,
        gain: 0.5,
        signature: [
            (277.0, 14.0, 3.0, 1.0),
            (405.0, 26.0, -9.0, 1.0),
            (472.0, 28.0, 3.0, -1.0),
            (552.0, 30.0, 4.0, 1.0),
        ],
        plate: (640.0, 14_000.0),
        envelope: [
            -40.0, -40.0, -36.0, -30.0, -18.0, -6.0, -3.0, -2.0, -4.0, -3.0, -3.0, 0.0, 0.0, -3.0,
            -7.0, -12.0, -18.0,
        ],
        directional: 800.0,
        noise: 1.0,
        tilt_hz: 1800.0,
        low_note: 55.0,
    },
    // Viola: A0 ~225 Hz, B1 modes ~390/470 Hz.
    Family {
        decay: 0.9,
        decay_hz: 330.0,
        corner: 30.0,
        corner_limits: (4500.0, 17_000.0),
        torsion_ratio: 5.1,
        torsion_admittance: 0.35,
        torsion_reflection: 0.82,
        ring: 3.3,
        gain: 0.5,
        signature: [
            (226.0, 13.0, 3.0, 1.0),
            (332.0, 24.0, -9.0, 1.0),
            (392.0, 26.0, 3.0, -1.0),
            (468.0, 28.0, 4.0, 1.0),
        ],
        plate: (540.0, 12_000.0),
        envelope: [
            -40.0, -38.0, -32.0, -24.0, -10.0, -4.0, -3.0, -3.0, -4.0, -4.0, -3.0, -2.0, -3.0,
            -6.0, -10.0, -15.0, -21.0,
        ],
        directional: 650.0,
        noise: 1.0,
        tilt_hz: 1400.0,
        low_note: 48.0,
    },
    // Cello: A0 ~98 Hz, B1 modes ~172/195 Hz.
    Family {
        decay: 1.4,
        decay_hz: 147.0,
        corner: 34.0,
        corner_limits: (3200.0, 14_000.0),
        torsion_ratio: 4.9,
        torsion_admittance: 0.3,
        torsion_reflection: 0.8,
        ring: 4.5,
        gain: 0.5,
        signature: [
            (98.0, 12.0, 3.0, 1.0),
            (142.0, 22.0, -9.0, 1.0),
            (172.0, 24.0, 3.0, -1.0),
            (196.0, 26.0, 4.0, 1.0),
        ],
        plate: (235.0, 7500.0),
        envelope: [
            -30.0, -18.0, -5.0, -3.0, -2.0, -2.0, -3.0, -4.0, -5.0, -6.0, -6.0, -8.0, -11.0, -16.0,
            -22.0, -28.0, -35.0,
        ],
        directional: 300.0,
        noise: 1.0,
        tilt_hz: 900.0,
        low_note: 36.0,
    },
    // Contrabass: A0 ~62 Hz, first body modes ~105/150 Hz.
    Family {
        decay: 1.8,
        decay_hz: 73.0,
        corner: 40.0,
        corner_limits: (2400.0, 11_000.0),
        torsion_ratio: 4.7,
        torsion_admittance: 0.3,
        torsion_reflection: 0.8,
        ring: 5.0,
        gain: 0.4,
        signature: [
            (62.0, 10.0, 3.0, 1.0),
            (88.0, 18.0, -9.0, 1.0),
            (108.0, 20.0, 3.0, -1.0),
            (150.0, 22.0, 4.0, 1.0),
        ],
        plate: (175.0, 6000.0),
        envelope: [
            -14.0, -4.0, -2.0, -2.0, -2.0, -3.0, -4.0, -5.0, -7.0, -9.0, -11.0, -14.0, -17.0,
            -21.0, -26.0, -32.0, -38.0,
        ],
        directional: 200.0,
        noise: 1.0,
        tilt_hz: 600.0,
        low_note: 28.0,
    },
];

/// Seeded xorshift32 mapped to [-1, 1).
#[derive(Clone, Copy)]
struct Random(u32);
impl Random {
    fn new(seed: u32) -> Self {
        Self(seed.max(1))
    }
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        f64::from(self.0) / 2_147_483_648.0 - 1.0
    }
}

/// Unit-variance band-limited random modulation with a fixed bandwidth in Hz.
#[derive(Clone, Copy)]
struct Wander {
    value: f64,
    rate: f64,
    scale: f64,
}
impl Wander {
    fn new(hz: f64, sample_rate: f64) -> Self {
        let rate = 1.0 - (-TAU * hz / sample_rate).exp();
        Self {
            value: 0.0,
            rate,
            // Uniform [-1, 1) has variance 1/3; a one-pole passes rate/(2-rate).
            scale: (3.0 * (2.0 - rate) / rate).sqrt(),
        }
    }
    fn next(&mut self, random: &mut Random) -> f64 {
        self.value += self.rate * (random.next() * self.scale - self.value);
        self.value
    }
}

/// Power-of-two delay memory; a delay of 1.0 is the most recent sample.
struct Ring {
    data: Vec<f64>,
    mask: usize,
    write: usize,
}
impl Ring {
    fn new(length: usize) -> Self {
        let size = (length + 8).next_power_of_two();
        Self {
            data: vec![0.0; size],
            mask: size - 1,
            write: 0,
        }
    }
    fn reset(&mut self) {
        self.data.fill(0.0);
        self.write = 0;
    }
    #[inline]
    fn push(&mut self, sample: f64) {
        self.write = (self.write + 1) & self.mask;
        self.data[self.write] = sample;
    }
    #[inline]
    fn tap(&self, delay: usize) -> f64 {
        self.data[(self.write + self.mask + 2 - delay) & self.mask]
    }
    /// Third-order Lagrange read for delays of at least two samples.
    #[inline]
    fn cubic(&self, delay: f64) -> f64 {
        let whole = delay as usize - 1;
        let d = delay - whole as f64;
        let (d1, d2, d3) = (d - 1.0, d - 2.0, d - 3.0);
        self.tap(whole) * (-d1 * d2 * d3 / 6.0)
            + self.tap(whole + 1) * (d * d2 * d3 * 0.5)
            + self.tap(whole + 2) * (-d * d1 * d3 * 0.5)
            + self.tap(whole + 3) * (d * d1 * d2 / 6.0)
    }
    /// Linear read for delays of at least one sample.
    #[inline]
    fn linear(&self, delay: f64) -> f64 {
        let whole = delay as usize;
        let fraction = delay - whole as f64;
        self.tap(whole) + fraction * (self.tap(whole + 1) - self.tap(whole))
    }
}

/// Polyphase allpass half-band decimator (two sections per branch, about
/// 69 dB stop-band rejection with a transition of 6 % of the input rate).
#[derive(Clone, Copy, Default)]
struct HalfBand {
    x: [f64; 4],
    y: [f64; 4],
}
impl HalfBand {
    const COEFFICIENTS: [f64; 4] = [
        0.079_866_426_236_357_51,
        0.545_353_651_071_132_2,
        0.283_829_344_874_109_93,
        0.834_411_891_480_737_9,
    ];
    #[inline]
    fn section(&mut self, i: usize, input: f64) -> f64 {
        let output = Self::COEFFICIENTS[i] * (input - self.y[i]) + self.x[i];
        self.x[i] = input;
        self.y[i] = output;
        output
    }
    /// Consumes two consecutive input samples and returns one output sample.
    #[inline]
    fn process(&mut self, earlier: f64, later: f64) -> f64 {
        let a = self.section(0, later);
        let a = self.section(1, a);
        let b = self.section(2, earlier);
        let b = self.section(3, b);
        0.5 * (a + b)
    }
}

/// Second-order section in transposed direct form II.
#[derive(Clone, Copy, Default)]
struct Section {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}
impl Section {
    fn highpass(hz: f64, rate: f64) -> Self {
        let w = TAU * (hz / rate).min(0.45);
        let (sin, cos) = w.sin_cos();
        let alpha = sin / std::f64::consts::SQRT_2;
        let norm = 1.0 / (1.0 + alpha);
        Self {
            b: [
                (1.0 + cos) * 0.5 * norm,
                -(1.0 + cos) * norm,
                (1.0 + cos) * 0.5 * norm,
            ],
            a: [-2.0 * cos * norm, (1.0 - alpha) * norm],
            z: [0.0; 2],
        }
    }
    /// Filters with `design`'s coefficients and this section's memory.
    #[inline]
    fn process_with(&mut self, design: &Self, input: f64) -> f64 {
        let output = design.b[0] * input + self.z[0];
        self.z[0] = design.b[1] * input - design.a[0] * output + self.z[1];
        self.z[1] = design.b[2] * input - design.a[1] * output;
        output
    }
}

/// Resonator coefficients shared by every voice: a violin-family body as a
/// parallel bank of constant-peak-gain band-pass modes with per-mode stereo
/// radiation gains.
struct BodyDesign {
    b: [f64; MODES],
    a1: [f64; MODES],
    a2: [f64; MODES],
    left: [f64; MODES],
    right: [f64; MODES],
    highpass: Section,
}
impl BodyDesign {
    fn new() -> Self {
        Self {
            b: [0.0; MODES],
            a1: [0.0; MODES],
            a2: [0.0; MODES],
            left: [0.0; MODES],
            right: [0.0; MODES],
            highpass: Section::default(),
        }
    }
    /// `variant` 1 is a second, slightly larger instrument for the section.
    fn configure(&mut self, model: usize, size: f64, rate: f64, variant: usize) {
        let family = &FAMILIES[model];
        let mut random = Random::new(0x9E37_79B9 ^ ((model as u32 + 1) * 7919 + variant as u32));
        let scale = if variant == 0 { 1.0 } else { 1.0 / 1.06 };
        let plates = MODES - SIGNATURE_MODES;
        for i in 0..MODES {
            let (nominal, q, offset, sign) = if i < SIGNATURE_MODES {
                family.signature[i]
            } else {
                let k = (i - SIGNATURE_MODES) as f64 + 0.5 + 0.35 * random.next();
                let nominal =
                    family.plate.0 * (family.plate.1 / family.plate.0).powf(k / plates as f64);
                let q = (34.0 - 7.0 * (nominal / family.plate.0).log2()).max(11.0);
                let offset = 4.0 * random.next();
                // Alternating phases: neighbouring plate modes then overlap
                // without the deep antiresonance two in-phase modes leave
                // between them, which would swallow single harmonics.
                let _ = random.next();
                let sign = if i % 2 == 0 { -1.0 } else { 1.0 };
                (nominal, q, offset, sign)
            };
            let spread = random.next();
            let position = (nominal / ENVELOPE_BASE_HZ).max(1.0).log2() * 2.0;
            let index = (position as usize).min(ENVELOPE_POINTS - 2);
            let fraction = (position - index as f64).min(1.0);
            let envelope = family.envelope[index]
                + fraction * (family.envelope[index + 1] - family.envelope[index]);
            let hz = nominal * scale / size;
            if hz >= 0.45 * rate {
                self.b[i] = 0.0;
                self.left[i] = 0.0;
                self.right[i] = 0.0;
                continue;
            }
            let radius = (-PI * hz / (q * rate)).exp();
            self.b[i] = 1.0 - radius;
            self.a1[i] = 2.0 * radius * (TAU * hz / rate).cos();
            self.a2[i] = radius * radius;
            let gain = sign * 10.0_f64.powf((envelope + offset) / 20.0);
            // Low modes radiate nearly uniformly; plate modes are directional.
            let width =
                ((nominal - family.directional) / (3.0 * family.directional)).clamp(0.0, 0.8);
            let angle = PI / 4.0 * (1.0 + width * spread * if variant == 0 { 1.0 } else { -1.0 });
            self.left[i] = gain * std::f64::consts::SQRT_2 * angle.cos();
            self.right[i] = gain * std::f64::consts::SQRT_2 * angle.sin();
        }
        self.highpass = Section::highpass(0.7 * family.signature[0].0 * scale / size, rate);
    }
}

/// Per-voice resonator memory for one body.
#[derive(Clone, Copy)]
struct BodyState {
    y1: [f64; MODES],
    y2: [f64; MODES],
    highpass: [Section; 2],
}
impl BodyState {
    fn new() -> Self {
        Self {
            y1: [0.0; MODES],
            y2: [0.0; MODES],
            highpass: [Section::default(); 2],
        }
    }
    fn reset(&mut self) {
        self.y1 = [0.0; MODES];
        self.y2 = [0.0; MODES];
        for section in &mut self.highpass {
            section.z = [0.0; 2];
        }
    }
    /// Returns (signature-mode, plate-mode) stereo sums.
    #[inline]
    fn process(&mut self, design: &BodyDesign, input: f64) -> [[f64; 2]; 2] {
        let mut sums = [[0.0; 2]; 2];
        for (group, range) in [(0, 0..SIGNATURE_MODES), (1, SIGNATURE_MODES..MODES)] {
            let (mut left, mut right) = (0.0, 0.0);
            for i in range {
                let y = design.b[i] * input + design.a1[i] * self.y1[i] - design.a2[i] * self.y2[i];
                let band = y - self.y2[i];
                left += design.left[i] * band;
                right += design.right[i] * band;
                self.y2[i] = self.y1[i];
                self.y1[i] = y;
            }
            sums[group] = [left, right];
        }
        sums
    }
}

/// Control values for one string, constant over one host sample.
struct Drive {
    /// Loop length in internal samples.
    period: f64,
    /// Bow position from the bridge as a fraction of the string.
    position: f64,
    /// Signed bow speed.
    speed: f64,
    /// Normal force in junction units (already scaled by the admittance).
    force: f64,
    /// Bridge reflection: gain, one-pole coefficient and its phase delay.
    loss_gain: f64,
    loss_pole: f64,
    loss_delay: f64,
    /// Relative friction-noise depth.
    noise: f64,
}

/// One bowed string: transverse and torsional travelling waves split at the
/// bow, joined by a hyperbolic stick-slip friction curve solved exactly per
/// sample with Friedlander hysteresis.
struct BowedString {
    nut: Ring,
    bridge: Ring,
    torsion_nut: Ring,
    torsion_bridge: Ring,
    loss: f64,
    slipping: bool,
    random: Random,
    hiss: f64,
    hiss_pole: f64,
    hiss_scale: f64,
    /// Periods played since the bow was set on the string.
    cycles: f64,
    /// Pitch servo: internal samples since the last release and the period
    /// trim (log).
    since: f64,
    trim: f64,
    decimators: [HalfBand; 2],
    drift: Wander,
    seed: u32,
}
impl BowedString {
    fn new(internal_rate: f64, host_rate: f64, seed: u32) -> Self {
        let longest = internal_rate / LOWEST_HZ * 1.05;
        let hiss_pole = (-TAU * 6000.0 / internal_rate).exp();
        Self {
            nut: Ring::new(longest as usize),
            bridge: Ring::new((longest * 0.4) as usize),
            torsion_nut: Ring::new((longest / 4.0) as usize),
            torsion_bridge: Ring::new((longest / 10.0) as usize),
            loss: 0.0,
            slipping: true,
            random: Random::new(seed),
            hiss: 0.0,
            hiss_pole,
            hiss_scale: (3.0 * (1.0 + hiss_pole) / (1.0 - hiss_pole)).sqrt() * (1.0 - hiss_pole),
            cycles: 0.0,
            since: 0.0,
            trim: 0.0,
            decimators: [HalfBand::default(); 2],
            drift: Wander::new(1.3, host_rate),
            seed,
        }
    }
    fn reset(&mut self) {
        self.nut.reset();
        self.bridge.reset();
        self.torsion_nut.reset();
        self.torsion_bridge.reset();
        self.loss = 0.0;
        self.slipping = true;
        self.random = Random::new(self.seed);
        self.hiss = 0.0;
        self.cycles = 0.0;
        self.since = 0.0;
        self.trim = 0.0;
        self.decimators = [HalfBand::default(); 2];
        self.drift.value = 0.0;
    }
    /// Advances `steps` internal samples and returns the bridge force at the
    /// host rate.
    #[inline]
    fn sample(&mut self, family: &Family, drive: &Drive, steps: usize) -> f64 {
        let total = drive.period * self.trim.exp();
        let step = 1.0 / total;
        let bridge_length = (total * drive.position).max(2.0);
        let nut_length = (total - bridge_length - drive.loss_delay).max(2.0);
        let torsion = total / family.torsion_ratio;
        let torsion_bridge = (torsion * drive.position).max(1.0);
        let torsion_nut = (torsion - torsion_bridge).max(1.0);
        let admittance = 1.0 + family.torsion_admittance;
        let limit = drive.force * MU_STATIC;
        let mut samples = [0.0; 4];
        for sample in samples.iter_mut().take(steps) {
            let arriving = self.bridge.cubic(bridge_length);
            self.loss =
                drive.loss_gain * (1.0 - drive.loss_pole) * arriving + drive.loss_pole * self.loss;
            let from_bridge = -self.loss;
            let from_nut = -self.nut.cubic(nut_length);
            let twist_bridge =
                -family.torsion_reflection * self.torsion_bridge.linear(torsion_bridge);
            let twist_nut = -family.torsion_reflection * self.torsion_nut.linear(torsion_nut);
            self.hiss = self.hiss_pole * self.hiss + self.hiss_scale * self.random.next();
            let roughness = (1.0 + drive.noise * self.hiss).max(0.2);
            // c is the friction force (in velocity units) that would hold the
            // string to the bow; d the sliding speed on the slip branch.
            let c = drive.speed - (from_bridge + from_nut + twist_bridge + twist_nut);
            let magnitude = c.abs();
            let force = drive.force * roughness;
            let b = magnitude - force * MU_DYNAMIC - SLIDE_KNEE;
            let discriminant = b * b + 4.0 * SLIDE_KNEE * (magnitude - limit * roughness);
            // The first periods are bowed on an ideal Helmholtz schedule (one
            // release per period, slipping for the bow-to-bridge fraction of
            // it): a practised stroke that sets the regime the friction then
            // sustains on its own.
            self.cycles += step;
            let slip = if self.cycles < LEAD_IN {
                self.cycles.fract() < drive.position
            } else {
                magnitude > limit * roughness || (self.slipping && b > 0.0 && discriminant >= 0.0)
            };
            // Pitch servo, the player's ear: each release-to-release interval
            // that is a plausible period is compared with the wanted one and
            // the stopped length trimmed. Intervals from another regime
            // (chatter, a missed release) are ignored.
            self.since += 1.0;
            if slip && !self.slipping {
                let error = (self.since / drive.period).ln();
                if error.abs() < 0.06 && self.cycles > LEAD_IN + 4.0 {
                    self.trim = (self.trim - SERVO_GAIN * error).clamp(-0.08, 0.08);
                }
                self.since = 0.0;
            }
            let friction = if slip {
                let d = 0.5 * (b + discriminant.max(0.0).sqrt());
                (magnitude - d).max(0.0).copysign(c)
            } else {
                c
            };
            self.slipping = slip;
            let transverse = friction / admittance;
            let twist = friction - transverse;
            self.nut.push(from_bridge + transverse);
            self.bridge.push(from_nut + transverse);
            self.torsion_nut.push(twist_bridge + twist);
            self.torsion_bridge.push(twist_nut + twist);
            *sample = arriving + self.loss;
        }
        match steps {
            4 => {
                let a = self.decimators[0].process(samples[0], samples[1]);
                let b = self.decimators[0].process(samples[2], samples[3]);
                self.decimators[1].process(a, b)
            }
            2 => self.decimators[1].process(samples[0], samples[1]),
            _ => samples[0],
        }
    }
}

const STRINGS: usize = 4;
/// Static section detune (cents), bow-speed offsets and attack lag (s).
const SECTION_DETUNE: [f64; STRINGS] = [0.0, -7.0, 6.0, 2.5];
const SECTION_LAG: [f64; STRINGS] = [0.0, 0.021, 0.009, 0.034];

struct BowVoice {
    strings: [BowedString; STRINGS],
    bodies: [BodyState; 2],
    random: Random,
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
    since_release: usize,
    release_frames: usize,
    lift_frames: usize,
    direction: f64,
    dynamic: f64,
    phase: [f64; STRINGS],
    vibrato_rate: Wander,
    vibrato_depth: Wander,
    bow_wander: Wander,
    slur: f64,
    wheel: f64,
    measured: f64,
    index: u32,
    /// Corner-rounding filter memory per string (two cascaded poles).
    tone: [[f64; 2]; STRINGS],
    /// Last output, and what is left of it after the voice was taken for a
    /// new note: a stolen voice fades over a few milliseconds instead of
    /// stepping to zero.
    last: [f64; 2],
    steal: [f64; 2],
    chord: ChordShare,
    steal_decay: f64,
}
impl BowVoice {
    fn new(rate: f64, internal_rate: f64, index: u32) -> Self {
        Self {
            strings: std::array::from_fn(|i| {
                BowedString::new(
                    internal_rate,
                    rate,
                    0x51ED_270B ^ ((index * 4 + i as u32 + 1) * 2_654_435),
                )
            }),
            bodies: [BodyState::new(); 2],
            random: Random::new(0x1234_5678 ^ ((index + 1) * 40_503)),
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
            since_release: 0,
            release_frames: 0,
            lift_frames: 1,
            direction: 1.0,
            dynamic: 0.0,
            phase: [0.0; STRINGS],
            vibrato_rate: Wander::new(0.9, rate),
            vibrato_depth: Wander::new(1.7, rate),
            bow_wander: Wander::new(3.0, rate),
            slur: 0.0,
            wheel: 0.0,
            measured: 0.0,
            index,
            tone: [[0.0; 2]; STRINGS],
            last: [0.0; 2],
            steal: [0.0; 2],
            chord: ChordShare::NONE,
            steal_decay: (-1.0 / (0.002 * rate)).exp(),
        }
    }
    fn reset(&mut self) {
        for string in &mut self.strings {
            string.reset();
        }
        for body in &mut self.bodies {
            body.reset();
        }
        self.random = Random::new(0x1234_5678 ^ ((self.index + 1) * 40_503));
        self.vibrato_rate.value = 0.0;
        self.vibrato_depth.value = 0.0;
        self.bow_wander.value = 0.0;
        self.active = false;
        self.released = false;
        self.down = false;
        self.slur = 0.0;
        self.measured = 0.0;
        self.dynamic = 0.0;
        self.tone = [[0.0; 2]; STRINGS];
        self.last = [0.0; 2];
        self.steal = [0.0; 2];
    }
    fn release(&mut self, rate: f64, family: &Family, seconds: f64) {
        if self.released {
            return;
        }
        self.released = true;
        self.since_release = 0;
        self.lift_frames = ((0.5 * seconds).clamp(0.01, 0.2) * rate).ceil() as usize;
        // Bow lift, the finger-damped ring and the last body decay.
        self.release_frames =
            self.lift_frames + ((family.ring * seconds + 0.03) * rate).ceil() as usize;
    }
    #[allow(clippy::too_many_arguments)]
    fn sample(
        &mut self,
        rate: f64,
        steps: usize,
        p: &[f64; 14],
        designs: &[BodyDesign; 2],
        expression: f64,
        pressure: f64,
        modulation: f64,
        bend: f64,
    ) -> [f64; 2] {
        let family = &FAMILIES[p[P_MODEL] as usize];
        let seconds = self.elapsed as f64 / rate;
        self.elapsed += 1;
        let mut lift = 1.0;
        let mut fade = 1.0;
        if self.released {
            if self.since_release >= self.release_frames {
                self.reset();
                return [0.0; 2];
            }
            lift = (1.0 - self.since_release as f64 / self.lift_frames as f64).max(0.0);
            lift *= lift;
            fade = ((self.release_frames - self.since_release) as f64 / (0.015 * rate)).min(1.0);
            self.since_release += 1;
        }
        self.frequency += (self.target - self.frequency) * (1.0 - (-1.0 / (rate * 0.02)).exp());
        self.slur *= 1.0 - 1.0 / (rate * 0.03);
        // Dynamics: key velocity scaled by expression, smoothed like an arm.
        let wanted = (self.velocity.powf(0.9) * expression).clamp(0.0, 1.0);
        let wanted = wanted + 0.6 * pressure * (1.0 - wanted);
        self.wheel += (modulation - self.wheel) * (1.0 - (-1.0 / (rate * 0.02)).exp());
        self.dynamic += (wanted - self.dynamic) * (1.0 - (-1.0 / (rate * 0.03)).exp());
        let dynamic = self.dynamic;
        let attack = p[P_ATTACK] * (1.9 - 1.5 * self.velocity);
        let ensemble = p[P_ENSEMBLE];
        let count = if ensemble > 0.0 { STRINGS } else { 1 };
        // Finger vibrato: delayed onset, wandering rate and depth.
        let onset = ((seconds - p[P_VIBRATO_DELAY]) / 0.4).clamp(0.0, 1.0);
        let onset = onset * onset * (3.0 - 2.0 * onset);
        let rate_wander = self.vibrato_rate.next(&mut self.random);
        let depth_wander = self.vibrato_depth.next(&mut self.random);
        let bow_wander = self.bow_wander.next(&mut self.random);
        let depth =
            (p[P_VIBRATO] + 25.0 * self.wheel) * onset * (1.0 + 0.12 * depth_wander).max(0.0);
        let speed_scale = 0.4 + 1.2 * p[P_SPEED];
        let pressure_scale = 0.35 + 1.3 * p[P_PRESSURE];
        let position = p[P_POSITION].clamp(0.02, 0.4);
        let hertz = self.frequency.max(LOWEST_HZ);
        // String losses: a stopped-string decay time sets the loop gain at the
        // fundamental; after the bow lifts the finger damps it further.
        let mut decay = family.decay * (family.decay_hz / hertz).sqrt();
        if self.released {
            decay = decay.min(family.ring * p[P_RELEASE] / 1.15);
        }
        let loss_gain = (-6.907_755 / (hertz * decay)).exp();
        let internal = rate * steps as f64;
        let corner = (hertz * family.corner).clamp(family.corner_limits.0, family.corner_limits.1);
        let loss_pole = (-TAU * corner / internal).exp();
        let omega = TAU * hertz / internal;
        let loss_delay = (loss_pole * omega.sin()).atan2(1.0 - loss_pole * omega.cos()) / omega;
        let trim = level_trim(p[P_MODEL] as usize, hertz);
        let mut inputs = [0.0; 2];
        for i in 0..count {
            let string = &mut self.strings[i];
            let local = (seconds - SECTION_LAG[i] * ensemble).max(0.0);
            // The bow always catches the string the same way; how fast the
            // note speaks is the stroke's loudness envelope.
            let ramp = (local / 0.012).min(1.0);
            let swell = (local / attack).min(1.0);
            let swell = swell * swell * (3.0 - 2.0 * swell);
            let vibrato_hz =
                p[P_VIBRATO_RATE] * (1.0 + 0.05 * rate_wander) * (1.0 + 0.04 * i as f64 * ensemble);
            self.phase[i] = (self.phase[i] + TAU * vibrato_hz / rate).rem_euclid(TAU);
            let drift =
                string.drift.next(&mut self.random) * (0.8 + 3.0 * ensemble * (i.min(1) as f64));
            let cents = depth * self.phase[i].sin() + drift + SECTION_DETUNE[i] * ensemble;
            let pitch = hertz * ((bend + cents / 100.0) * std::f64::consts::LN_2 / 12.0).exp();
            // The string always runs in the same well-conditioned stick-slip
            // regime; the played dynamic scales what it radiates. A rosin
            // curve has an absolute speed scale, so letting the dynamic move
            // the junction through it makes the regime (Helmholtz, double
            // slip, raucous) depend on velocity in patches.
            let accent = 1.0 + 0.5 * (self.velocity - 0.55).max(0.0) * (-local / 0.05).exp();
            let loudness = (0.6 * dynamic.powf(1.3) + 0.03 * (1.0 - (-10.0 * dynamic).exp()))
                * speed_scale
                * (0.08 + 0.92 * swell)
                * accent
                * trim
                * (1.0 + 0.07 * bow_wander)
                * (1.0 + 0.04 * i as f64 * ensemble);
            let speed = BOW_SPEED * (1.0 + 0.03 * bow_wander);
            // Bow force as a fraction of the Schelleng maximum for this bow
            // speed and position, so the string stays playable at every pitch.
            let schelleng = speed / (position * (MU_STATIC - MU_DYNAMIC));
            // Short strings tolerate less force before the pitch flattens,
            // so the usable range narrows towards the top of the fingerboard.
            let height = ((hertz / 500.0).log2() / 2.5).clamp(0.0, 1.0);
            let fraction = (0.6 * pressure_scale)
                .clamp(0.04, 1.6)
                .min(1.0 - 0.45 * height);
            let settle = 1.0 - (-local / 0.004).exp();
            let force = schelleng * fraction * settle * lift * (1.0 - 0.35 * self.slur);
            let drive = Drive {
                period: internal / pitch,
                position,
                speed: self.direction * speed * ramp,
                force,
                loss_gain,
                loss_pole,
                loss_delay,
                noise: 0.35 * family.noise * 0.15 * (1.0 + 2.0 * self.slur),
            };
            // Normalise by the Helmholtz bridge-force amplitude at full dynamics.
            let x = string.sample(family, &drive, steps) * 0.15 * loudness / BOW_SPEED;
            // Cremer corner rounding: a lightly pressed, slow bow leaves the
            // Helmholtz corner round and the tone dull; force sharpens it.
            let edge = (dynamic * (0.55 + 0.9 * p[P_PRESSURE]) * (0.12 / position).sqrt()).min(1.5);
            let cutoff = (pitch * (1.1 + 15.0 * edge.powf(1.7)) + 220.0).min(0.42 * rate);
            let pole = (-TAU * cutoff / rate).exp();
            // Above that, a harder stroke tilts the whole spectrum up; the
            // tilt is anchored to the instrument, not to the note.
            let pole2 = (-TAU * family.tilt_hz.max(1.5 * pitch).min(0.4 * rate) / rate).exp();
            let tone = &mut self.tone[i];
            tone[0] = x + pole * (tone[0] - x);
            tone[1] = tone[0] + pole2 * (tone[1] - tone[0]);
            let tilt = 0.15 + 1.5 * dynamic.powf(1.3);
            let x = tone[1] + tilt * (tone[0] - tone[1]);
            let weight = if i == 0 {
                1.0 - 0.65 * ensemble
            } else {
                ensemble * 0.35
            };
            inputs[i / 2] += x * weight;
        }
        let amount = p[P_BODY_AMOUNT];
        let wet = (2.0 * amount).min(1.0);
        let warmth = 1.0 + (2.0 * amount - 1.0).max(0.0);
        let mut result = [0.0; 2];
        let bodies = if count > 1 { 2 } else { 1 };
        for body in 0..bodies {
            let [low, high] = self.bodies[body].process(&designs[body], inputs[body]);
            let pan = if count > 1 {
                [0.35 * ensemble, -0.35 * ensemble][body]
            } else {
                0.0
            };
            for channel in 0..2 {
                // A little of the bridge force radiates without the plate modes.
                let dry = inputs[body] * (0.25 * (1.0 - wet) + 0.04);
                let x = dry + wet * (warmth * low[channel] + high[channel]);
                let x =
                    self.bodies[body].highpass[channel].process_with(&designs[body].highpass, x);
                result[channel] += x * (1.0 + if channel == 0 { pan } else { -pan });
            }
        }
        for x in &mut result {
            *x *= fade * family.gain * self.chord.gain();
        }
        self.measured = 0.999 * self.measured + 0.001 * result[0].abs();
        self.chord.track(self.measured);
        if self.steal[0] != 0.0 || self.steal[1] != 0.0 {
            for (x, carried) in result.iter_mut().zip(&mut self.steal) {
                *x += *carried;
                *carried *= self.steal_decay;
            }
            if self.steal[0].abs() + self.steal[1].abs() < 1.0e-9 {
                self.steal = [0.0; 2];
            }
        }
        self.last = result;
        result
    }
}

/// Chord budget tables, one per model.
/// Source: tools/chord/calibrate.py on the raw chord peaks in
/// reports/gates/boundsfix-chord-RED-models-at-27dc2a35.log (ten notes) and
/// boundsfix-chord-raw-subsets-at-27dc2a35.log (one to eight notes), target 0.94.
const CHORD_COST: [ChordTable; 4] = [
    ChordTable {
        exponent: 2.0,
        cost: [
            0.1311, 0.2556, 0.4098, 0.4873, 0.5280, 0.5232, 0.5279, 0.5279,
        ],
    },
    ChordTable {
        exponent: 1.8,
        cost: [
            0.2530, 0.1436, 0.3306, 0.4004, 0.4368, 0.4779, 0.2715, 0.2715,
        ],
    },
    ChordTable {
        exponent: 2.0,
        cost: [
            0.1791, 0.2982, 0.2791, 0.4235, 0.4669, 0.6721, 0.2361, 0.2361,
        ],
    },
    ChordTable {
        exponent: 2.0,
        cost: [
            0.3910, 0.2558, 0.3622, 0.3131, 0.3955, 0.1721, 0.1035, 0.1035,
        ],
    },
];

/// Eight-voice bowed string instrument: violin, viola, cello and contrabass.
///
/// Controllers: velocity sets the attack and the dynamic; CC11 (expression)
/// and CC2 (breath) scale the dynamic continuously, channel pressure adds to
/// it; CC1 (modulation) deepens the vibrato; CC64 sustains.
pub struct Strings {
    voices: [BowVoice; 8],
    /// Notes have started since the chord budget was last shared out.
    unsettled: bool,
    designs: [BodyDesign; 2],
    held: [[u64; 128]; 32],
    held_count: [[u8; 128]; 32],
    sustain: [bool; 32],
    expression: [f64; 32],
    modulation: [f64; 32],
    params: [f64; 14],
    rate: f64,
    steps: usize,
    age: u64,
    bows: u64,
    bend: f64,
    bend_range: u8,
    pressure: f64,
}
impl Strings {
    /// Preallocates all travelling-wave and body storage.
    pub fn new(sample_rate: u32) -> Self {
        let rate = f64::from(sample_rate.max(1));
        // The strings run near 176-192 kHz at every host rate so that the
        // friction junction aliases alike and the shortest bow-to-bridge
        // segment keeps a usable length.
        let steps = if rate < 60_000.0 {
            4
        } else if rate < 120_000.0 {
            2
        } else {
            1
        };
        let internal = rate * steps as f64;
        let mut s = Self {
            voices: std::array::from_fn(|i| BowVoice::new(rate, internal, i as u32)),
            unsettled: false,
            designs: [BodyDesign::new(), BodyDesign::new()],
            held: [[0; 128]; 32],
            held_count: [[0; 128]; 32],
            sustain: [false; 32],
            expression: [1.0; 32],
            modulation: [0.0; 32],
            params: std::array::from_fn(|i| PARAMETERS[i].default),
            rate,
            steps,
            age: 0,
            bows: 0,
            bend: 0.0,
            bend_range: 2,
            pressure: 0.0,
        };
        s.configure_body();
        s
    }
    fn configure_body(&mut self) {
        let model = self.params[P_MODEL] as usize;
        for (variant, design) in self.designs.iter_mut().enumerate() {
            design.configure(model, self.params[P_BODY_SIZE], self.rate, variant);
        }
    }
    fn target(note: u8) -> f64 {
        440.0 * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0)
    }
    fn family(&self) -> &'static Family {
        &FAMILIES[self.params[P_MODEL] as usize]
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
        self.params[i] = if i == P_MODEL || i == P_LEGATO {
            value.round()
        } else {
            value
        }
        .clamp(PARAMETERS[i].min, PARAMETERS[i].max);
        if i == P_MODEL || i == P_BODY_SIZE {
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
        let velocity = f64::from(velocity.min(127)) / 127.0;
        if self.params[P_LEGATO] >= 0.5
            && let Some(v) = self
                .voices
                .iter_mut()
                .find(|v| v.active && v.down && !v.released && v.scope == scope)
        {
            // A slur: the finger changes the string length under a moving bow.
            v.note = note;
            v.target = Self::target(note);
            v.velocity = velocity;
            v.slur = 1.0;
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
        self.bows = self.bows.wrapping_add(1);
        let expression = self.expression[scope as usize];
        let model = (self.params[P_MODEL] as usize).min(3);
        self.unsettled = true;
        let v = &mut self.voices[i];
        let carried = v.last;
        v.reset();
        v.steal = carried;
        v.chord
            .begin(&CHORD_COST[model], f64::from(note), 0.4 + 0.6 * velocity);
        v.active = true;
        v.down = true;
        v.scope = scope;
        v.note = note;
        v.age = self.age;
        v.velocity = velocity;
        v.target = Self::target(note);
        v.frequency = v.target;
        v.elapsed = 0;
        v.wheel = self.modulation[scope as usize];
        // Alternate down- and up-bows.
        v.direction = if self.bows.is_multiple_of(2) {
            -1.0
        } else {
            1.0
        };
        v.dynamic = (velocity.powf(0.9) * expression).clamp(0.0, 1.0);
        v.phase = std::array::from_fn(|k| (i as f64 * 0.7 + k as f64 * 1.9).rem_euclid(TAU));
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
        let family = self.family();
        if let Some(v) = self
            .voices
            .iter_mut()
            .filter(|v| v.active && v.down && v.note == note && v.scope == scope)
            .min_by_key(|v| v.age)
        {
            if self.params[P_LEGATO] >= 0.5
                && let Some(n) = fallback
            {
                v.note = n;
                v.target = Self::target(n);
                v.slur = 1.0;
                return;
            }
            v.down = false;
            if !self.sustain[scope as usize] {
                v.release(self.rate, family, self.params[P_RELEASE]);
            }
        }
    }
    fn control_change_scoped(&mut self, c: u8, value: u8, scope: u8) {
        if scope >= 32 {
            return;
        }
        let unit = f64::from(value.min(127)) / 127.0;
        match c {
            1 => self.modulation[scope as usize] = unit,
            2 | 11 => self.expression[scope as usize] = unit,
            64 => {
                self.sustain[scope as usize] = value >= 64;
                if value < 64 {
                    let family = self.family();
                    for v in &mut self.voices {
                        if v.scope == scope && v.active && !v.down && !v.released {
                            v.release(self.rate, family, self.params[P_RELEASE]);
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
        self.held.fill([0; 128]);
        self.held_count.fill([0; 128]);
        self.sustain.fill(false);
        self.age = 0;
        self.bows = 0;
    }
    fn process_frame(&mut self, left: &mut f32, right: &mut f32) {
        if self.unsettled {
            self.unsettled = false;
            settle_chord(|f| {
                for v in &mut self.voices {
                    if v.active {
                        f(&mut v.chord, v.measured);
                    }
                }
            });
        }
        let mut out = [0.0; 2];
        for v in &mut self.voices {
            if v.active {
                let scope = v.scope as usize;
                let x = v.sample(
                    self.rate,
                    self.steps,
                    &self.params,
                    &self.designs,
                    self.expression[scope],
                    self.pressure,
                    self.modulation[scope],
                    self.bend,
                );
                out[0] += x[0];
                out[1] += x[1];
            }
        }
        *left += (out[0] * self.params[P_LEVEL]) as f32;
        *right += (out[1] * self.params[P_LEVEL]) as f32;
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
}
