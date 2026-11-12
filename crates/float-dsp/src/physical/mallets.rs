//! Struck bars, tubes and tongues as measured partial tables on a [`ModeBank`].
//!
//! Every partial is one damped resonator, so its frequency and decay time are
//! exact at every sample rate and nothing can alias. Ratios, strike levels and
//! decay times come from recordings of each instrument. The mallet is a force
//! pulse whose duration shrinks with velocity, which sets how much of each
//! partial a blow excites; the strike position weights the flexural modes by
//! their shape. Marimba and vibraphone fundamentals are radiated mostly by a
//! resonator tube that takes several periods to fill, and the vibraphone motor
//! shutters that tube only.
use super::PhysicalModel;
use super::core::{ChordShare, ChordTable};
use super::modal::{Mode, ModeBank, hash01, interpolate};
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

const CAPACITY: usize = 32;
const TICK: usize = 32;
const TOP_HZ: f64 = 20_000.0;
const C4: f64 = 261.625_565;
const C6: f64 = 1_046.502_26;
/// Seconds after note-off by which an undamped bar is faded out.
const RING: [f64; 5] = [7.0, 18.0, 14.0, 28.0, 6.0];

#[derive(Clone, Copy, Default)]
struct Partial {
    /// Frequency over the nominal pitch.
    ratio: f64,
    /// Fortissimo level in dB against the first partial, at the reference note.
    level: f64,
    /// Time to decay by 60 dB, seconds.
    t60: f64,
    /// Flexural mode number for the strike-position weight; 0 ignores position.
    order: usize,
    /// Whether the resonator tube radiates this partial.
    tube: bool,
}

/// One instrument's partials and striker for one note.
struct Layout {
    partials: [Partial; 16],
    count: usize,
    /// Pitch at which the level table was measured, Hz.
    reference: f64,
    /// Fortissimo contact time at the reference pitch, seconds.
    contact_reference: f64,
    /// Fortissimo contact time at this note, seconds.
    contact: f64,
    /// Contact time grows as velocity^-exponent.
    exponent: f64,
    /// Fortissimo amplitude of the first partial.
    level: f64,
    /// Each partial is a slightly split pair (tube out of round).
    doubled: bool,
    /// Share of the tube-coupled partial radiated by the bar itself.
    direct: f64,
    /// Time constant of the resonator tube filling, seconds.
    buildup: f64,
}

impl Layout {
    fn push(&mut self, ratio: f64, level: f64, t60: f64, order: usize, tube: bool) {
        self.partials[self.count] = Partial {
            ratio,
            level,
            t60,
            order,
            tube,
        };
        self.count += 1;
    }
}

/// Partial tables fitted to the reference recordings (University of Iowa MIS
/// marimba, vibraphone and bells; VSCO-2 CE tubular bells; a Commons kalimba
/// recording). Numbers are quoted in `reports/mallets.md`.
fn layout(model: usize, pitch: f64, f: f64) -> Layout {
    let mut l = Layout {
        partials: [Partial::default(); 16],
        count: 0,
        reference: C4,
        contact_reference: 0.2e-3,
        contact: 0.2e-3,
        exponent: 0.7,
        level: 0.1,
        doubled: false,
        direct: 1.0,
        buildup: 0.0,
    };
    match model {
        0 => {
            // Rosewood bar over a tube. The fundamental lasts 5.7 s at C2 and
            // 0.5 s at C6; wood damps the tuned overtones (4f, 10f) within a
            // fraction of a second, faster the higher their absolute frequency.
            let t1 = interpolate(
                &[
                    (36.0, 5.7),
                    (48.0, 3.3),
                    (60.0, 1.35),
                    (72.0, 0.98),
                    (84.0, 0.51),
                    (95.0, 0.29),
                ],
                pitch,
            );
            let upper = |ratio: f64| (0.40 * (1000.0 / (f * ratio)).powf(1.1)).min(t1);
            l.push(1.0, 0.0, t1, 1, true);
            l.push(4.0, -12.0, upper(4.0), 2, false);
            // 9.942 measured on the Iowa MIS marimba at C4.
            l.push(9.942, -5.0, upper(10.0), 3, false);
            l.push(19.2, -14.0, upper(19.2), 4, false);
            l.push(30.5, -22.0, upper(30.5), 5, false);
            // Torsional mode near 3f (measured -25 dB, 0.6 s at C4).
            l.push(3.0, -25.0, (1.5 * upper(3.0)).min(t1), 0, false);
            l.contact = 0.2e-3 * (C4 / f).sqrt();
            // 0.15 before the chord budget; raised 1.30 times with the
            // chord costs to recover level lost in the rewrite. A strummed
            // C3 major chord reached 1.17 at 1.9 times and 0.976 at 1.4.
            l.level = 0.1950;
            l.direct = 0.35;
            l.buildup = 0.012 * (C4 / f).sqrt();
        }
        1 => {
            // Aluminium bar: the fundamental rings 12-28 s, 4f for seconds,
            // 10f starts as loud as the fundamental and lasts about 0.5 s.
            // C3 has no usable partial fit; its 27.5 s is the two-window RMS
            // T60 of the Iowa MIS recording (reports/bounds-evidence).
            let t1 = interpolate(
                &[
                    (48.0, 27.5),
                    (60.0, 19.3),
                    (72.0, 15.4),
                    (84.0, 14.0),
                    (89.0, 11.8),
                ],
                pitch,
            );
            l.push(1.0, 0.0, t1, 1, true);
            l.push(
                4.0,
                -16.0,
                (5.0 * (1000.0 / (4.0 * f)).powf(1.5)).min(8.0),
                2,
                false,
            );
            l.push(10.0, -1.0, (0.9 * 1500.0 / (10.0 * f)).min(3.0), 3, false);
            l.push(18.6, -14.0, (0.5 * 1500.0 / (18.6 * f)).min(2.0), 4, false);
            l.push(29.5, -22.0, (0.4 * 1500.0 / (29.5 * f)).min(1.5), 5, false);
            l.contact_reference = 0.25e-3;
            l.contact = 0.25e-3 * (C4 / f).sqrt();
            // 0.118 before the chord budget; raised 1.19 times with the
            // chord costs to recover level lost in the rewrite.
            l.level = 0.1404;
            l.direct = 0.35;
            l.buildup = 0.006 * (C4 / f).sqrt();
        }
        2 => {
            // Steel bar. Measured overtones at C6 sit at 3.13, 6.21, 9.72 and
            // 14.03 times the fundamental (2.86 for the second partial at B7),
            // above the thin-bar values because the bars are thick. The clang
            // partials outweigh the fundamental at the strike and are gone
            // within 0.2-0.9 s while the fundamental rings for 3-12 s.
            let t1 = interpolate(
                &[
                    (60.0, 13.0),
                    (72.0, 12.0),
                    // Fundamental T60 fitted on the Iowa MIS bells: G5 7.93 s,
                    // C6 9.27 s, G6 16.8 s, G7 3.33 s, B7 3.13 s. The bars are
                    // not a smooth series; G6 rings twice as long as C6.
                    (79.0, 7.93),
                    (84.0, 9.3),
                    (91.0, 16.8),
                    (103.0, 3.33),
                    (107.0, 3.1),
                ],
                pitch,
            );
            let squeeze = glockenspiel_second(pitch) / 3.13;
            let longer = (C6 / f).sqrt();
            l.push(1.0, 0.0, t1, 1, false);
            l.push(3.13 * squeeze, -13.0, (0.75 * longer).min(t1), 2, false);
            l.push(6.21 * squeeze, 6.0, (0.2 * longer).min(t1), 3, false);
            l.push(9.72 * squeeze, 0.0, (0.34 * longer).min(t1), 4, false);
            l.push(14.03 * squeeze, -5.0, (0.6 * longer).min(t1), 5, false);
            l.reference = C6;
            l.contact_reference = 0.07e-3;
            l.contact = 0.07e-3 * (C6 / f).powf(0.3);
            // 0.044 before the chord budget; raised 1.39 times with the
            // chord costs to recover level lost in the rewrite.
            l.level = 0.0612;
        }
        3 => {
            // Chime tube. Modes four to six lie near 2 : 3 : 4 and are heard as
            // the strike note an octave below mode four. The measured ratios
            // fall below the thin-tube series from the sixth mode upwards, and
            // the decay time follows absolute frequency: about 22 s below
            // 800 Hz, then falling with the square of frequency.
            const RATIOS: [f64; 14] = [
                0.2239, 0.617, 1.22, 2.0, 2.97, 4.09, 5.36, 6.76, 8.29, 9.91, 11.63, 13.43, 15.3,
                17.22,
            ];
            const LEVELS: [f64; 14] = [
                -22.0, -16.0, -6.0, 0.0, 6.0, 6.0, 4.0, 4.0, 8.0, 8.0, 2.0, 0.0, -10.0, -11.0,
            ];
            // Mode four comes first so that it is the level reference.
            for i in [3, 0, 1, 2, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13] {
                let hz = f * RATIOS[i];
                let t60 = (11.3 * (1070.0 / hz).powi(2)).clamp(0.15, 24.0);
                l.push(RATIOS[i], LEVELS[i], t60, i + 1, false);
            }
            l.contact_reference = 0.25e-3;
            l.contact = 0.25e-3;
            l.exponent = 0.5;
            // 0.009 before the chord budget; raised 2.30 times with the
            // chord costs to recover level lost in the rewrite.
            l.level = 0.0207;
            l.doubled = true;
        }
        _ => {
            // Clamped steel tongue: overtones at 6.27 and 17.55 times the
            // fundamental die within 0.3 s; the soundbox adds a weak octave.
            let t1 = interpolate(
                &[
                    (36.0, 3.2),
                    (48.0, 2.8),
                    (60.0, 2.3),
                    (72.0, 1.8),
                    (84.0, 1.2),
                ],
                pitch,
            );
            let shorter = (C4 / f).sqrt();
            l.push(1.0, 0.0, t1, 1, false);
            // 6.4115 measured on the kalimba recording at C4; the ideal
            // clamped bar gives 6.267.
            l.push(6.4115, -3.0, (0.3 * shorter).min(t1), 2, false);
            l.push(17.55, -14.0, (0.08 * shorter).min(t1), 3, false);
            l.push(34.39, -26.0, (0.04 * shorter).min(t1), 4, false);
            l.push(2.0, -13.0, (1.0_f64).min(t1), 0, false);
            l.contact_reference = 0.5e-3;
            l.contact = 0.5e-3 * (C4 / f).powf(0.3);
            l.exponent = 0.4;
            // 0.08 before the chord budget; raised 1.68 times with the
            // chord costs to recover level lost in the rewrite.
            l.level = 0.1344;
        }
    }
    l
}

/// Second-partial ratio of a glockenspiel bar at a MIDI pitch.
fn glockenspiel_second(pitch: f64) -> f64 {
    // Measured on the Iowa MIS bells: G5 3.202, C6 3.125, G6 3.008, G7 2.879,
    // B7 2.864 (reports/bounds-evidence/bounds_extra.py).
    interpolate(
        &[
            (79.0, 3.202),
            (84.0, 3.13),
            (91.0, 3.008),
            (103.0, 2.879),
            (107.0, 2.864),
        ],
        pitch,
    )
}

/// Relative displacement of flexural mode `order` at point `x` along the bar.
fn shape(model: usize, order: usize, x: f64) -> f64 {
    let n = order as f64;
    if model == 4 {
        // Clamped at 0, free at 1.
        ((n - 0.5) * PI * x).sin().abs()
    } else {
        // Free at both ends: symmetric and antisymmetric modes alternate.
        let a = (n + 0.5) * PI * (x - 0.5);
        if order % 2 == 1 {
            a.cos().abs()
        } else {
            a.sin().abs()
        }
    }
}

struct Bar {
    bank: ModeBank,
    rate: f64,
    controls: [f64; 12],
    model: usize,
    bend_ratio: f64,
    ratio: f64,
    tick: usize,
    delay: usize,
    build: f64,
    build_rate: f64,
    tube: (f64, f64),
    motor: bool,
    releasing: bool,
    release_left: usize,
    fade: usize,
    last: (f64, f64),
    steal: (f64, f64),
    steal_decay: f64,
    measured: f64,
    chord: ChordShare,
    active: bool,
}

impl Bar {
    fn new(rate: f64) -> Self {
        Self {
            bank: ModeBank::new(CAPACITY),
            rate,
            controls: std::array::from_fn(|i| PARAMETERS[i].default),
            model: 0,
            bend_ratio: 1.0,
            ratio: 1.0,
            tick: 0,
            delay: 0,
            build: 0.0,
            build_rate: 1.0,
            tube: (0.0, 0.0),
            motor: false,
            releasing: false,
            release_left: 0,
            fade: 1,
            last: (0.0, 0.0),
            steal: (0.0, 0.0),
            steal_decay: (-1.0 / (0.002 * rate)).exp(),
            measured: 0.0,
            chord: ChordShare::NONE,
            active: false,
        }
    }

    fn maintain(&mut self) {
        if (self.bend_ratio - self.ratio).abs() > 1.0e-9 {
            self.ratio = self.bend_ratio;
            self.bank.retune(self.ratio);
        }
        self.bank.trim(1.0e-9);
        self.measured = f64::from(self.bank.level());
        self.chord.track(self.measured.sqrt());
        // A voice taken by a note with no audible partial still has to
        // finish fading out the sound it replaced.
        if self.bank.is_empty() && self.steal == (0.0, 0.0) {
            self.reset();
        }
    }

    /// One stereo sample. `motor` is the vibraphone shutter opening per side.
    fn sample(&mut self, motor: (f64, f64)) -> (f64, f64) {
        if !self.active {
            return (0.0, 0.0);
        }
        if self.delay > 0 {
            self.delay -= 1;
            let carried = self.steal;
            self.steal.0 *= self.steal_decay;
            self.steal.1 *= self.steal_decay;
            self.last = carried;
            return carried;
        }
        if self.tick == 0 {
            self.maintain();
            if !self.active {
                return (0.0, 0.0);
            }
        }
        self.tick = (self.tick + 1) % TICK;
        let frame = self.bank.step(0.0);
        // The air column needs several periods to fill.
        self.build += (1.0 - self.build) * self.build_rate;
        let column = f64::from(frame.tap_a) * self.build;
        let (open_left, open_right) = if self.motor { motor } else { (1.0, 1.0) };
        let mut left = f64::from(frame.left) + column * self.tube.0 * open_left;
        let mut right = f64::from(frame.right) + column * self.tube.1 * open_right;
        if self.releasing {
            self.release_left -= 1;
            if self.release_left == 0 {
                self.reset();
                return (0.0, 0.0);
            }
            if self.release_left < self.fade {
                let gain = self.release_left as f64 / self.fade as f64;
                left *= gain;
                right *= gain;
            }
        }
        left *= self.chord.gain();
        right *= self.chord.gain();
        if self.steal.0 != 0.0 || self.steal.1 != 0.0 {
            left += self.steal.0;
            right += self.steal.1;
            self.steal.0 *= self.steal_decay;
            self.steal.1 *= self.steal_decay;
            if self.steal.0.abs() + self.steal.1.abs() < 1.0e-9 {
                self.steal = (0.0, 0.0);
            }
        }
        self.last = (left, right);
        (left, right)
    }
}

/// Chord budget tables, one per model.
/// Source: tools/chord/calibrate.py on the raw chord peaks in
/// reports/gates/boundsfix-chord-RED-models-at-27dc2a35.log (ten notes) and
/// boundsfix-chord-raw-subsets-at-27dc2a35.log (one to eight notes), target 0.94.
/// The costs follow the models' levels: each table is the calibrated one
/// times the factor its model's `level` was raised by (1.3, 1.19, 1.39, 2.3,
/// 1.68), chosen so that no single velocity-127 note costs more than 1 and,
/// for the marimba, so that strummed chords stay inside full scale.
const CHORD_COST: [ChordTable; 5] = [
    ChordTable {
        exponent: 2.0,
        cost: [
            0.6790, 0.4846, 0.3877, 0.3735, 0.3527, 0.3345, 0.2451, 0.2864,
        ],
    },
    ChordTable {
        exponent: 1.8,
        cost: [
            0.6469, 0.4633, 0.4294, 0.2898, 0.2986, 0.2428, 0.2010, 0.2722,
        ],
    },
    ChordTable {
        exponent: 2.0,
        cost: [
            0.9977, 0.7477, 0.6559, 0.4270, 0.4499, 0.5324, 0.1925, 0.1925,
        ],
    },
    ChordTable {
        exponent: 1.4,
        cost: [
            1.0391, 0.9034, 0.7415, 0.4446, 0.1962, 0.0796, 0.0242, 0.0242,
        ],
    },
    ChordTable {
        exponent: 2.0,
        cost: [
            0.7194, 0.7268, 0.5346, 0.5205, 0.3829, 0.3199, 0.1623, 0.1623,
        ],
    },
];

impl Voice for Bar {
    fn start(&mut self, note: u8, velocity: u8) {
        // A reused voice hands its last output to a short fade instead of
        // dropping to zero.
        let carried = self.last;
        self.reset();
        self.steal = carried;

        let model = (self.controls[0].round() as usize).min(4);
        self.model = model;
        let pitch = f64::from(note.min(127)) + self.controls[10] / 100.0;
        let f = 440.0 * 2.0_f64.powf((pitch - 69.0) / 12.0);
        let l = layout(model, pitch, f);
        let v = f64::from(velocity.clamp(1, 127)) / 127.0;

        // The striker's felt, yarn or rubber stiffens as it is compressed, so
        // a harder blow is a shorter force pulse. A pulse of duration tau
        // excites a mode at frequency f with weight exp(-1.4 (f tau)^2).
        let tau = l.contact * v.powf(-l.exponent) * 2.0_f64.powf(1.0 - 2.0 * self.controls[1]);
        let pulse = |x: f64| (-1.4 * x * x).exp();
        let strike = v.powf(1.25 * self.controls[9]) * l.level;
        let width = self.controls[8];
        let pan = ((pitch - 60.0) / 36.0).clamp(-1.0, 1.0) * width;
        let resonator = self.controls[4] / 0.6;
        let position = self.controls[2];

        // (frequency, amplitude, T60, tube share, side)
        let mut modes = [(0.0_f64, 0.0_f64, 0.0_f64, false, 0.0_f64); CAPACITY];
        let mut count = 0;
        for (i, p) in l.partials[..l.count].iter().enumerate() {
            let hz = f * p.ratio;
            if hz > TOP_HZ {
                continue;
            }
            let contact =
                (pulse(hz * tau) / pulse(p.ratio * l.reference * l.contact_reference)).min(4.0);
            let place = if p.order == 0 {
                1.0
            } else {
                ((shape(model, p.order, position) + 0.05)
                    / (shape(model, p.order, PARAMETERS[2].default) + 0.05))
                    .min(2.5)
            };
            let amplitude = strike * 10.0_f64.powf(p.level / 20.0) * contact * place;
            let mut t60 = p.t60 * self.controls[3];
            if p.tube {
                // The tube takes energy from the bar: more coupling, shorter note.
                t60 *= if model == 0 {
                    (1.45 - 0.45 * resonator).max(0.5)
                } else {
                    1.1 - 0.1 * resonator
                };
            }
            let side = width * 0.6 * (hash01(u32::from(note) + 131, i as u32) - 0.5);
            if l.doubled {
                let split = hz * (0.0004 + 0.0008 * hash01(u32::from(note) + 577, i as u32));
                modes[count] = (hz - 0.6 * split, amplitude, t60, false, side);
                modes[count + 1] = (hz + 0.4 * split, 0.6 * amplitude, t60 * 0.9, false, -side);
                count += 2;
            } else {
                modes[count] = (hz, amplitude, t60, p.tube && l.direct < 1.0, side);
                count += 1;
            }
        }
        // Longest-lived first, so that finished modes are dropped from the end.
        for i in 1..count {
            let mut j = i;
            while j > 0 && modes[j - 1].2 < modes[j].2 {
                modes.swap(j - 1, j);
                j -= 1;
            }
        }
        let (left, right) = (1.0 - 0.5 * pan, 1.0 + 0.5 * pan);
        for (i, &(hz, amplitude, t60, tube, side)) in modes[..count].iter().enumerate() {
            let direct = if tube { l.direct } else { 1.0 };
            self.bank.set(
                i,
                Mode {
                    omega: TAU * hz / self.rate,
                    decay: 6.908 / (t60.max(0.02) * self.rate),
                    drive: 0.0,
                    left: (direct * (left - side), 0.0),
                    right: (direct * (right + side), 0.0),
                    tap_a: if tube {
                        (1.0 - l.direct) * resonator
                    } else {
                        0.0
                    },
                    tap_b: 0.0,
                },
            );
            self.bank.kick(i, amplitude);
        }
        self.bank.set_len(count);
        self.ratio = 1.0;
        self.tube = (left, right);
        self.motor = model == 1;
        self.build = 0.0;
        self.build_rate = if l.buildup > 0.0 {
            1.0 - (-1.0 / (l.buildup * self.rate)).exp()
        } else {
            1.0
        };
        // Bars are not equally far from the listener, and no player lands
        // several mallets within the same tenth of a millisecond.
        self.delay = (self.rate
            * (0.000_06 * (pitch - 60.0).abs() + 0.000_3 * hash01(u32::from(note), 91)))
            as usize;
        self.fade = ((0.05 * self.rate) as usize).max(1);
        self.active = count > 0 || self.steal != (0.0, 0.0);
        self.chord.begin(
            &CHORD_COST[model],
            pitch,
            f64::from(velocity.clamp(1, 127)) / 127.0,
        );
        if self.active {
            self.maintain();
        }
    }

    fn release(&mut self) {
        if !self.active || self.releasing {
            return;
        }
        self.releasing = true;
        if self.model == 1 {
            // The felt damper bar presses on the vibraphone bar.
            let time = self.controls[7];
            self.bank
                .damp_all((-6.908 / (2.2 * time * self.rate)).exp());
            self.release_left = ((5.0 * time * self.rate) as usize).max(2);
            self.fade = ((0.02 * self.rate) as usize).max(1);
        } else {
            // Nothing damps the other instruments; they ring out.
            self.release_left = ((RING[self.model] * self.controls[3] * self.rate) as usize).max(2);
        }
    }

    fn reset(&mut self) {
        self.bank.clear();
        self.ratio = 1.0;
        self.tick = 0;
        self.delay = 0;
        self.build = 0.0;
        self.releasing = false;
        self.release_left = 0;
        self.last = (0.0, 0.0);
        self.steal = (0.0, 0.0);
        self.measured = 0.0;
        self.active = false;
    }

    fn active(&self) -> bool {
        self.active
    }

    fn level(&self) -> f64 {
        self.measured
    }
    fn chord_level(&self) -> f64 {
        // The bank reports a squared magnitude.
        self.measured.sqrt()
    }
    fn chord(&mut self) -> Option<&mut ChordShare> {
        Some(&mut self.chord)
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
    /// Constructs the fixed-capacity bar bank outside the callback.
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
    fn note_on_scoped(&mut self, note: u8, velocity: u8, scope: u8) {
        let controls = self.controls;
        let bend = self.bend_factor();
        self.voices.note_on_with(note, velocity, scope, |v| {
            v.controls = controls;
            v.bend_ratio = bend;
        });
    }
    fn note_off_scoped(&mut self, note: u8, scope: u8) {
        self.voices.note_off(note, scope);
    }
    fn control_change_scoped(&mut self, controller: u8, value: u8, scope: u8) {
        match controller {
            // The wheel deepens the vibraphone motor.
            1 => self.modulation = f64::from(value.min(127)) / 127.0,
            64 => self.voices.sustain(scope, value >= 64),
            120 | 123 if scope < 32 => self.voices.all_notes_off(scope),
            _ => {}
        }
    }
    fn pitch_bend(&mut self, value: u16) {
        self.bend = value.min(16383);
        let bend = self.bend_factor();
        self.voices.for_each_mut(|v| v.bend_ratio = bend);
    }
    fn set_pitch_bend_range(&mut self, range: u8) {
        self.bend_range = range.min(48);
    }
    /// A struck bar cannot be changed after the blow; pressure is stored only.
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
        self.voices.settle_chord();
        if !self.voices.active() {
            return;
        }
        // Rotating discs close the tube mouths; the two rows are a little out
        // of phase. The discs only ever reduce the tube's radiation.
        self.phase = (self.phase + TAU * self.controls[5] / self.rate) % TAU;
        let depth = (self.controls[6] + self.modulation).min(1.0);
        let shut = |phase: f64| 1.0 - depth * (0.5 - 0.5 * phase.cos());
        let motor = (shut(self.phase), shut(self.phase + 0.9));
        let (mut l, mut r) = (0.0, 0.0);
        self.voices.for_each_mut(|voice| {
            let (a, b) = voice.sample(motor);
            l += a;
            r += b;
        });
        *left += (l * self.controls[11]) as f32;
        *right += (r * self.controls[11]) as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(p: &mut Mallets, frames: usize) -> Vec<(f32, f32)> {
        (0..frames)
            .map(|_| {
                let (mut l, mut r) = (0.0, 0.0);
                p.process_frame(&mut l, &mut r);
                (l, r)
            })
            .collect()
    }

    /// Amplitude of one frequency in a block (Hann-windowed projection).
    fn partial(x: &[(f32, f32)], rate: f64, hz: f64) -> f64 {
        let (mut re, mut im) = (0.0, 0.0);
        for (i, s) in x.iter().enumerate() {
            let w = 0.5 - 0.5 * (TAU * i as f64 / x.len() as f64).cos();
            let a = TAU * hz * i as f64 / rate;
            re += f64::from(s.0) * w * a.cos();
            im += f64::from(s.0) * w * a.sin();
        }
        re.hypot(im)
    }

    #[test]
    fn a_harder_blow_brings_out_the_upper_bar_modes() {
        let ratio = |velocity: u8| {
            let mut p = Mallets::new(48_000);
            p.note_on_scoped(60, velocity, 0);
            let x = run(&mut p, 2400);
            partial(&x, 48_000.0, 9.942 * C4) / partial(&x, 48_000.0, C4)
        };
        let (soft, hard) = (ratio(25), ratio(127));
        assert!(hard > 10.0 * soft, "soft={soft} hard={hard}");
    }

    #[test]
    fn the_damped_vibraphone_ends_in_exact_silence_and_the_marimba_rings() {
        for (model, silent) in [(1.0, true), (0.0, false)] {
            let mut p = Mallets::new(48_000);
            assert!(p.set_parameter("model", model));
            p.note_on_scoped(48, 100, 0);
            run(&mut p, 4800);
            p.note_off_scoped(48, 0);
            let tail = run(&mut p, 48_000);
            let last = tail[47_000..].iter().all(|s| s.0 == 0.0 && s.1 == 0.0);
            assert_eq!(last, silent, "model={model}");
            assert!(tail.iter().all(|s| s.0.is_finite() && s.1.is_finite()));
        }
    }

    /// Fills every voice at velocity 127, steals the oldest at its crest with
    /// a velocity-1 note, and subtracts the same render without the steal.
    /// Returns (step of that difference on the steal frame, the stolen voice's
    /// largest step in the 10 ms before, the stolen voice's last output, and
    /// the energy of difference + stolen voice over the stolen voice's energy
    /// 20-50 ms later), left channel. The last is near zero only if the
    /// oldest voice really was taken.
    fn steal_step() -> (f32, f32, f32, f32) {
        let make = |voices: usize| {
            let mut p = Mallets::new(48_000);
            // The oldest note starts a frame before the rest: it has the chord
            // budget to itself and the same gain in every render.
            p.note_on_scoped(45, 127, 0);
            run(&mut p, 1);
            for i in 1..voices {
                p.note_on_scoped(45 + i as u8, 127, 0);
            }
            p
        };
        let solo = run(&mut make(1), 4_200);
        let at = (1_200..1_700)
            .max_by(|&a, &b| solo[a - 1].0.total_cmp(&solo[b - 1].0))
            .unwrap();
        let twin = run(&mut make(24), at + 2_400);
        let mut p = make(24);
        let mut stolen = run(&mut p, at);
        p.note_on_scoped(96, 1, 0);
        stolen.extend(run(&mut p, 2_400));
        let effect: Vec<f32> = stolen.iter().zip(&twin).map(|(a, b)| a.0 - b.0).collect();
        assert!(effect[..at].iter().all(|x| *x == 0.0));
        let usual = solo[at - 480..at]
            .windows(2)
            .map(|w| (w[1].0 - w[0].0).abs())
            .fold(0.0_f32, f32::max);
        let (mut error, mut reference) = (0.0, 0.0);
        for i in at + 960..at + 2_400 {
            error += (effect[i] + solo[i].0).powi(2);
            reference += solo[i].0.powi(2);
        }
        (effect[at].abs(), usual, solo[at - 1].0, error / reference)
    }

    #[test]
    fn a_stolen_voice_does_not_step() {
        // Source: the stolen voice's own slope (`usual`). Tolerance: 25 % for
        // the slope it would have had, plus 2 % of its amplitude for the first
        // sample of the 2 ms fade (1.04 % at 48 kHz). Cutting the voice off
        // steps by its whole amplitude.
        let (step, usual, stolen, closure) = steal_step();
        assert!(stolen > 0.02, "stolen voice too quiet to judge: {stolen}");
        assert!(closure < 0.01, "the oldest voice was not taken: {closure}");
        assert!(
            step <= 1.25 * usual + 0.02 * stolen,
            "step={step} usual={usual} stolen={stolen}"
        );
    }

    #[test]
    fn the_chime_strike_note_is_carried_by_modes_near_two_three_and_four() {
        let mut p = Mallets::new(48_000);
        assert!(p.set_parameter("model", 3.0));
        p.note_on_scoped(60, 110, 0);
        let x = run(&mut p, 24_000);
        let strong = partial(&x, 48_000.0, 2.0 * C4);
        assert!(partial(&x, 48_000.0, 2.97 * C4) > 0.5 * strong);
        assert!(partial(&x, 48_000.0, 4.09 * C4) > 0.5 * strong);
        // Nothing sounds at the strike note itself.
        assert!(partial(&x, 48_000.0, C4) < 0.05 * strong);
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
                let mut p = Mallets::new(48_000);
                p.set_parameter("model", f64::from(model));
                assert!(p.set_parameter(parameter.id, value));
                assert_eq!(p.parameter(parameter.id), Some(value));
                p.note_on_scoped(48, 100, 16);
                let mut x = run(&mut p, 12_000);
                p.note_off_scoped(48, 16);
                x.extend(run(&mut p, 36_000));
                x
            };
            let a = render_control(parameter.min);
            // The two ends of a symmetric bar are equivalent; compare with an
            // interior strike instead.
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
            assert!(delta > 0.000_01, "inaudible control {}", parameter.id);
        }
    }

    #[test]
    fn full_polyphony_remains_active_through_a_bend() {
        let mut p = Mallets::new(48_000);
        for model in 0..5 {
            p.reset();
            p.set_parameter("model", f64::from(model));
            for note in 48..72 {
                p.note_on_scoped(note, 127, 16);
            }
            run(&mut p, 48_000);
            p.pitch_bend(12_000);
            let x = run(&mut p, 48_000);
            assert!(x.iter().all(|s| s.0.is_finite() && s.1.is_finite()));
            let mut count = 0;
            p.voices.for_each_mut(|v| {
                if v.active() {
                    count += 1;
                }
            });
            assert_eq!(count, 24, "model={model}");
        }
    }
}
