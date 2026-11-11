//! Hammer-struck tine (Rhodes-like) and reed (Wurlitzer-like) electric pianos.
//!
//! Each voice is a small modal system (fundamental, tonebar/torsional partner,
//! assembly sub-mode and two inharmonic cantilever overtones) struck by a
//! felt-compression force pulse whose duration depends on register, hammer
//! speed and tip hardness. The summed displacement moves in front of a
//! geometric pickup model: magnetic flux `(1+u²)^-1/2` differentiated in time
//! for the tine piano, electrode-slot capacitance `(1+u²)^-3/2` above the input
//! RC corner for the reed piano. Tine amplitude, pickup rest offset and decay
//! rates were fitted per register to free multisample recordings (jRhodes3d,
//! a 1977 Mark I, and G. Sullivan's Wurlitzer 200 set); they are analysis
//! references only and no sample data is embedded. The pickup, preamp and
//! damper-quenched release run at 88.2 kHz or above at every host rate.
//!
//! Physical background: Pfeifle, DAFx-17, "Real-time Physical Model of a
//! Wurlitzer and Rhodes Electric Piano"
//! (https://dafx.de/paper-archive/2017/papers/DAFx17_paper_79.pdf).
//! Still reduced: no reciprocal hammer/tine contact, no sympathetic coupling
//! through the harp, and the cabinet is a plain bandwidth limit.
use super::core::{Biquad, ChordShare, ChordTable, DcBlocker, Noise};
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

const MODES: usize = 5;
/// Tine amplitude at full velocity, in pickup-gap units, fitted per register
/// to the harmonic ladders of a recorded 1977 Rhodes Mark I (see module docs).
const TINE_AMPLITUDE: [(f64, f64); 8] = [
    (29.0, 4.2),
    (45.0, 3.4),
    (62.0, 1.65),
    (71.0, 1.1),
    (76.0, 0.5),
    (86.0, 0.4),
    (96.0, 0.45),
    (108.0, 0.35),
];
/// Reed amplitude at full velocity in electrode-gap units, fitted to a
/// recorded Wurlitzer 200.
const REED_AMPLITUDE: [(f64, f64); 7] = [
    (33.0, 6.0),
    (45.0, 5.0),
    (52.0, 4.4),
    (61.0, 3.3),
    (73.0, 1.5),
    (85.0, 0.9),
    (96.0, 0.7),
];
/// Halfband decimator, odd taps on one side of the centre (79 taps, 105 dB).
const HALFBAND: [f64; 20] = [
    0.317_395_509_45,
    -0.103_388_415_99,
    0.059_229_846_324,
    -0.039_456_335_063,
    0.027_941_637_661,
    -0.020_307_642_452,
    0.014_878_433_04,
    -0.010_870_355_175,
    0.007_860_958_269_9,
    -0.005_593_783_084_3,
    0.003_896_830_794_3,
    -0.002_644_216_800_1,
    0.001_738_331_267_5,
    -0.001_100_119_679_4,
    0.000_664_970_955_02,
    -0.000_379_715_611_37,
    0.000_201_689_147_06,
    -0.000_097_084_718_459,
    0.000_040_434_175_874,
    -0.000_013_607_475_32,
];

fn note_hz(note: f64) -> f64 {
    440.0 * 2.0_f64.powf((note - 69.0) / 12.0)
}

/// Deterministic per-key manufacturing spread in [0, 1).
fn key_spread(note: u8, salt: u32) -> f64 {
    let mut x = (u32::from(note) + 1).wrapping_mul(0x9e37_79b9) ^ salt.wrapping_mul(0x85eb_ca6b);
    x ^= x >> 15;
    x = x.wrapping_mul(0x2c1b_3c6d);
    x ^= x >> 12;
    x = x.wrapping_mul(0x297a_2d39);
    x ^= x >> 15;
    f64::from(x >> 8) / f64::from(1_u32 << 24)
}

/// Fundamental displacement amplitude of a full-velocity strike, gap units.
fn full_amplitude(reed: bool, note: f64) -> f64 {
    let table: &[(f64, f64)] = if reed {
        &REED_AMPLITUDE
    } else {
        &TINE_AMPLITUDE
    };
    if note <= table[0].0 {
        return table[0].1;
    }
    for pair in table.windows(2) {
        if note <= pair[1].0 {
            let t = (note - pair[0].0) / (pair[1].0 - pair[0].0);
            return pair[0].1 * (pair[1].1 / pair[0].1).powf(t);
        }
    }
    table[table.len() - 1].1
}

/// Fundamental amplitude decay in dB/s with the damper lifted.
fn decay_rate(reed: bool, note: f64) -> f64 {
    if reed {
        let x = 3.0 * 2.0_f64.powf((note - 44.0) / 12.5);
        if x > 15.0 {
            15.0 + 0.35 * (x - 15.0)
        } else {
            x
        }
    } else {
        1.7 * 2.0_f64.powf((note - 45.0).max(0.0) / 20.0)
            * 2.0_f64.powf((note - 86.0).max(0.0) / 5.0)
    }
}

/// Normalized pickup transfer. `shape` is `1/sqrt(1+u²)`: the magnetic flux
/// through the coil for a tine tip at lateral position `u` (gap units), and
/// its cube is the reed/electrode-slot capacitance.
#[inline]
fn pickup_shape(u: f64) -> f64 {
    1.0 / (1.0 + u * u).sqrt()
}

/// Peak pickup output of a sinusoidal displacement, used only to level keys.
fn pickup_peak(reed: bool, amplitude: f64, rest: f64) -> f64 {
    let (mut low, mut high, mut slope) = (f64::MAX, f64::MIN, 0.0_f64);
    for i in 0..96 {
        let (sin, cos) = (TAU * f64::from(i) / 96.0).sin_cos();
        let u = rest + amplitude * sin;
        let shape = pickup_shape(u);
        let cube = shape * shape * shape;
        low = low.min(cube);
        high = high.max(cube);
        slope = slope.max((u * cube * amplitude * cos).abs());
    }
    if reed { 0.5 * (high - low) } else { slope }
}

#[derive(Clone, Copy, Default)]
struct Mode {
    re: f64,
    im: f64,
    cos: f64,
    sin: f64,
    gain: f64,
}

struct ElectricVoice {
    modes: [Mode; MODES],
    hammer: [f64; 3],
    hammer_pole: f64,
    strike_left: usize,
    noise: Noise,
    thump: f64,
    thump_decay: f64,
    thump_filter: [f64; 2],
    thump_pole: f64,
    charge: f64,
    charge_pole: f64,
    previous: f64,
    primed: bool,
    rate: f64,
    oversampling: usize,
    p: [f64; 14],
    key_gain: [f64; 2],
    reed: bool,
    note: u8,
    bend: f64,
    velocity: f64,
    amplitude: f64,
    voltage_scale: f64,
    damped: bool,
    loss: f64,
    drag: f64,
    age: usize,
    release_left: usize,
    fade: usize,
    active: bool,
    measured: f64,
    /// Last output and its decaying remainder after the voice is stolen, so
    /// a stolen voice never steps to zero.
    last: f64,
    steal: f64,
    chord: ChordShare,
}
impl ElectricVoice {
    fn new(rate: f64, oversampling: usize) -> Self {
        Self {
            modes: [Mode::default(); MODES],
            hammer: [0.0; 3],
            hammer_pole: 0.0,
            strike_left: 0,
            noise: Noise::new(1),
            thump: 0.0,
            thump_decay: 0.0,
            thump_filter: [0.0; 2],
            thump_pole: 0.0,
            charge: 0.0,
            charge_pole: 0.0,
            previous: 0.0,
            primed: false,
            rate: rate * oversampling as f64,
            oversampling,
            p: std::array::from_fn(|i| PARAMETERS[i].default),
            key_gain: [1.0; 2],
            reed: false,
            note: 60,
            bend: 0.0,
            velocity: 0.0,
            amplitude: 0.0,
            voltage_scale: 1.0,
            damped: false,
            loss: 0.0,
            drag: 1.0,
            age: 0,
            release_left: 0,
            fade: 0,
            active: false,
            measured: 0.0,
            last: 0.0,
            steal: 0.0,
            chord: ChordShare::NONE,
        }
    }
    fn fade_length(&self) -> usize {
        (self.rate * 0.02) as usize
    }
    /// Recomputes modal frequencies, losses and strike gains. Rotations keep
    /// their state, so retuning or damping a ringing note is click-free.
    fn configure_modes(&mut self) {
        let note = f64::from(self.note);
        let cents = (key_spread(self.note, 1) - 0.5) * 2.0;
        let f = note_hz(note + self.bend + (self.p[12] + cents) / 100.0);
        let omega = TAU * f / self.rate;
        self.voltage_scale = 1.0 / omega;
        let reed = self.reed;
        let rate = decay_rate(reed, note) / self.p[3];
        let beat = 0.25 + 0.45 * key_spread(self.note, 2);
        let partner = self.p[2] * if reed { 0.12 } else { 0.3 };
        // (frequency, decay dB/s, pickup-referred strike weight)
        let modes: [(f64, f64, f64); MODES] = if reed {
            let second = 4.5 + 0.5 * key_spread(self.note, 3);
            let short = 400.0 * 2.0_f64.powf((note - 60.0) / 14.0);
            [
                (f, rate, 1.0 - partner),
                (f + 2.0 * beat, rate * 0.8, partner),
                (0.0, 0.0, 0.0),
                (f * second, short, 0.7 / second),
                (f * 16.2, short * 2.5, 0.35 / 16.2),
            ]
        } else {
            let slope = ((note - 76.0) / 15.0).clamp(0.0, 1.0);
            let second = 7.35 - 1.05 * slope + 0.12 * (key_spread(self.note, 3) - 0.5);
            let bell = 50.0 * 2.0_f64.powf((note - 62.0) / 7.0).clamp(0.4, 12.0);
            let bell_weight = 10.0_f64.powf((key_spread(self.note, 6) - 0.5) * 0.6);
            let sub = 0.43 + 0.08 * key_spread(self.note, 4);
            [
                (f, rate, 1.0 - partner),
                (f + beat, rate * 0.75, partner),
                (f * sub, 200.0, 0.035 / sub),
                (f * second, bell, bell_weight / second),
                (f * 20.5, bell * 2.5, 0.6 / 20.5),
            ]
        };
        let damper = if self.damped {
            // Felt on the vibrating element: every mode is quenched, upper
            // modes first; heavier bass tines and reeds take longer to stop.
            60.0 / (1.2 * self.p[10] * (130.0 / f).powf(0.3).clamp(0.7, 1.5))
        } else {
            0.0
        };
        let pole = self.hammer_pole;
        let response =
            |w: f64| ((1.0 - pole) / (1.0 - 2.0 * pole * w.cos() + pole * pole).sqrt()).powi(3);
        let unit = self.amplitude / response(omega);
        self.loss = if self.damped {
            0.0
        } else {
            rate * if reed { 0.8 } else { 0.35 }
        };
        for (i, (mode, (hz, loss, weight))) in self.modes.iter_mut().zip(modes).enumerate() {
            let audible = hz > 0.0 && hz < self.rate / self.oversampling as f64 * 0.42;
            let loss = loss.max(damper * if i < 2 { 1.0 } else { 2.0 });
            let radius = 10.0_f64.powf(-loss / (20.0 * self.rate));
            let (sin, cos) = (TAU * hz / self.rate).sin_cos();
            mode.cos = radius * cos;
            mode.sin = radius * sin;
            mode.gain = if audible { unit * weight } else { 0.0 };
        }
    }
    /// Adds this voice to `bus`, one entry per internal (oversampled) sample.
    fn render(&mut self, rest: f64, inverse_gap: f64, bus: &mut [f64; 2]) {
        if !self.active {
            return;
        }
        let mut last = 0.0;
        for slot in bus.iter_mut().take(self.oversampling) {
            let force = if self.strike_left > 0 {
                self.strike_left -= 1;
                let pole = self.hammer_pole;
                let mut x = if self.age == 0 { 1.0 } else { 0.0 };
                for state in &mut self.hammer {
                    *state = pole * *state + (1.0 - pole) * x;
                    x = *state;
                }
                x
            } else {
                0.0
            };
            if self.age & 31 == 0 {
                // Losses grow with excursion (air drag, clamp friction): loud
                // notes shed their bark faster than the linear decay alone.
                let [a, b, ..] = self.modes;
                let excursion = (a.re + b.re).hypot(a.im + b.im);
                self.drag = 10.0_f64.powf(-self.loss * excursion / (20.0 * self.rate));
            }
            self.age += 1;
            for mode in &mut self.modes[..2] {
                mode.re *= self.drag;
                mode.im *= self.drag;
            }
            let mut x = 0.0;
            for mode in &mut self.modes {
                let re = mode.cos * mode.re - mode.sin * mode.im + force * mode.gain;
                mode.im = mode.sin * mode.re + mode.cos * mode.im;
                mode.re = re;
                x += mode.im;
            }
            let shape = pickup_shape(rest + x * inverse_gap);
            let mut out = if self.reed {
                // Polarized capacitive pickup into a high-impedance input:
                // the voltage follows the capacitance above the RC corner.
                let capacitance = shape * shape * shape;
                if !self.primed {
                    self.charge = capacitance;
                }
                self.charge = capacitance + self.charge_pole * (self.charge - capacitance);
                capacitance - self.charge
            } else {
                // Faraday induction: voltage is the time derivative of flux,
                // referred to the fundamental so keys keep a common scale.
                if !self.primed {
                    self.previous = shape;
                }
                let voltage = (shape - self.previous) * self.voltage_scale;
                self.previous = shape;
                voltage
            };
            self.primed = true;
            out *= self.key_gain[usize::from(self.reed)];
            if self.thump > 1e-7 {
                // Key-bed and damper-felt knock, microphonically coupled.
                let mut x = self.noise.sample() * self.thump;
                self.thump *= self.thump_decay;
                for state in &mut self.thump_filter {
                    *state = x + self.thump_pole * (*state - x);
                    x = *state;
                }
                out += x;
            }
            if self.release_left > 0 {
                self.release_left -= 1;
                if self.release_left == 0 {
                    self.fade = self.fade_length();
                }
            } else if self.fade > 0 {
                self.fade -= 1;
                out *= self.fade as f64 / self.fade_length() as f64;
                if self.fade == 0 {
                    self.reset();
                    return;
                }
            }
            out *= self.chord.gain();
            if self.steal != 0.0 {
                out += self.steal;
                self.steal *= 0.999;
                if self.steal.abs() < 1e-9 {
                    self.steal = 0.0;
                }
            }
            *slot += out;
            last = out;
        }
        self.last = last;
        self.measured = self.measured * 0.999 + last.abs() * 0.001;
        self.chord.track(self.measured);
        if self.age & 0xff == 0 && self.fade == 0 && self.release_left == 0 {
            let energy: f64 = self.modes.iter().map(|m| m.re * m.re + m.im * m.im).sum();
            if energy < 1e-12 && self.strike_left == 0 {
                self.fade = self.fade_length();
            }
        }
    }
    fn knock(&mut self, level: f64, seconds: f64, cutoff: f64) {
        self.thump = self.thump.max(level);
        self.thump_decay = (-1.0 / (seconds * self.rate)).exp();
        self.thump_pole = (-TAU * cutoff / self.rate).exp();
    }
}
impl Voice for ElectricVoice {
    fn start(&mut self, note: u8, velocity: u8) {
        let carried = if self.active { self.last } else { 0.0 };
        self.reset();
        self.steal = carried;
        self.note = note.min(127);
        self.reed = self.p[0] >= 0.5;
        let strike = f64::from(velocity.min(127)) / 127.0;
        self.velocity = strike;
        self.chord.begin(
            &CHORD_COST[usize::from(self.reed)],
            f64::from(self.note),
            strike,
        );
        let reed = self.reed;
        let key = f64::from(self.note);
        let f = note_hz(key);
        let exponent = self.p[11];
        self.amplitude = full_amplitude(reed, key)
            * strike.powf(exponent)
            * (0.94 + 0.12 * key_spread(self.note, 5));
        // Felt/neoprene compression: the contact shortens with hammer speed,
        // with tip hardness and toward the lighter treble hammers.
        // The light tip leaves after a fixed fraction of the period, so the
        // overtone "bell" keeps a similar share in every register.
        let contact = (if reed { 0.7 } else { 0.5 } / (TAU * f)).min(0.003)
            * 2.0_f64.powf(1.0 - 2.0 * self.p[1])
            / (0.8 + 0.3 * strike.sqrt());
        self.hammer_pole = (-1.0 / (contact * self.rate).max(0.5)).exp();
        self.strike_left = (contact * self.rate * 30.0) as usize + 8;
        self.charge_pole = (-TAU * 150.0 / self.rate).exp();
        self.noise = Noise::new(0x51ed_270b ^ (u32::from(self.note) << 8) ^ u32::from(velocity));
        self.knock(0.004 * strike.powf(1.5), 0.006, 700.0);
        self.configure_modes();
        self.active = true;
    }
    fn release(&mut self) {
        if !self.active || self.damped {
            return;
        }
        self.damped = true;
        self.configure_modes();
        let f = note_hz(f64::from(self.note));
        let scale = (130.0 / f).powf(0.3).clamp(0.7, 1.5);
        self.release_left = (self.rate * 2.6 * self.p[10] * scale).max(1.0) as usize;
        let ringing = self.modes[0].re.hypot(self.modes[0].im) / self.amplitude.max(1e-9);
        self.knock(
            0.0012 * (0.25 + ringing.min(1.0)) * self.velocity.sqrt(),
            0.012,
            350.0,
        );
    }
    fn reset(&mut self) {
        for mode in &mut self.modes {
            mode.re = 0.0;
            mode.im = 0.0;
        }
        self.hammer = [0.0; 3];
        self.strike_left = 0;
        self.thump = 0.0;
        self.thump_filter = [0.0; 2];
        self.charge = 0.0;
        self.previous = 0.0;
        self.primed = false;
        self.damped = false;
        self.drag = 1.0;
        self.age = 0;
        self.release_left = 0;
        self.fade = 0;
        self.measured = 0.0;
        self.last = 0.0;
        self.steal = 0.0;
        self.active = false;
    }
    fn active(&self) -> bool {
        self.active
    }
    fn level(&self) -> f64 {
        self.measured
    }
    fn chord(&mut self) -> Option<&mut ChordShare> {
        Some(&mut self.chord)
    }
}

/// Chord budget tables, one per model.
/// Source: tools/chord/calibrate.py on the raw chord peaks in
/// reports/gates/boundsfix-chord-RED-models-at-27dc2a35.log (ten notes) and
/// boundsfix-chord-raw-subsets-at-27dc2a35.log (one to eight notes), target 0.94.
const CHORD_COST: [ChordTable; 2] = [
    ChordTable {
        exponent: 2.0,
        cost: [
            0.5063, 0.3300, 0.4832, 0.5133, 0.4836, 0.4225, 0.3516, 0.3516,
        ],
    },
    ChordTable {
        exponent: 2.0,
        cost: [
            0.2376, 0.3117, 0.3115, 0.3207, 0.3657, 0.2619, 0.1989, 0.1989,
        ],
    },
];

/// Symmetric 79-tap halfband 2:1 decimator shared by all voices.
struct Decimator {
    history: [f64; 128],
    position: usize,
}
impl Decimator {
    const CENTRE: usize = 39;
    fn new() -> Self {
        Self {
            history: [0.0; 128],
            position: 0,
        }
    }
    fn reset(&mut self) {
        self.history = [0.0; 128];
    }
    fn process(&mut self, pair: [f64; 2]) -> f64 {
        for sample in pair {
            self.position = (self.position + 1) & 127;
            self.history[self.position] = sample;
        }
        let at = |back: usize| self.history[(self.position + 128 - back) & 127];
        let mut out = 0.5 * at(Self::CENTRE);
        for (i, tap) in HALFBAND.iter().enumerate() {
            let offset = 2 * i + 1;
            out += tap * (at(Self::CENTRE - offset) + at(Self::CENTRE + offset));
        }
        out
    }
}

/// Thirty-two-voice physical electric piano, with preamp and tremolo.
pub struct Epiano {
    voices: VoicePool<ElectricVoice, 32>,
    p: [f64; 14],
    rate: f64,
    oversampling: usize,
    key_gain: [[f64; 128]; 2],
    decimator: Decimator,
    dc: DcBlocker,
    tone: [Biquad; 2],
    rest: f64,
    inverse_gap: f64,
    smoothing: f64,
    tail: usize,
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
        // The pickup nonlinearity always runs at 88.2 kHz or above so its
        // harmonics alias equally little at every host rate.
        let oversampling = if rate < 70_000.0 { 2 } else { 1 };
        let key_gain = std::array::from_fn(|model| {
            std::array::from_fn(|note| {
                let reed = model == 1;
                let key = note as f64;
                let rest = if reed { 0.8 } else { 0.6 };
                let peak = pickup_peak(reed, full_amplitude(reed, key), rest);
                let tilt = 10.0_f64.powf(-0.08 * (key - 72.0).max(0.0) / 20.0);
                tilt * if reed { 0.165 } else { 0.265 } / peak
            })
        });
        let mut piano = Self {
            voices: VoicePool::new(|| ElectricVoice::new(rate, oversampling)),
            p: std::array::from_fn(|i| PARAMETERS[i].default),
            rate,
            oversampling,
            key_gain,
            decimator: Decimator::new(),
            dc: DcBlocker::new(8.0, rate * oversampling as f64),
            tone: [Biquad::lowpass(rate, 1000.0, 0.7); 2],
            rest: 0.0,
            inverse_gap: 1.0,
            smoothing: 1.0 - (-1.0 / (0.015 * rate)).exp(),
            tail: 0,
            phase: 0.0,
            bend_value: 8192,
            bend_range: 2,
            modulation: 0.0,
            pressure: 0.0,
        };
        piano.voice_tone();
        let (rest, inverse_gap) = piano.pickup_targets();
        piano.rest = rest;
        piano.inverse_gap = inverse_gap;
        piano
    }
    fn bend(&self) -> f64 {
        (f64::from(self.bend_value) - 8192.0) / 8192.0 * f64::from(self.bend_range)
    }
    fn reed(&self) -> bool {
        self.p[0] >= 0.5
    }
    /// Pickup rest offset and inverse gap, both in units of the nominal gap.
    fn pickup_targets(&self) -> (f64, f64) {
        let rest = self.p[4] * (1.0 + 0.15 * self.pressure) * if self.reed() { 1.6 } else { 1.2 };
        (rest, 0.55 / self.p[5])
    }
    /// Output-stage bandwidth: harp/preamp for the tine piano, the small
    /// built-in amplifier and speakers for the reed piano.
    fn voice_tone(&mut self) {
        let internal = self.rate * self.oversampling as f64;
        let (cutoff, q) = if self.reed() {
            (6_500.0, 0.6)
        } else {
            (10_500.0, 0.6)
        };
        self.tone = [
            Biquad::lowpass(internal, cutoff, q),
            Biquad::lowpass(internal, cutoff * 1.6, 0.7),
        ];
    }
    fn flush(&mut self) {
        self.decimator.reset();
        self.dc.reset();
        for filter in &mut self.tone {
            filter.reset();
        }
        self.tail = 0;
    }
    fn bus(&mut self, sample: f64) -> f64 {
        let drive = self.p[9];
        let mut y = sample;
        if drive > 0.0 {
            // Summed-signal preamplifier with asymmetric soft saturation and
            // fixed headroom; exactly linear at zero drive.
            let gain = 1.0 + 6.0 * drive;
            let x = y * 4.0 * gain;
            let bend = if x > 0.0 { x } else { -0.7 * x };
            y = x / ((1.0 + drive * bend) * gain.sqrt() * 4.0);
        }
        y = self.dc.process(y);
        for filter in &mut self.tone {
            y = filter.process(y);
        }
        y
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
        let value =
            if i == 0 { value.round() } else { value }.clamp(PARAMETERS[i].min, PARAMETERS[i].max);
        let changed = self.p[i] != value;
        self.p[i] = value;
        if i == 0 && changed {
            self.voice_tone();
        }
        self.voices.for_each_mut(|v| {
            // Model, strike and contact geometry are latched at the strike;
            // mechanical losses and tuning follow automation while ringing.
            if i != 0 {
                v.p[i] = self.p[i];
            }
            if v.active && matches!(i, 2 | 3 | 10 | 12) {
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
        let index = usize::from(note.min(127));
        let key_gain = [self.key_gain[0][index], self.key_gain[1][index]];
        if !self.voices.active() && self.tail == 0 {
            let (rest, inverse_gap) = self.pickup_targets();
            self.rest = rest;
            self.inverse_gap = inverse_gap;
        }
        self.voices.note_on_with(note, velocity, scope, |v| {
            v.p = self.p;
            v.bend = bend;
            v.key_gain = key_gain;
        });
    }
    fn note_off_scoped(&mut self, note: u8, scope: u8) {
        self.voices.note_off(note, scope);
    }
    fn control_change_scoped(&mut self, controller: u8, value: u8, scope: u8) {
        match controller {
            1 => self.modulation = f64::from(value.min(127)) / 127.0,
            64 => self.voices.sustain(scope, value >= 64),
            120 | 123 => {
                self.voices.all_notes_off(scope);
                if !self.voices.active() {
                    // Nothing is left to mask the output stage: cut it too.
                    self.flush();
                }
            }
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
        self.flush();
        self.phase = 0.0;
    }
    fn process_frame(&mut self, left: &mut f32, right: &mut f32) {
        self.voices.settle_chord();
        let tail = (self.rate * 0.03) as usize;
        if self.voices.active() {
            self.tail = tail;
        } else if self.tail == 0 {
            return;
        } else {
            self.tail -= 1;
            if self.tail == 0 {
                // Flush the shared output stage so silence is exact.
                self.flush();
                return;
            }
        }
        let (rest, inverse_gap) = self.pickup_targets();
        self.rest += self.smoothing * (rest - self.rest);
        self.inverse_gap += self.smoothing * (inverse_gap - self.inverse_gap);
        let (rest, inverse_gap) = (self.rest, self.inverse_gap);
        let mut bus = [0.0; 2];
        self.voices
            .for_each_mut(|v| v.render(rest, inverse_gap, &mut bus));
        let mut sum = if self.oversampling == 2 {
            let pair = [self.bus(bus[0]), self.bus(bus[1])];
            self.decimator.process(pair)
        } else {
            self.bus(bus[0])
        };
        sum *= self.p[13] * (self.tail as f64 / tail as f64).min(1.0);
        let depth = (self.p[7] + self.modulation * 0.6).min(1.0);
        let (l, r) = if self.reed() {
            // Single-channel amplitude tremolo; width only offsets the phase
            // of the second output by up to a quarter cycle.
            (self.phase.sin(), (self.phase + 0.5 * PI * self.p[8]).sin())
        } else {
            // Suitcase-style vibrato: a rounded square wave alternating the
            // two channels.
            let shape = |phase: f64| (2.5 * phase.sin()).tanh() / 2.5_f64.tanh();
            (shape(self.phase), shape(self.phase + PI * self.p[8]))
        };
        self.phase = (self.phase + TAU * self.p[6] / self.rate) % TAU;
        *left += (sum * (1.0 - depth * 0.5 * (1.0 + l))) as f32;
        *right += (sum * (1.0 - depth * 0.5 * (1.0 + r))) as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::super::PhysicalModel;
    use super::*;

    /// Restored from the model before the rewrite. The old form drove
    /// `pickup_flux` and two biquads; neither exists any more, so the same
    /// measurement is made on what replaced them: the pickup nonlinearity
    /// (`pickup_shape`, its cube for the reed, differentiated for the tine)
    /// run at twice the rate through the halfband `Decimator`, against the
    /// same nonlinearity run at 48 kHz. A 9 kHz tine puts its third harmonic
    /// at 27 kHz, which folds to 21 kHz at 48 kHz. The criterion is unchanged:
    /// oversampling must lower the folded line by more than 10 dB.
    #[test]
    fn pickup_oversampling_reduces_folded_third_harmonic() {
        fn alias(reed: bool, oversampling: usize) -> f64 {
            let rate = 48_000.0 * oversampling as f64;
            let mut decimator = Decimator::new();
            let (mut re, mut im, mut previous) = (0.0, 0.0, 0.0);
            // Coherent one-second analysis after a 100 ms warm-up.
            for i in 0..52_800 {
                let mut pair = [0.0; 2];
                for (sub, slot) in pair.iter_mut().enumerate().take(oversampling) {
                    let time = (i * oversampling + sub) as f64 / rate;
                    let shape = pickup_shape(0.5 + 0.9 * (TAU * 9000.0 * time).sin());
                    *slot = if reed {
                        shape * shape * shape
                    } else {
                        let flux = shape;
                        let voltage = (flux - previous) * rate / (TAU * 9000.0);
                        previous = flux;
                        voltage
                    };
                }
                let y = if oversampling == 2 {
                    decimator.process(pair)
                } else {
                    pair[0]
                };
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
            assert!(native > 1.0e-4, "the test tone must fold at 1x: {native}");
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
            // The cut voice leaves only the linear tail of the shared output
            // stage (decimator latency, DC blocker, amplifier bandwidth): it
            // must stay below the voice's own level and settle to the 8 Hz DC
            // blocker's residue (below -66 dBFS) within 20 ms.
            for frame in 0..4800 {
                let (mut l, mut r, mut bl, mut br) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
                a.process_frame(&mut l, &mut r);
                b.process_frame(&mut bl, &mut br);
                let limit = match frame {
                    0..48 => 0.3,
                    48..960 => 0.02,
                    _ => 5e-4,
                };
                assert!(
                    (l - bl).abs() < limit && (r - br).abs() < limit,
                    "frame={frame} {l} {bl}"
                );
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
}
