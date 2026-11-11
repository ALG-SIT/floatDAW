//! Plucked-string instrument built from modal strings.
//!
//! Every string partial is one resonator of a [`ModeBank`], so its frequency
//! (including stiffness inharmonicity) and its decay rate are exact at every
//! sample rate and nothing can alias. The low partials exist twice, once per
//! transverse polarisation, with slightly different tuning and loss; that is
//! what gives a real string its slow beating and two-stage decay. The pluck is
//! the analytic spectrum of a released string (position comb, finger or
//! plectrum width set by velocity). The bridge force drives a second bank that
//! holds the ringing low body modes and the sympathetic strings, while the
//! broadband radiation of the body is a fixed response in absolute frequency
//! applied to every partial. The bass is an electric bass: no body, a pickup
//! position comb and the pickup's resonant low-pass.
use super::core::{ChordShare, ChordTable};
use super::modal::{Mode, ModeBank, hash01, interpolate};
use super::voice::{Voice, VoicePool};
use crate::ParameterMetadata;
use std::f64::consts::{PI, TAU};

/// Parameters shared by the four plucked-string models.
pub const PARAMETERS: &[ParameterMetadata] = &[
    ParameterMetadata {
        id: "model",
        name: "Model",
        unit: "choice",
        min: 0.0,
        max: 3.0,
        default: 0.0,
        description: "Nylon, steel, bass, or harp.",
    },
    ParameterMetadata {
        id: "palm_mute",
        name: "Palm mute",
        unit: "",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        description: "Shortens string decay.",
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

/// Partials per string and how many of them have a second polarisation.
const PARTIALS: usize = 112;
const DOUBLED: usize = 32;
const STRING_MODES: usize = PARTIALS + DOUBLED;
const BODY_MODES: usize = 8;
const SYMPATHETIC: usize = 24;
/// Samples between maintenance passes (culling, vibrato, level).
const TICK: usize = 64;
/// Highest partial frequency kept, identical at every supported sample rate.
const TOP_HZ: f64 = 18_000.0;
const DB_TO_NEPER: f64 = std::f64::consts::LN_10 / 20.0;

struct Spec {
    /// Open-string notes, lowest first. Empty: one string per note (harp).
    open: &'static [u8],
    /// Stiffness coefficient of each open string.
    stiffness: &'static [f64],
    /// Strings below this index are wound.
    wound: usize,
    /// Plucking point on the open string, as a fraction of its length.
    pluck: f64,
    /// Pluck width in harmonics: `a + b·velocity^c`.
    hardness: (f64, f64, f64),
    /// Broadband radiation in dB against frequency in Hz.
    curve: &'static [(f64, f64)],
    /// Ringing body modes: frequency, T60 and resonant gain.
    body: &'static [(f64, f64, f64)],
    /// Level of the finger or plectrum knock in the body modes.
    thump: f64,
    /// Time constant of the damping finger after note-off, seconds.
    release: f64,
    /// Initial RMS of a fortissimo note.
    level: f64,
}

const SPECS: [Spec; 4] = [
    // Classical guitar: air mode near 100 Hz, first top mode near 200 Hz.
    Spec {
        open: &[40, 45, 50, 55, 59, 64],
        stiffness: &[5.0e-5, 4.0e-5, 3.0e-5, 6.0e-5, 5.0e-5, 3.0e-5],
        wound: 3,
        pluck: 0.23,
        hardness: (3.5, 38.0, 1.6),
        curve: &[
            (50.0, -22.0),
            (75.0, -11.0),
            (100.0, -1.0),
            (140.0, -6.0),
            (200.0, 1.0),
            (300.0, -2.0),
            (420.0, 0.0),
            (650.0, -3.0),
            (1000.0, -4.0),
            (2000.0, -7.0),
            (3200.0, -9.0),
            (5000.0, -15.0),
            (8000.0, -23.0),
            (18000.0, -38.0),
        ],
        body: &[
            (101.0, 0.26, 0.55),
            (203.0, 0.18, 0.5),
            (236.0, 0.15, 0.3),
            (298.0, 0.12, 0.25),
            (402.0, 0.10, 0.3),
            (512.0, 0.08, 0.2),
            (618.0, 0.07, 0.2),
            (782.0, 0.06, 0.15),
        ],
        thump: 0.020,
        release: 0.020,
        level: 0.090,
    },
    // Steel-string dreadnought: similar low modes, a much brighter top.
    Spec {
        open: &[40, 45, 50, 55, 59, 64],
        stiffness: &[9.0e-5, 7.0e-5, 5.0e-5, 4.0e-5, 5.0e-5, 3.0e-5],
        wound: 4,
        pluck: 0.15,
        hardness: (5.0, 65.0, 1.6),
        curve: &[
            (50.0, -22.0),
            (75.0, -12.0),
            (102.0, -1.0),
            (140.0, -6.0),
            (190.0, 1.0),
            (300.0, -1.0),
            (450.0, 0.0),
            (700.0, -2.0),
            (1000.0, -2.0),
            (2000.0, -3.0),
            (3200.0, -4.0),
            (5000.0, -7.0),
            (8000.0, -12.0),
            (18000.0, -26.0),
        ],
        body: &[
            (102.0, 0.22, 0.5),
            (191.0, 0.16, 0.5),
            (217.0, 0.14, 0.3),
            (292.0, 0.11, 0.25),
            (383.0, 0.09, 0.3),
            (455.0, 0.08, 0.2),
            (566.0, 0.07, 0.2),
            (704.0, 0.06, 0.15),
        ],
        thump: 0.016,
        release: 0.020,
        level: 0.0675,
    },
    // Electric bass: pickup resonance near 3 kHz, then a second-order roll-off.
    Spec {
        open: &[28, 33, 38, 43],
        stiffness: &[1.2e-4, 1.0e-4, 0.9e-4, 0.8e-4],
        wound: 4,
        pluck: 0.20,
        hardness: (2.0, 40.0, 1.8),
        curve: &[
            (20.0, -3.0),
            (40.0, 0.0),
            (1500.0, 0.0),
            (2600.0, 3.0),
            (3200.0, 2.0),
            (5000.0, -8.0),
            (8000.0, -17.0),
            (18000.0, -31.0),
        ],
        body: &[],
        thump: 0.0,
        release: 0.028,
        level: 0.094,
    },
    // Concert harp: wide soundboard, no dampers.
    Spec {
        open: &[],
        stiffness: &[],
        wound: 0,
        pluck: 0.42,
        hardness: (0.8, 3.0, 2.0),
        curve: &[
            (30.0, -20.0),
            (60.0, -9.0),
            (110.0, -2.0),
            (180.0, 0.0),
            (350.0, 0.0),
            (700.0, -2.0),
            (1000.0, -3.0),
            (2000.0, -6.0),
            (3200.0, -9.0),
            (5000.0, -14.0),
            (8000.0, -21.0),
            (18000.0, -36.0),
        ],
        body: &[
            (78.0, 0.30, 0.4),
            (124.0, 0.25, 0.45),
            (171.0, 0.20, 0.4),
            (232.0, 0.17, 0.3),
            (305.0, 0.14, 0.3),
            (388.0, 0.12, 0.25),
            (476.0, 0.10, 0.2),
            (590.0, 0.09, 0.2),
        ],
        thump: 0.010,
        release: 0.0,
        level: 0.081,
    },
];

/// Loss of one partial in dB per second, fitted to the reference recordings.
fn loss(model: usize, note: f64, frequency: f64, wound: bool) -> f64 {
    let khz = frequency / 1000.0;
    match model {
        0 => 8.0 * 2.0_f64.powf((note - 40.0) / 17.0) + 10.0 * khz.powf(1.2),
        1 => {
            let base = 5.5 * 2.0_f64.powf((note - 40.0) / 22.0);
            base + if wound { 16.0 } else { 3.0 } * khz.powf(1.2)
                + base * (frequency / 4200.0).powi(3)
        }
        2 => {
            // The two-window RMS T60 of the bass reference is 19-27 s at
            // MIDI 35, 14.7-23.4 s at 52 and 8.7-10.2 s at 72 (tools/pluck
            // meas.py, ff/mf/pp); the first fit was 1.3-2.3 times too lossy
            // between those notes.
            piecewise(&BASS_LOSS_FIT, note)
                * (1.8 * 2.0_f64.powf((note - 28.0) / 36.0)
                    + (40.0 - 20.0 * ((note - 28.0) / 48.0).clamp(0.0, 1.0)) * khz.powf(1.5))
        }
        _ => {
            // The harp reference rings 5.1 s at MIDI 72 and still 4.35 s at
            // 83 (two-window RMS T60), then 1.1 s at 95 (early fit).
            piecewise(&HARP_LOSS_FIT, note)
                * (2.35 * 2.0_f64.powf((note - 36.0) / 17.0)
                    + 16.0 * ((note - 36.0) / 24.0).clamp(0.25, 1.0) * khz.powf(1.1))
        }
    }
}
/// Loss correction by MIDI note that brings the RMS T60 onto the reference.
const BASS_LOSS_FIT: [(f64, f64); 5] = [
    (28.0, 0.80),
    (40.0, 0.50),
    (52.0, 0.40),
    (64.0, 0.52),
    (76.0, 0.74),
];
const HARP_LOSS_FIT: [(f64, f64); 3] = [(72.0, 1.0), (84.0, 0.62), (96.0, 1.0)];
/// Piecewise-linear interpolation, held constant beyond the end points.
fn piecewise(points: &[(f64, f64)], x: f64) -> f64 {
    let last = points[points.len() - 1];
    if x <= points[0].0 {
        return points[0].1;
    }
    for pair in points.windows(2) {
        if x <= pair[1].0 {
            let t = (x - pair[0].0) / (pair[1].0 - pair[0].0);
            return pair[0].1 + t * (pair[1].1 - pair[0].1);
        }
    }
    last.1
}

/// Smooth pseudo-random ripple in `[-1, 1]` on a sixth-octave grid: the dense
/// upper body modes, fixed in absolute frequency like a real body.
fn ripple(seed: u32, frequency: f64) -> f64 {
    let x = (6.0 * (frequency / 40.0).max(1.0).log2()).max(0.0);
    let cell = x.floor();
    let t = x - cell;
    let t = t * t * (3.0 - 2.0 * t);
    let a = hash01(seed, cell as u32) * 2.0 - 1.0;
    let b = hash01(seed, cell as u32 + 1) * 2.0 - 1.0;
    a + (b - a) * t
}

/// Left and right radiation gain of the body at one frequency.
fn radiation(model: usize, frequency: f64) -> (f64, f64) {
    let spec = &SPECS[model];
    let curve = interpolate(spec.curve, frequency);
    if spec.body.is_empty() {
        let gain = 10.0_f64.powf(curve / 20.0);
        return (gain, gain);
    }
    let seed = model as u32 * 16;
    let common = curve + 3.0 * ripple(seed, frequency);
    (
        10.0_f64.powf((common + 1.5 * ripple(seed + 1, frequency)) / 20.0),
        10.0_f64.powf((common + 1.5 * ripple(seed + 2, frequency)) / 20.0),
    )
}

/// Left and right radiation phase of the body at one frequency. Above its
/// first few modes a body radiates each partial with an essentially arbitrary
/// phase, which is why a recorded pluck is not a clean pulse train.
fn radiation_phase(model: usize, frequency: f64) -> (f64, f64) {
    if SPECS[model].body.is_empty() {
        return (0.0, 0.0);
    }
    let seed = model as u32 * 16;
    let depth = ((frequency - 150.0) / 600.0).clamp(0.0, 1.0) * PI;
    let common = 1.5 * ripple(seed + 3, frequency);
    (
        depth * (common + 0.3 * ripple(seed + 4, frequency)),
        depth * (common + 0.3 * ripple(seed + 5, frequency)),
    )
}

fn note_hz(note: f64) -> f64 {
    440.0 * 2.0_f64.powf((note - 69.0) / 12.0)
}

struct StringVoice {
    strings: ModeBank,
    body: ModeBank,
    rate: f64,
    model: usize,
    mute: f64,
    bend_ratio: f64,
    ratio: f64,
    lfo: f64,
    age: usize,
    attack: usize,
    delay: usize,
    seed: u32,
    tick: usize,
    releasing: bool,
    release_left: usize,
    fade: usize,
    noise: u32,
    noise_level: f64,
    noise_decay: f64,
    last: (f64, f64),
    steal: (f64, f64),
    steal_decay: f64,
    measured: f64,
    chord: ChordShare,
    active: bool,
}

impl StringVoice {
    fn new(rate: f64) -> Self {
        Self {
            strings: ModeBank::new(STRING_MODES),
            body: ModeBank::new(BODY_MODES + SYMPATHETIC),
            rate,
            model: 0,
            mute: 0.0,
            bend_ratio: 1.0,
            ratio: 1.0,
            lfo: 0.0,
            age: 0,
            attack: ((0.0008 * rate) as usize).max(1),
            delay: 0,
            seed: 7,
            tick: 0,
            releasing: false,
            release_left: 0,
            fade: 1,
            noise: 1,
            noise_level: 0.0,
            noise_decay: 0.0,
            last: (0.0, 0.0),
            steal: (0.0, 0.0),
            steal_decay: (-1.0 / (0.002 * rate)).exp(),
            measured: 0.0,
            chord: ChordShare::NONE,
            active: false,
        }
    }

    /// Mode index of partial `n` (from 1) in polarisation `second`.
    fn slot(n: usize, second: bool) -> usize {
        if n <= DOUBLED {
            (n - 1) * 2 + usize::from(second)
        } else {
            DOUBLED + n - 1
        }
    }

    fn maintain(&mut self, modulation: f64) {
        let mut ratio = self.bend_ratio;
        if modulation > 0.0 {
            self.lfo = (self.lfo + TAU * 5.4 * TICK as f64 / self.rate) % TAU;
            let onset = (self.age as f64 / (0.25 * self.rate)).min(1.0);
            ratio *= 2.0_f64.powf(modulation * onset * 0.3 * self.lfo.sin() / 12.0);
        }
        if (ratio - self.ratio).abs() > 1.0e-9 {
            self.ratio = ratio;
            self.strings.retune(ratio);
        }
        self.strings.trim(1.0e-8);
        let body = f64::from(self.body.level());
        self.measured = f64::from(self.strings.level()).max(body);
        self.chord.track(self.measured.sqrt());
        // A voice taken by an inaudible note still finishes fading out the
        // sound it replaced.
        if self.strings.is_empty() && body < 2.0e-9 && self.steal == (0.0, 0.0) {
            self.reset();
        }
    }

    fn sample(&mut self, modulation: f64) -> (f64, f64) {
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
            self.maintain(modulation);
            if !self.active {
                return (0.0, 0.0);
            }
        }
        self.tick = (self.tick + 1) % TICK;
        self.age += 1;
        let string = self.strings.step(0.0);
        let mut drive = string.tap_a;
        if self.noise_level > 1.0e-7 {
            self.noise = self
                .noise
                .wrapping_mul(1_664_525)
                .wrapping_add(1_013_904_223);
            let white = f64::from(self.noise >> 8) / f64::from(1_u32 << 23) - 1.0;
            drive += (white * self.noise_level) as f32;
            self.noise_level *= self.noise_decay;
        }
        let body = self.body.step(drive);
        let mut left = f64::from(string.left + body.left);
        let mut right = f64::from(string.right + body.right);
        if self.age <= self.attack {
            // The string leaves the finger over a finite time.
            let gain = 0.5 - 0.5 * (PI * self.age as f64 / self.attack as f64).cos();
            left *= gain;
            right *= gain;
        }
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
const CHORD_COST: [ChordTable; 4] = [
    ChordTable {
        exponent: 1.8,
        cost: [
            0.7063, 0.4421, 0.3629, 0.3891, 0.3634, 0.2877, 0.2884, 0.2884,
        ],
    },
    ChordTable {
        exponent: 2.0,
        cost: [
            0.7332, 0.3089, 0.3349, 0.3192, 0.3350, 0.2462, 0.3897, 0.3897,
        ],
    },
    ChordTable {
        exponent: 1.6,
        cost: [
            0.4390, 0.3221, 0.3067, 0.2583, 0.2900, 0.2755, 0.3168, 0.3168,
        ],
    },
    ChordTable {
        exponent: 1.5,
        cost: [
            0.6362, 0.4185, 0.2343, 0.2582, 0.2576, 0.3853, 0.2243, 0.3386,
        ],
    },
];

impl Voice for StringVoice {
    fn start(&mut self, note: u8, velocity: u8) {
        let carried = if self.active { self.last } else { (0.0, 0.0) };
        self.reset();
        self.steal = carried;
        let model = self.model.min(3);
        let spec = &SPECS[model];
        let note = note.min(127);
        let pitch = f64::from(note);
        let frequency = note_hz(pitch);
        let velocity = f64::from(velocity.clamp(1, 127)) / 127.0;
        self.chord.begin(&CHORD_COST[model], pitch, velocity);
        // Which string plays the note, and at which fret.
        let (string, fret) = spec
            .open
            .iter()
            .rposition(|&open| open <= note)
            .map_or((0, 0.0), |i| (i, f64::from(note - spec.open[i])));
        let stiffness = if spec.open.is_empty() {
            if note < 55 { 6.0e-5 } else { 1.5e-4 }
        } else {
            (spec.stiffness[string] * 2.0_f64.powf(fret / 6.0)).min(4.0e-4)
        };
        let wound = string < spec.wound;
        let position = (spec.pluck * 2.0_f64.powf(fret / 12.0)).min(0.45);
        let pickup = (0.14 * 2.0_f64.powf(fret / 12.0)).min(0.45);
        let register = if model == 3 {
            1.0 + 300.0 / frequency
        } else {
            1.0
        };
        let width = |v: f64| {
            (spec.hardness.0 + spec.hardness.1 * v.powf(spec.hardness.2))
                * register
                * (1.0 - 0.5 * self.mute)
        };
        let (soft, hard) = (width(velocity), width(1.0));
        let mute = self.mute;
        let muted = |khz: f64| mute * (30.0 + 90.0 * mute) + mute * 60.0 * khz;
        let pan = if model == 3 {
            ((pitch - 60.0) / 48.0).clamp(-1.0, 1.0) * 0.35
        } else {
            0.0
        };

        // Pass 1: spectrum of the released string and its loudness at fortissimo.
        let mut count = 0;
        let mut power = 0.0;
        let mut shape = [0.0_f64; PARTIALS];
        let mut tuned = [0.0_f64; PARTIALS];
        for n in 1..=PARTIALS {
            let k = n as f64;
            let partial = frequency * k * ((1.0 + stiffness * k * k) / (1.0 + stiffness)).sqrt();
            if partial > TOP_HZ {
                break;
            }
            let mut comb = ((k * PI * position).sin().powi(2) + 0.02).sqrt() / k;
            if model == 2 {
                comb *= ((k * PI * pickup).sin().powi(2) + 0.02).sqrt();
            }
            let (left, right) = radiation(model, partial);
            let loud = comb * (-k / hard).exp() * 0.5 * (left + right);
            power += loud
                * loud
                * if n <= DOUBLED {
                    0.85 * 0.85 + 0.25
                } else {
                    1.0
                };
            shape[n - 1] = comb * (-k / soft).exp();
            tuned[n - 1] = partial;
            count = n;
        }
        // Normalising the fortissimo spectrum by its power leaves the peak level
        // falling about 0.1 dB per semitone, close to the 0.14 dB per semitone
        // of the bass reference (tools/pluck/out_ref.txt); no extra tilt is added.
        let scale = spec.level / (0.5 * power).sqrt().max(1.0e-9) * velocity.powf(1.4);

        // Pass 2: configure and pluck the string modes.
        for n in 1..=count {
            let partial = tuned[n - 1];
            let (left, right) = radiation(model, partial);
            let (left_phase, right_phase) = radiation_phase(model, partial);
            let rate = loss(model, pitch, partial, wound) + muted(partial / 1000.0);
            let polarisations: &[(bool, f64, f64, f64)] = if n <= DOUBLED {
                let detune = 0.0005 + 0.0005 * hash01(u32::from(note) + 977, n as u32);
                &[
                    (false, 1.0 - 0.6 * detune, 1.15, 0.85),
                    (true, 1.0 + 0.4 * detune, 0.7, 0.5),
                ]
            } else {
                &[(false, 1.0, 1.0, 1.0)]
            };
            for &(second, tune, damping, weight) in polarisations {
                let index = Self::slot(n, second);
                self.strings.set(
                    index,
                    Mode {
                        omega: TAU * partial * tune / self.rate,
                        decay: rate * damping * DB_TO_NEPER / self.rate,
                        drive: 0.0,
                        left: (left * (1.0 - pan), left_phase),
                        right: (right * (1.0 + pan), right_phase),
                        tap_a: 1.0,
                        tap_b: 0.0,
                    },
                );
                self.strings.kick(index, shape[n - 1] * scale * weight);
            }
        }
        self.strings.set_len(if count == 0 {
            0
        } else {
            Self::slot(count, count <= DOUBLED) + 1
        });
        self.ratio = 1.0;

        // Body modes and sympathetic strings, both driven by the bridge force.
        let mut used = 0;
        for (i, &(hz, t60, gain)) in spec.body.iter().enumerate() {
            let decay = 6.908 / (t60 * self.rate);
            let side = 0.15 * (hash01(model as u32 + 31, i as u32) * 2.0 - 1.0);
            self.body.set(
                used,
                Mode {
                    omega: TAU * hz / self.rate,
                    decay,
                    drive: 2.0 * decay * gain,
                    left: ((1.0 + side) * (1.0 - pan), 0.0),
                    right: ((1.0 - side) * (1.0 + pan), 0.0),
                    tap_a: 0.0,
                    tap_b: 0.0,
                },
            );
            // The finger or plectrum knocks the body as it lets go.
            self.body.kick(
                used,
                spec.thump * velocity.powf(1.5) / (1.0 + i as f64 * 0.5),
            );
            used += 1;
        }
        let mut sympathetic = |bank: &mut ModeBank, hz: f64, t60: f64, gain: f64| {
            if used >= BODY_MODES + SYMPATHETIC || hz > 4000.0 {
                return;
            }
            let decay = 6.908 / (t60 * self.rate);
            let (left, right) = radiation(model, hz);
            bank.set(
                used,
                Mode {
                    omega: TAU * hz / self.rate,
                    decay,
                    drive: 2.0 * decay * gain,
                    left: (left * (1.0 - pan), 0.0),
                    right: (right * (1.0 + pan), 0.0),
                    tap_a: 0.0,
                    tap_b: 0.0,
                },
            );
            used += 1;
        };
        if model < 2 {
            for (i, &open) in spec.open.iter().enumerate() {
                if i == string {
                    continue;
                }
                for k in 1..=4 {
                    let hz = note_hz(f64::from(open)) * f64::from(k);
                    sympathetic(&mut self.body, hz, 2.5, 0.35 / f64::from(k));
                }
            }
        } else if model == 3 {
            let ring = 60.0 / loss(model, pitch, frequency, false) * 1.3;
            for k in 1..=8_u32 {
                let detune = 1.0 + (hash01(u32::from(note) + 211, k) - 0.5) * 0.006;
                sympathetic(
                    &mut self.body,
                    frequency * f64::from(k) * detune,
                    ring,
                    0.3 / f64::from(k).sqrt(),
                );
            }
        }
        self.body.set_len(used);

        self.noise = u32::from(note) * 7919 + 12_345;
        self.noise_level = if spec.body.is_empty() {
            0.0
        } else {
            spec.thump * 6.0 * velocity * velocity
        };
        self.noise_decay = (-1.0 / (0.004 * self.rate)).exp();
        self.fade = ((0.08 * self.rate) as usize).max(1);
        // No hand releases several strings within the same few microseconds;
        // each string of a chord lets go at its own instant.
        self.delay = (hash01(u32::from(note), self.seed) * 0.005 * self.rate) as usize;
        self.active = true;
    }

    fn release(&mut self) {
        if !self.active || self.releasing {
            return;
        }
        self.releasing = true;
        let spec = &SPECS[self.model.min(3)];
        if spec.release > 0.0 {
            // The fretting finger lifts and the string is stopped by flesh:
            // high partials die first.
            for n in 1..=PARTIALS {
                let factor = (-(1.0 + 0.25 * (n as f64 - 1.0)) / (spec.release * self.rate)).exp();
                self.strings.damp(Self::slot(n, false), factor);
                if n <= DOUBLED {
                    self.strings.damp(Self::slot(n, true), factor);
                }
            }
            self.release_left = (0.18 * self.rate) as usize;
        } else {
            // Nothing damps a harp string; the hand only settles the instrument.
            let settle = (-8.0 * DB_TO_NEPER / self.rate).exp();
            self.strings.damp_all(settle);
            self.body.damp_all(settle);
            self.release_left = (15.0 * self.rate) as usize;
        }
    }

    fn reset(&mut self) {
        self.strings.clear();
        self.body.clear();
        self.ratio = 1.0;
        self.lfo = 0.0;
        self.age = 0;
        self.delay = 0;
        self.tick = 0;
        self.releasing = false;
        self.release_left = 0;
        self.noise_level = 0.0;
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
        // The banks report a squared magnitude.
        self.measured.sqrt()
    }
    fn chord(&mut self) -> Option<&mut ChordShare> {
        Some(&mut self.chord)
    }
}

/// Sixteen-voice plucked-string instrument.
pub struct Pluck {
    voices: VoicePool<StringVoice, 16>,
    rate: f64,
    model: usize,
    mute: f64,
    level: f64,
    bend: f64,
    bend_range: u8,
    modulation: f64,
    pressure: f64,
}

impl Pluck {
    /// Allocates every string and body resonator.
    pub fn new(sample_rate: u32) -> Self {
        let rate = f64::from(sample_rate.max(1));
        Self {
            voices: VoicePool::new(|| StringVoice::new(rate)),
            rate,
            model: 0,
            mute: 0.0,
            level: 0.8,
            bend: 0.0,
            bend_range: 2,
            modulation: 0.0,
            pressure: 0.0,
        }
    }

    /// Sets a parameter in its metadata range.
    pub fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        match id {
            "model" => self.model = value.round().clamp(0.0, 3.0) as usize,
            "palm_mute" => self.mute = value.clamp(0.0, 1.0),
            "level" => self.level = value.clamp(0.0, 1.0),
            _ => return false,
        };
        true
    }

    /// Reads a parameter.
    pub fn parameter(&self, id: &str) -> Option<f64> {
        match id {
            "model" => Some(self.model as f64),
            "palm_mute" => Some(self.mute),
            "level" => Some(self.level),
            _ => None,
        }
    }

    /// Starts a note in the specified scope.
    pub fn note_on_scoped(&mut self, note: u8, velocity: u8, scope: u8) {
        let ratio = 2.0_f64.powf(self.bend / 12.0);
        self.voices.note_on_with(note, velocity, scope, |v| {
            v.model = self.model;
            v.mute = self.mute;
            v.bend_ratio = ratio;
        });
    }

    /// Releases the oldest matching note in the scope.
    pub fn note_off_scoped(&mut self, note: u8, scope: u8) {
        self.voices.note_off(note, scope);
    }

    /// Handles vibrato depth, sustain and all-notes-off in the specified scope.
    pub fn control_change_scoped(&mut self, controller: u8, value: u8, scope: u8) {
        match controller {
            1 => self.modulation = f64::from(value.min(127)) / 127.0,
            64 => self.voices.sustain(scope, value >= 64),
            120 | 123 if scope < 32 => self.voices.all_notes_off(scope),
            _ => {}
        }
    }

    /// Sets the 14-bit pitch bend.
    pub fn pitch_bend(&mut self, value: u16) {
        self.bend = (f64::from(value.min(16383)) - 8192.0) / 8192.0 * f64::from(self.bend_range);
        let ratio = 2.0_f64.powf(self.bend / 12.0);
        self.voices.for_each_mut(|v| v.bend_ratio = ratio);
    }

    /// Sets the pitch bend range in semitones.
    pub fn set_pitch_bend_range(&mut self, range: u8) {
        self.bend_range = range.min(48);
    }

    /// Stores channel pressure. A plucked string cannot be changed after the
    /// pluck, so pressure has no effect on the sound.
    pub fn channel_pressure(&mut self, value: u8) {
        self.pressure = f64::from(value.min(127)) / 127.0;
    }

    /// Returns whether an audition-scope voice remains active.
    pub fn has_live_notes(&self) -> bool {
        self.voices.has_live_notes()
    }

    /// Clears all voices.
    pub fn reset(&mut self) {
        self.voices.reset();
    }

    /// Adds one synthesized frame to a stereo frame.
    pub fn process_frame(&mut self, left: &mut f32, right: &mut f32) {
        self.voices.settle_chord();
        if !self.voices.active() {
            return;
        }
        let modulation = self.modulation;
        let (mut l, mut r) = (0.0, 0.0);
        self.voices.for_each_mut(|voice| {
            let (a, b) = voice.sample(modulation);
            l += a;
            r += b;
        });
        *left += (l * self.level) as f32;
        *right += (r * self.level) as f32;
    }

    /// Returns the sample rate used at construction.
    pub fn sample_rate(&self) -> f64 {
        self.rate
    }
}

impl super::PhysicalModel for Pluck {
    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        self.set_parameter(id, value)
    }
    fn parameter(&self, id: &str) -> Option<f64> {
        self.parameter(id)
    }
    fn note_on_scoped(&mut self, n: u8, v: u8, s: u8) {
        self.note_on_scoped(n, v, s);
    }
    fn note_off_scoped(&mut self, n: u8, s: u8) {
        self.note_off_scoped(n, s);
    }
    fn control_change_scoped(&mut self, c: u8, v: u8, s: u8) {
        self.control_change_scoped(c, v, s);
    }
    fn pitch_bend(&mut self, v: u16) {
        self.pitch_bend(v);
    }
    fn set_pitch_bend_range(&mut self, v: u8) {
        self.set_pitch_bend_range(v);
    }
    fn channel_pressure(&mut self, value: u8) {
        self.channel_pressure(value);
    }
    fn has_live_notes(&self) -> bool {
        self.has_live_notes()
    }
    fn reset(&mut self) {
        self.reset();
    }
    fn process_frame(&mut self, l: &mut f32, r: &mut f32) {
        self.process_frame(l, r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(p: &mut Pluck, frames: usize) -> Vec<(f32, f32)> {
        (0..frames)
            .map(|_| {
                let (mut l, mut r) = (0.0, 0.0);
                p.process_frame(&mut l, &mut r);
                (l, r)
            })
            .collect()
    }

    #[test]
    fn all_sixteen_held_voices_remain_active_for_the_measurement() {
        for model in 0..4 {
            let mut p = Pluck::new(48_000);
            p.set_parameter("model", f64::from(model));
            for note in 48..64 {
                p.note_on_scoped(note, 127, 0);
            }
            let out = run(&mut p, 96_000);
            let mut active = 0;
            p.voices.for_each_mut(|v| active += usize::from(v.active()));
            assert_eq!(active, 16, "model={model}");
            assert!(out.iter().all(|(l, r)| l.is_finite() && r.is_finite()));
            assert!(out[95_000..].iter().any(|(l, _)| l.abs() > 1.0e-4));
        }
    }

    #[test]
    fn damped_notes_end_in_exact_silence_and_the_harp_keeps_ringing() {
        for model in 0..4 {
            let mut p = Pluck::new(48_000);
            p.set_parameter("model", f64::from(model));
            p.note_on_scoped(52, 110, 0);
            run(&mut p, 24_000);
            p.note_off_scoped(52, 0);
            let tail = run(&mut p, 9_600);
            let last = tail[9_599];
            if model == 3 {
                assert!(last.0.abs() > 1.0e-4, "harp stopped: {last:?}");
            } else {
                assert_eq!(last, (0.0, 0.0), "model={model}");
                let step = tail
                    .windows(2)
                    .map(|w| (w[1].0 - w[0].0).abs())
                    .fold(0.0_f32, f32::max);
                assert!(step < 0.02, "model={model} release step={step}");
            }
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
            let mut p = Pluck::new(48_000);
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
        let twin = run(&mut make(16), at + 2_400);
        let mut p = make(16);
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
    fn modulation_wheel_bends_pitch_instead_of_level() {
        let mut plain = Pluck::new(48_000);
        let mut wheel = Pluck::new(48_000);
        wheel.control_change_scoped(1, 127, 0);
        plain.note_on_scoped(57, 100, 0);
        wheel.note_on_scoped(57, 100, 0);
        let a = run(&mut plain, 48_000);
        let b = run(&mut wheel, 48_000);
        let peak = |x: &[(f32, f32)]| x.iter().map(|v| v.0.abs()).fold(0.0_f32, f32::max);
        assert!((peak(&a) - peak(&b)).abs() < 0.05 * peak(&a));
        assert!(
            a[40_000..]
                .iter()
                .zip(&b[40_000..])
                .any(|(x, y)| (x.0 - y.0).abs() > 1.0e-3)
        );
    }
}
