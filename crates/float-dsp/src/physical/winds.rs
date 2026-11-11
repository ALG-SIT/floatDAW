//! Self-excited flute, clarinet and alto saxophone air columns.
//!
//! Each voice is a digital waveguide whose pitch is set by the bore, never by
//! an oscillator. The clarinet and saxophone use a dynamic single reed (a
//! damped second-order reed driven by the mouthpiece pressure) with the
//! Bernoulli flow nonlinearity solved in closed form every sample, including
//! reed beating. The clarinet bore is a cylinder; the saxophone bore is a
//! truncated cone whose missing apex appears as a shunt inertance (plus
//! mouthpiece compliance) at the reed. The flute is a jet drive: bore
//! feedback deflects a delayed jet whose saturating, offset flow split
//! excites an open-open pipe.
//!
//! The open end is a tone-hole lattice: below its cutoff the wave reflects,
//! above it the wave radiates, so the radiated sound is the complement of the
//! reflection. Turbulence is injected into the reed flow or the jet, where the
//! oscillation modulates it. A slow pitch servo plays the role of the
//! player's ear and keeps the nonlinear column in tune.
//!
//! The columns run at 88.2 kHz or more regardless of the host rate.
#[path = "winds_dsp.rs"]
mod dsp;

use super::core::{ChordShare, ChordTable, settle_chord};
use crate::ParameterMetadata;
use dsp::{Biquad, Delay, Halfband, OnePole, Rng, cmul};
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

const FLUTE: usize = 0;
const SAX: usize = 2;
/// Internal samples between control updates (about 0.17 ms).
const CTRL: usize = 16;
/// Round-trip time of the saxophone's missing cone apex.
const APEX_SECONDS: f64 = 2.0 * 0.16 / 343.0;
/// The apex branch never exceeds this fraction of the period.
const APEX_LIMIT: f64 = 0.24;

/// Seconds the bore keeps ringing after the breath has stopped.
const RING_SECONDS: f64 = 0.06;

/// Tone-hole lattice cutoff in hertz at neutral brightness.
const LATTICE_HZ: [f64; 3] = [2600.0, 1650.0, 1250.0];
/// The lattice cutoff never drops below this multiple of the fundamental.
const LATTICE_TRACK: [f64; 3] = [2.4, 2.2, 2.4];
/// Viscothermal round-trip loss at middle C.
const WALL_LOSS: [f64; 3] = [0.08, 0.07, 0.09];
/// Viscothermal lowpass corner in hertz.
const WALL_HZ: [f64; 3] = [7000.0, 9000.0, 9000.0];
/// Drive span above the oscillation threshold at full breath.
const SPAN: [f64; 3] = [5.0, 0.30, 0.30];
/// Vibrato pitch depth in cents at full depth.
const VIBRATO_CENTS: [f64; 3] = [16.0, 12.0, 30.0];
/// Vibrato breath-pressure modulation at full depth.
const VIBRATO_BREATH: [f64; 3] = [0.22, 0.06, 0.09];
/// Slow random breath-pressure fluctuation.
const FLUTTER: [f64; 3] = [0.03, 0.008, 0.012];
/// Slow random pitch drift in cents.
const DRIFT_CENTS: [f64; 3] = [2.5, 0.8, 1.5];
/// Reed resonance in hertz and damping.
const REED_HZ: [f64; 3] = [0.0, 2800.0, 2300.0];
const REED_Q: [f64; 3] = [0.0, 0.45, 0.55];
/// Output scale that normalises the three models.
const OUTPUT: [f64; 3] = [1.0, 1.0, 1.0];
/// Per-model loudness compensation in dB at MIDI notes 36, 42, ... 102.
const NOTE_DB: [[f64; 12]; 3] = [
    [
        -55.3, -53.1, -51.5, -51.6, -48.8, -41.2, -33.9, -29.3, -28.1, -27.9, -29.0, -29.6,
    ],
    [
        -1.3, -2.0, -1.9, -2.1, -1.8, -2.0, -1.7, -1.7, -1.0, -1.6, -1.4, -1.6,
    ],
    [
        -10.3, -11.2, -11.3, -10.4, -9.0, -7.4, -5.8, -3.8, -4.2, -5.4, -5.9, -5.9,
    ],
];

fn note_gain(model: usize, hz: f64) -> f64 {
    let position = ((69.0 + 12.0 * (hz / 440.0).log2() - 36.0) / 6.0).clamp(0.0, 10.999);
    let i = position as usize;
    let t = position - i as f64;
    let db = NOTE_DB[model][i] + (NOTE_DB[model][i + 1] - NOTE_DB[model][i]) * t;
    10.0_f64.powf(db / 20.0)
}

/// Blowing efforts at which [`DRIVE_DB`] is tabulated: default-breath
/// velocities 1, 27, 59, 93 and 127, then full wheel and aftertouch on top.
const DRIVE_POINTS: [f64; 6] = [0.011, 0.22, 0.44, 0.66, 0.875, 1.225];

/// Per-model loudness compensation in dB at [`DRIVE_POINTS`]. The
/// oscillators' own loudness range differs wildly between the jet and the
/// reeds; this maps all of them onto the same playable dynamic range, for
/// every source of breath alike.
const DRIVE_DB: [[f64; 6]; 3] = [
    [8.8, 4.1, 3.3, 1.9, 0.0, -4.7],
    [-2.6, 0.4, 3.6, 4.9, 0.0, -3.9],
    [-13.2, -10.8, -7.9, -4.7, 0.0, -1.5],
];

fn drive_gain(model: usize, drive: f64) -> f64 {
    let mut i = 0;
    while i < 4 && drive > DRIVE_POINTS[i + 1] {
        i += 1;
    }
    let t = ((drive - DRIVE_POINTS[i]) / (DRIVE_POINTS[i + 1] - DRIVE_POINTS[i])).clamp(0.0, 1.0);
    let db = DRIVE_DB[model][i] + (DRIVE_DB[model][i + 1] - DRIVE_DB[model][i]) * t;
    10.0_f64.powf(db / 20.0)
}

/// Soft notes of the flute and clarinet fall off towards the low register
/// far faster than the instruments do; dB per octave at zero effort,
/// pivoting on the middle of each range.
const SOFT_TILT: [(f64, f64); 3] = [(-6.5, 620.0), (-3.9, 520.0), (0.0, 300.0)];

fn soft_tilt(model: usize, hz: f64, drive: f64) -> f64 {
    let (slope, pivot) = SOFT_TILT[model];
    let octaves = (hz / pivot).log2().clamp(-2.5, 2.5);
    let effort = (drive / DRIVE_POINTS[4]).clamp(0.0, 1.0).powf(1.0 / 0.9);
    10.0_f64.powf(slope * (1.0 - effort) * octaves / 20.0)
}

/// Controller state shared by the voices of one scope.
#[derive(Clone, Copy)]
struct Controls {
    /// Added breath from CC2, aftertouch and the modulation wheel.
    drive: f64,
    wheel: f64,
    expression: f64,
    bend: f64,
}

struct AirColumn {
    /// Last output, and what is left of it after the voice was taken for a
    /// new note: a stolen voice fades over a few milliseconds instead of
    /// stepping to zero.
    last: f64,
    steal: f64,
    chord: ChordShare,
    // Allocation.
    active: bool,
    scope: u8,
    note: u8,
    age: u64,
    held: bool,
    sustained: bool,
    velocity: f64,
    measured: f64,
    // Gesture.
    envelope: f64,
    releasing: bool,
    release_step: f64,
    ring_left: f64,
    accent: f64,
    transition: f64,
    velocity_smooth: f64,
    seconds: f64,
    vibrato_start: f64,
    vibrato_phase: f64,
    growl_phase: f64,
    wander_fast: f64,
    wander_slow: f64,
    slow_noise: Rng,
    // Pitch and bore length.
    frequency: f64,
    sweep: bool,
    length: f64,
    length_step: f64,
    length_old: f64,
    crossfade: f64,
    crossfade_step: f64,
    jump: bool,
    trim: f64,
    period: f64,
    // Waveguide.
    bore: Delay,
    jet: Delay,
    lattice: Biquad,
    wall: OnePole,
    filter_hz: f64,
    filter_brightness: f64,
    loop_gain: f64,
    dc_in: f64,
    dc_out: f64,
    dc_pole: f64,
    steady: f64,
    steady_slew: f64,
    glitch_target: f64,
    air_gain_target: f64,
    glitch: f64,
    servo: f64,
    // Reed.
    reed: [f64; 2],
    reed_b: f64,
    reed_a: [f64; 2],
    mouth: f64,
    apex_length: f64,
    apex_tone: OnePole,
    beta: f64,
    zeta: f64,
    gamma: f64,
    gamma_target: f64,
    // Jet.
    jet_gain: f64,
    jet_gain_target: f64,
    jet_delay: f64,
    jet_offset: f64,
    jet_bias: f64,
    jet_tone: OnePole,
    // Turbulence.
    noise: Rng,
    noise_low: OnePole,
    noise_high: OnePole,
    hiss_band: Biquad,
    turbulence: f64,
    hiss: f64,
    // Pitch servo.
    tracker: Biquad,
    tracker_previous: f64,
    tracker_peak: f64,
    tracker_level: f64,
    clock: f64,
    last_crossing: f64,
    // Radiation voicing.
    dark: [Biquad; 2],
    dark_hz: f64,
    dark_floor: f64,
    dark_floor_target: f64,
    air: [OnePole; 2],
    air_gain: f64,
    air_hz: f64,
    fill: f64,
    flow_mean: f64,
    flow_slew: f64,
    dynamic: f64,
    effort: f64,
    swing: f64,
    swing_decay: f64,
    // Output.
    gain: f64,
    gain_target: f64,
    slew: f64,
    countdown: usize,
}
impl AirColumn {
    fn new(rate: f64) -> Self {
        let mut noise_low = OnePole::default();
        let mut noise_high = OnePole::default();
        noise_low.set(5200.0, rate);
        noise_high.set(350.0, rate);
        let mut hiss_band = Biquad::default();
        hiss_band.bandpass(3200.0, 0.55, rate);
        Self {
            active: false,
            scope: 0,
            note: 0,
            age: 0,
            held: false,
            sustained: false,
            velocity: 0.0,
            measured: 0.0,
            envelope: 0.0,
            releasing: false,
            release_step: 0.0,
            ring_left: 0.0,
            accent: 0.0,
            transition: 0.0,
            velocity_smooth: 0.0,
            seconds: 0.0,
            vibrato_start: 0.0,
            vibrato_phase: 0.0,
            growl_phase: 0.0,
            wander_fast: 0.0,
            wander_slow: 0.0,
            slow_noise: Rng::new(1),
            frequency: 440.0,
            sweep: false,
            length: 100.0,
            length_step: 0.0,
            length_old: 100.0,
            crossfade: 0.0,
            crossfade_step: 0.0,
            jump: true,
            trim: 0.0,
            period: 100.0,
            bore: Delay::new((rate / 15.0) as usize + 16),
            jet: Delay::new((rate / 30.0) as usize + 16),
            lattice: Biquad::default(),
            wall: OnePole::default(),
            filter_hz: 0.0,
            filter_brightness: -1.0,
            loop_gain: 0.9,
            dc_in: 0.0,
            dc_out: 0.0,
            dc_pole: 1.0 - TAU * 15.0 / rate,
            steady: 0.0,
            steady_slew: TAU * 12.0 / rate,
            glitch_target: 1.0,
            air_gain_target: 0.0,
            glitch: 1.0,
            servo: 1.0 / (0.015 * rate),
            reed: [0.0; 2],
            reed_b: 0.0,
            reed_a: [0.0; 2],
            mouth: 0.0,
            apex_length: 0.0,
            apex_tone: OnePole::default(),
            beta: 1.0,
            zeta: 0.4,
            gamma: 0.0,
            gamma_target: 0.0,
            jet_gain: 0.0,
            jet_gain_target: 0.0,
            jet_delay: 50.0,
            jet_offset: 0.3,
            jet_bias: 0.0,
            jet_tone: OnePole::default(),
            noise: Rng::new(1),
            noise_low,
            noise_high,
            hiss_band,
            turbulence: 0.0,
            hiss: 0.0,
            tracker: Biquad::default(),
            tracker_previous: 0.0,
            tracker_peak: 0.0,
            tracker_level: 0.0,
            clock: 0.0,
            last_crossing: 0.0,
            dark: [Biquad::default(), Biquad::default()],
            dark_hz: 0.0,
            dark_floor: 1.0,
            dark_floor_target: 1.0,
            air: [OnePole::default(), OnePole::default()],
            air_gain: -1.0,
            air_hz: 0.0,
            fill: 0.0,
            flow_mean: 0.0,
            flow_slew: 0.0,
            dynamic: 0.0,
            effort: 0.0,
            swing: 0.0,
            swing_decay: 0.0,
            gain: 0.0,
            gain_target: 0.0,
            slew: 1.0 - (-1.0 / (0.0015 * rate)).exp(),
            countdown: 0,
            last: 0.0,
            steal: 0.0,
            chord: ChordShare::NONE,
        }
    }
    fn clear(&mut self) {
        self.last = 0.0;
        self.steal = 0.0;
        self.bore.reset();
        self.jet.reset();
        self.jet_tone.reset();
        self.lattice.reset();
        self.wall.reset();
        self.noise_low.reset();
        self.noise_high.reset();
        self.hiss_band.reset();
        self.tracker.reset();
        for f in &mut self.dark {
            f.reset();
        }
        for f in &mut self.air {
            f.reset();
        }
        self.dark_hz = 0.0;
        self.air_hz = 0.0;
        self.flow_mean = 0.0;
        self.dark_floor = 1.0;
        self.dark_floor_target = 1.0;
        self.dynamic = 0.0;
        self.effort = 0.0;
        self.active = false;
        self.held = false;
        self.sustained = false;
        self.measured = 0.0;
        self.envelope = 0.0;
        self.releasing = false;
        self.ring_left = 0.0;
        self.accent = 0.0;
        self.swing = 0.0;
        self.transition = 0.0;
        self.seconds = 0.0;
        self.vibrato_start = 0.0;
        self.vibrato_phase = 0.0;
        self.growl_phase = 0.0;
        self.wander_fast = 0.0;
        self.wander_slow = 0.0;
        self.sweep = false;
        self.crossfade = 0.0;
        self.jump = true;
        self.trim = 0.0;
        self.filter_hz = 0.0;
        self.dc_in = 0.0;
        self.dc_out = 0.0;
        self.steady = 0.0;
        self.glitch_target = 1.0;
        self.glitch = 1.0;
        self.air_gain_target = 0.0;
        // Negative marks "not yet voiced": the first control update snaps to its target.
        self.air_gain = -1.0;
        self.reed = [0.0; 2];
        self.mouth = 0.0;
        self.apex_tone.reset();
        self.gamma = 0.0;
        self.gamma_target = 0.0;
        self.jet_gain = 0.0;
        self.jet_gain_target = 0.0;
        self.turbulence = 0.0;
        self.hiss = 0.0;
        self.tracker_previous = 0.0;
        self.tracker_peak = 0.0;
        self.tracker_level = 0.0;
        self.jet_offset = 0.0;
        self.clock = 0.0;
        self.last_crossing = 0.0;
        self.gain = 0.0;
        self.gain_target = 0.0;
        self.countdown = 0;
    }
    /// Starts a tongued note on a silent column.
    fn start(&mut self, note: u8, velocity: u8, scope: u8, serial: u64) {
        self.clear();
        self.note = note;
        self.velocity = f64::from(velocity.min(127)) / 127.0;
        self.velocity_smooth = self.velocity;
        self.scope = scope;
        self.held = true;
        self.active = true;
        self.accent = self.velocity * self.velocity;
        let seed = 0x718a_23c1 ^ u32::from(note) ^ (u32::from(scope) << 16);
        self.noise = Rng::new(seed ^ (serial as u32).wrapping_mul(0x9e37_79b9));
        self.slow_noise = Rng::new(seed.rotate_left(11) ^ 0x51ed_270b);
    }
    /// Moves a sounding column to another fingering without re-tonguing.
    fn finger(&mut self, note: u8, velocity: u8, glide: f64, rate: f64) {
        let retongue = self.releasing;
        self.note = note;
        self.velocity = f64::from(velocity.min(127)) / 127.0;
        self.held = true;
        self.sustained = false;
        self.releasing = false;
        self.ring_left = 0.0;
        if retongue {
            self.accent = self.velocity * self.velocity;
            self.vibrato_start = self.seconds;
        }
        if glide > 0.04 {
            // A long glide is a portamento: the bore length sweeps.
            self.sweep = true;
        } else {
            // A finger change opens another reflection path. Both bore
            // lengths coexist while the pad travels, then the new one wins.
            self.sweep = false;
            self.length_old = self.length;
            self.crossfade = 1.0;
            self.crossfade_step = 1.0 / (glide.max(0.002) * rate);
            self.jump = true;
            self.transition = 1.0;
        }
        self.countdown = 0;
    }
    fn release(&mut self, rate: f64, seconds: f64) {
        self.releasing = true;
        self.release_step = self.envelope.max(1.0e-3) / (seconds * rate / CTRL as f64).max(1.0);
        self.ring_left = RING_SECONDS;
    }
    #[allow(clippy::too_many_lines)]
    fn control(&mut self, rate: f64, p: &[f64; 14], model: usize, controls: Controls) {
        let dt = CTRL as f64 / rate;
        self.seconds += dt;
        if self.releasing {
            self.envelope = (self.envelope - self.release_step).max(0.0);
            if self.envelope == 0.0 {
                self.ring_left -= dt;
                if self.ring_left <= 0.0 {
                    self.clear();
                    return;
                }
            }
        } else {
            // Soft notes are tongued more gently.
            let attack = p[ATTACK] * 1.0 * (1.9 - 1.3 * self.velocity);
            self.envelope += (1.0 - self.envelope) * (1.0 - (-3.0 * dt / attack).exp());
        }
        self.accent *= (-dt / 0.045).exp();
        self.transition *= (-dt / 0.008).exp();
        self.velocity_smooth += (self.velocity - self.velocity_smooth) * (1.0 - (-dt / 0.02).exp());
        // Band-limited random walks, normalised to roughly unit deviation.
        let fast = TAU * 5.0 * dt;
        let slow = TAU * 1.3 * dt;
        self.wander_fast += (self.slow_noise.next() - self.wander_fast) * fast;
        self.wander_slow += (self.slow_noise.next() - self.wander_slow) * slow;
        let wander_fast = self.wander_fast / (0.577 * (fast * 0.5).sqrt());
        let wander_slow = self.wander_slow / (0.577 * (slow * 0.5).sqrt());

        let depth = (p[VIBRATO] + 0.6 * controls.wheel).min(1.2);
        let onset = ((self.seconds - self.vibrato_start - 0.18) / 0.35).clamp(0.0, 1.0);
        let onset = onset * onset * (3.0 - 2.0 * onset);
        self.vibrato_phase =
            (self.vibrato_phase + TAU * p[VIBRATO_RATE] * (1.0 + 0.03 * wander_slow) * dt) % TAU;
        let vibrato = self.vibrato_phase.sin() * depth * onset;
        self.growl_phase = (self.growl_phase + TAU * 78.0 * (1.0 + 0.08 * wander_fast) * dt) % TAU;
        let growl = p[GROWL] * (0.3 * self.growl_phase.sin() + 0.12 * self.slow_noise.next());

        let base = self.velocity_smooth.powf(0.9) * (0.45 + 0.85 * p[BREATH]);
        let drive = ((base + 0.35 * controls.drive)
            * (0.35 + 0.65 * controls.expression)
            * (1.0 + VIBRATO_BREATH[model] * vibrato + growl + FLUTTER[model] * wander_fast))
            .clamp(0.0, 1.3);

        let cents = p[TUNE] + VIBRATO_CENTS[model] * vibrato + DRIFT_CENTS[model] * wander_slow;
        let semitones = f64::from(self.note) + controls.bend + cents / 100.0;
        let target = 440.0 * 2.0_f64.powf((semitones - 69.0) / 12.0);
        if self.sweep && p[GLIDE] > 0.0 {
            let k = 1.0 - (-3.0 * dt / p[GLIDE]).exp();
            self.frequency *= (target / self.frequency).powf(k);
        } else {
            self.frequency = target;
        }
        let hz = self.frequency.clamp(16.0, rate * 0.2);
        let omega = TAU * hz / rate;
        let period = rate / hz;
        self.period = period;

        if (hz / self.filter_hz.max(1.0e-9) - 1.0).abs() > 0.003
            || p[BRIGHTNESS] != self.filter_brightness
        {
            self.filter_hz = hz;
            self.filter_brightness = p[BRIGHTNESS];
            // Brightness reshapes the flute's bore losses, but for the reeds
            // it only voices the radiated sound: their regime of oscillation
            // depends on the loop filter and must not move with a tone knob.
            let lattice = LATTICE_HZ[model]
                * if model == FLUTE {
                    2.0_f64.powf((p[BRIGHTNESS] - 0.5) * 1.6)
                } else {
                    1.0
                };
            let cutoff = lattice.hypot(LATTICE_TRACK[model] * hz);
            self.lattice.lowpass(cutoff.min(rate * 0.3), 0.6, rate);
            self.wall.set(WALL_HZ[model], rate);
            self.loop_gain = 1.0 - (WALL_LOSS[model] * (261.6 / hz).sqrt()).clamp(0.02, 0.3);
            self.tracker.bandpass(hz, 2.0, rate);
        }
        // Phase and magnitude of the whole reflection at the fundamental.
        let mut response = cmul(self.lattice.response(omega), self.wall.response(omega));
        if model == FLUTE {
            let (s, c) = omega.sin_cos();
            let (dr, di) = (1.0 - self.dc_pole * c, self.dc_pole * s);
            let den = dr * dr + di * di;
            let blocker = (
                ((1.0 - c) * dr + s * di) / den,
                (s * dr - (1.0 - c) * di) / den,
            );
            response = cmul(response, blocker);
        }
        let glitch = 1.0 - 0.4 * self.transition;
        let reflection = self.loop_gain * response.0.hypot(response.1);
        let lag = -response.1.atan2(response.0) / omega;

        let embouchure = p[EMBOUCHURE];
        let base_length = if model == FLUTE {
            // The jet rests off the labium centre by a fraction of its own
            // swing; this asymmetry is what feeds the even partials.
            let offset = (0.3 + 0.5 * embouchure) * self.tracker_level;
            self.jet_offset += (offset - self.jet_offset) * (1.0 - (-dt / 0.01).exp());
            self.jet_bias = self.jet_offset.tanh();
            // The jet amplifies low frequencies only, so the upper partials
            // ring freely in the bore instead of being fought by the jet.
            let jet_ratio = 1.0;
            self.jet_tone.set(jet_ratio * hz, rate);
            let jet_response = self.jet_tone.response(omega);
            let jet_lag = -jet_response.1.atan2(jet_response.0) / TAU;
            let threshold =
                (1.0 - reflection) / (reflection * jet_response.0.hypot(jet_response.1));
            let excess =
                1.08 + SPAN[model] * drive.powf(1.4) * (600.0 / hz).powf(0.7).clamp(0.5, 2.5);
            // A player overblows a note that has not spoken yet. The jet
            // swing a loop gain settles at follows from the describing
            // function of its saturation; below that the gain is raised,
            // so soft notes start as promptly as loud ones without
            // overshooting.
            let settled = 2.0 * (1.0 - 1.0 / excess).sqrt() * (1.0 + 0.4 * (excess - 1.0));
            let unspoken = (1.0 - self.swing / (0.8 * settled)).clamp(0.0, 1.0);
            self.swing_decay = (-hz / (3.0 * rate)).exp();
            self.jet_gain_target =
                threshold * self.envelope * (excess + 20.0 * unspoken) * (1.0 + 0.3 * self.accent);
            // The jet crosses to the labium in half a period; a hard attack
            // briefly speeds the jet, which favours the upper partials.
            self.jet_delay = (period * (0.5 - jet_lag) * (1.0 - 0.1 * self.accent)).max(2.0);
            self.turbulence = p[NOISE] * 1.6 * (0.05 + drive.powf(3.0));
            self.hiss = p[NOISE] * 0.04 * drive.powf(1.5) * self.envelope;
            period - lag
        } else {
            let mut load = (1.0 - reflection) / (1.0 + reflection);
            let length = if model == SAX {
                // A cone is acoustically a long cylinder in parallel with a
                // short open one as long as its missing apex: the reed sees
                // Helmholtz motion, as a bowed string does.
                let ratio = (APEX_SECONDS * hz).clamp(0.19, APEX_LIMIT);
                let s = (std::f64::consts::PI * ratio).sin();
                load /= s * s;
                self.apex_length = (period * ratio).max(2.0);
                self.apex_tone.set(6000.0, rate);
                self.beta = 0.5;
                self.zeta = (1.65 + 0.3 * embouchure).max(2.0 * load);
                period * (1.0 - ratio) - lag
            } else {
                self.apex_length = 0.0;
                self.beta = 1.0;
                self.zeta = 0.3 + 0.25 * embouchure;
                period * 0.5 - lag
            };
            let root =
                (load + (load * load + 3.0 * self.zeta * self.zeta).sqrt()) / (3.0 * self.zeta);
            let threshold = root * root;
            let margin = 0.012
                + if model == SAX {
                    0.12 * drive
                } else {
                    // Near threshold a clarinet is almost sinusoidal and
                    // only squares up as the reed starts to beat.
                    0.01 * drive + SPAN[model] * drive.powi(3)
                };
            // Just above threshold a reed takes seconds to speak, so the
            // player blows harder until the bore answers. The swing a
            // blowing pressure settles at grows as the root of its margin.
            let settled = 0.3 * margin.sqrt();
            let unspoken = (1.0 - self.swing / settled).clamp(0.0, 1.0);
            self.swing_decay = (-hz / (3.0 * rate)).exp();
            self.gamma_target =
                self.envelope * (threshold + margin + 0.2 * unspoken + 0.04 * self.accent);
            let reed_hz = REED_HZ[model].max(1.5 * hz) * (0.85 + 0.3 * embouchure);
            let w = TAU * reed_hz;
            let (a, b) = (rate * rate / (w * w), REED_Q[model] * rate / (2.0 * w));
            self.reed_b = 1.0 / (a + b);
            self.reed_a = [(2.0 * a - 1.0) / (a + b), -(a - b) / (a + b)];
            // Turbulence inside the reed channel perturbs the oscillation
            // itself, which a soft low saxophone note does not survive; its
            // breathiness is all radiated hiss.
            (self.turbulence, self.hiss) = if model == SAX {
                (0.0, p[NOISE] * 3.0)
            } else {
                (p[NOISE] * 0.1, p[NOISE] * (1.0 + 1.0 * drive.powi(3)))
            };
            self.fill = if model == SAX { 2.0 } else { 0.0 };
            self.flow_slew = (TAU * 0.5 * hz / rate).min(0.5);
            length
        };
        let target_length = (base_length * self.trim.exp()).max(2.0);
        if self.jump {
            self.jump = false;
            self.length = target_length;
            self.length_step = 0.0;
        } else {
            self.length_step = (target_length - self.length) / CTRL as f64;
        }
        // Radiation voicing: how much of the mouthpiece spectrum reaches the
        // listener as a function of blowing effort.
        let dynamic = drive.clamp(0.0, 1.0);
        self.dynamic += (dynamic - self.dynamic) * (1.0 - (-dt / 0.02).exp());
        // Vibrato and flutter are meant to be heard, so the loudness map
        // follows only the slow part of the effort.
        if self.effort == 0.0 {
            self.effort = drive;
        }
        self.effort += (drive - self.effort) * (1.0 - (-dt / 0.06).exp());
        let dynamic = self.dynamic;
        let tone = 2.0_f64.powf((p[BRIGHTNESS] - 0.5) * 2.0);
        let (dark_hz, floor, air_hz, air_gain) = match model {
            FLUTE => (
                0.0,
                1.0,
                6.0 * hz,
                // The low register of a flute is rich in upper partials and
                // the third octave is nearly a sine.
                (0.8 + 2.7 * dynamic) * (600.0 / hz).powf(1.0).min(2.5),
            ),
            SAX => (
                ((500.0 + 400.0 * dynamic) * tone).max(0.9 * hz),
                (0.004 + 0.2 * dynamic * dynamic) * tone * tone,
                0.0,
                0.0,
            ),
            _ => (
                ((700.0 + 1500.0 * dynamic) * tone).max(1.5 * hz),
                (0.02 + 0.98 * dynamic.powf(2.5)) * tone * tone,
                0.0,
                0.0,
            ),
        };
        self.dark_floor_target = floor.clamp(0.0, 1.0);
        if dark_hz > 0.0 && (dark_hz / self.dark_hz.max(1.0e-9) - 1.0).abs() > 0.01 {
            self.dark_hz = dark_hz;
            self.dark[0].lowpass(dark_hz.min(rate * 0.3), 0.541, rate);
            self.dark[1].lowpass(dark_hz.min(rate * 0.3), 1.307, rate);
        }
        self.air_gain_target = air_gain;
        if self.air_gain < 0.0 {
            self.air_gain = air_gain;
        }
        if air_hz > 0.0 && (air_hz / self.air_hz.max(1.0e-9) - 1.0).abs() > 0.01 {
            self.air_hz = air_hz;
            self.air[0].set(air_hz.min(rate * 0.3), rate);
            self.air[1].set(air_hz.min(rate * 0.3), rate);
        }
        self.glitch_target = glitch;
        self.gain_target = OUTPUT[model]
            * note_gain(model, hz)
            * drive_gain(model, self.effort)
            * soft_tilt(model, hz, self.effort)
            * (0.2 + 0.8 * controls.expression)
            * if self.releasing && self.envelope == 0.0 {
                (self.ring_left / RING_SECONDS).clamp(0.0, 1.0)
            } else {
                1.0
            };
    }
    fn tick(&mut self, model: usize) -> f64 {
        self.length += self.length_step;
        self.gain += (self.gain_target - self.gain) * self.slew;
        let mut arriving = self.bore.read(self.length);
        if self.crossfade > 0.0 {
            let w = self.crossfade * self.crossfade * (3.0 - 2.0 * self.crossfade);
            arriving += (self.bore.read(self.length_old) - arriving) * w;
            self.crossfade = (self.crossfade - self.crossfade_step).max(0.0);
        }
        // The player's ear: time the fundamental and trim the bore length.
        let tracked = self.tracker.process(arriving);
        self.clock += 1.0;
        if self.tracker_previous < 0.0 && tracked >= 0.0 {
            let crossing = self.clock - tracked / (tracked - self.tracker_previous);
            let measured = crossing - self.last_crossing;
            self.last_crossing = crossing;
            let error = (measured / self.period).ln();
            if self.tracker_peak > 0.01 && error.abs() < 0.2 && self.crossfade == 0.0 {
                let k = (measured * self.servo).min(0.5);
                self.trim = (self.trim - k * error).clamp(-0.3, 0.3);
            }
            self.tracker_level = self.tracker_peak;
            self.tracker_peak = 0.0;
        }
        self.tracker_previous = tracked;
        self.tracker_peak = self.tracker_peak.max(tracked.abs());

        let white = self.noise.next();
        let coloured = self.noise_low.process(white);
        let coloured = coloured - self.noise_high.process(coloured);
        // A pad in transit leaks part of the reflection. That energy is lost
        // inside the tube; it must not appear in the radiated difference.
        self.glitch += (self.glitch_target - self.glitch) * self.slew;
        let whole = self.lattice.process(self.wall.process(arriving)) * self.loop_gain;
        let reflected = whole * self.glitch;
        let absorbed = whole - reflected;
        let click = white * self.transition * 0.004;
        let radiated = if model == FLUTE {
            self.jet_gain += (self.jet_gain_target - self.jet_gain) * self.slew;
            let returning = reflected - self.dc_in + self.dc_pole * self.dc_out;
            self.dc_in = reflected;
            self.dc_out = crate::flush_denormal(returning);
            let deflection = self.jet_tone.process(self.jet.read(self.jet_delay));
            self.swing = (self.swing * self.swing_decay).max(deflection.abs());
            self.jet.push(-returning);
            let flow = self.jet_gain
                * ((deflection + self.jet_offset + coloured * self.turbulence + white * 1.0e-4)
                    .tanh()
                    - self.jet_bias);
            self.bore.push(returning + flow + click);
            arriving - returning - absorbed + self.hiss_band.process(white) * self.hiss
        } else {
            self.gamma += (self.gamma_target - self.gamma) * self.slew;
            let incoming = -reflected;
            let reed = self.reed_b * self.mouth
                + self.reed_a[0] * self.reed[0]
                + self.reed_a[1] * self.reed[1];
            self.reed = [crate::flush_denormal(reed), self.reed[0]];
            // Turbulence scales with the flow through the reed channel, so
            // it vanishes whenever the reed closes.
            let opening = (1.0 - self.gamma + reed).max(0.0);
            let w = self.zeta * opening * (1.0 + coloured * self.turbulence);
            let apex = if model == SAX {
                -0.98 * self.apex_tone.process(self.jet.read(self.apex_length))
            } else {
                incoming
            };
            let v = incoming + apex;
            let difference = self.gamma - v;
            let bw = self.beta * w;
            let flow =
                0.5 * difference.signum() * w * ((bw * bw + 4.0 * difference.abs()).sqrt() - bw);
            let mouth = v + self.beta * flow;
            self.mouth = mouth;
            if model == SAX {
                self.jet.push(mouth - apex);
            }
            self.bore.push(mouth - incoming + click);
            // Air rushing through the reed channel is heard directly as
            // well; it stops whenever the reed closes.
            // The pulsating part of the reed flow also reaches the bell; it
            // fills the spectral zeros the mouthpiece volume leaves in the
            // standing wave.
            self.flow_mean += (flow - self.flow_mean) * self.flow_slew;
            let pulsation = flow - self.flow_mean;
            self.swing = (self.swing * self.swing_decay).max(pulsation.abs());
            // The steady flow that feeds the bore is not radiated.
            let standing = arriving + incoming - absorbed;
            self.dc_out += (standing - self.dc_out) * self.flow_slew;
            standing - self.dc_out + pulsation * self.fill + coloured * flow.abs() * self.hiss
        };
        // The steady flow through the instrument is not sound.
        self.steady += (radiated - self.steady) * self.steady_slew;
        let mut voiced = radiated - self.steady;
        self.air_gain += (self.air_gain_target - self.air_gain) * self.slew;
        if self.air_gain > 0.0 {
            // Each stage rises 6 dB per octave above the corner.
            for stage in &mut self.air {
                voiced += self.air_gain * (voiced - stage.process(voiced));
            }
        }
        if self.dark_hz > 0.0 {
            self.dark_floor += (self.dark_floor_target - self.dark_floor) * self.slew;
            let low = self.dark[0].process(voiced);
            let low = self.dark[1].process(low);
            voiced = low + self.dark_floor * (voiced - low);
        }
        let output = voiced * self.gain;
        self.measured = self.measured * 0.999 + output.abs() * 0.001;
        self.chord.track(self.measured);
        output
    }
}

/// Early-reflection taps (seconds, gain) for the left and right outputs.
const ROOM_LEFT: [(f64, f64); 4] = [
    (0.0073, 0.11),
    (0.0131, -0.09),
    (0.0217, 0.07),
    (0.0319, 0.05),
];
const ROOM_RIGHT: [(f64, f64); 4] = [
    (0.0091, -0.1),
    (0.0157, 0.1),
    (0.0193, 0.07),
    (0.0343, -0.05),
];

/// Chord budget tables, one per model.
/// Source: tools/chord/calibrate.py on the raw chord peaks in
/// reports/gates/boundsfix-chord-RED-models-at-27dc2a35.log (ten notes) and
/// boundsfix-chord-raw-subsets-at-27dc2a35.log (one to eight notes), target 0.94.
const CHORD_COST: [ChordTable; 3] = [
    ChordTable {
        exponent: 1.8,
        cost: [
            0.7550, 0.4503, 0.5681, 0.3788, 0.3165, 0.3715, 0.2858, 0.4014,
        ],
    },
    ChordTable {
        exponent: 1.1,
        cost: [
            0.0132, 0.0959, 0.2623, 0.2697, 0.2841, 0.3119, 0.3689, 0.3689,
        ],
    },
    ChordTable {
        exponent: 1.2,
        cost: [
            0.2900, 0.2590, 0.2400, 0.2752, 0.2876, 0.2824, 0.2413, 0.2760,
        ],
    },
];

/// Four preallocated air columns with independently scoped mono legato.
pub struct Winds {
    voices: [AirColumn; 4],
    /// Notes have started since the chord budget was last shared out.
    unsettled: bool,
    parameters: [f64; 14],
    internal: f64,
    steal_decay: f64,
    oversample: usize,
    decimator: Halfband,
    room: Delay,
    room_tone: OnePole,
    room_left: [(usize, f64); 4],
    room_right: [(usize, f64); 4],
    tail: usize,
    tail_length: usize,
    tail_live: bool,
    age: u64,
    pedal: u32,
    wheel: [f64; 32],
    breath: [f64; 32],
    expression: [f64; 32],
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
        let oversample = if rate < 70_000.0 { 2 } else { 1 };
        let internal = rate * oversample as f64;
        let taps = |taps: [(f64, f64); 4]| taps.map(|(s, g)| (((s * rate) as usize).max(1), g));
        let mut room_tone = OnePole::default();
        room_tone.set(4500.0, rate);
        Self {
            voices: std::array::from_fn(|_| AirColumn::new(internal)),
            unsettled: false,
            parameters: std::array::from_fn(|i| PARAMETERS[i].default),
            internal,
            steal_decay: (-1.0 / (0.002 * internal)).exp(),
            oversample,
            decimator: Halfband::new(),
            room: Delay::new((rate * 0.04) as usize + 8),
            room_tone,
            room_left: taps(ROOM_LEFT),
            room_right: taps(ROOM_RIGHT),
            tail: 0,
            tail_length: (rate * 0.04) as usize + 64,
            tail_live: false,
            age: 0,
            pedal: 0,
            wheel: [0.0; 32],
            breath: [0.0; 32],
            expression: [1.0; 32],
            pressure: 0.0,
            bend: 0.0,
            bend_range: 2,
            held: [[0; 128]; 32],
            repeats: [[0; 128]; 32],
            order: [[0; 128]; 32],
        }
    }
    fn silence(&mut self) {
        self.decimator.reset();
        self.room.reset();
        self.room_tone.reset();
        self.tail = 0;
        self.tail_live = false;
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
            v.finger(note, velocity, self.parameters[GLIDE], self.internal);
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
        let table = &CHORD_COST[(self.parameters[MODEL] as usize).min(2)];
        let scale = 0.4 + 0.6 * f64::from(velocity.min(127)) / 127.0;
        self.unsettled = true;
        let v = &mut self.voices[index];
        let carried = v.last;
        v.start(note, velocity, scope, self.age);
        v.steal = carried;
        v.chord.begin(table, f64::from(note), scale);
        v.age = self.age;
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
            v.finger(
                n as u8,
                self.held[scope as usize][n],
                self.parameters[GLIDE],
                self.internal,
            );
            return;
        }
        v.held = false;
        v.sustained = self.pedal & (1 << scope) != 0;
        if !v.sustained {
            v.release(self.internal, self.parameters[RELEASE]);
        }
    }
    fn control_change_scoped(&mut self, controller: u8, value: u8, scope: u8) {
        if scope > 31 {
            return;
        }
        match controller {
            1 => self.wheel[scope as usize] = f64::from(value.min(127)) / 127.0,
            2 => self.breath[scope as usize] = f64::from(value.min(127)) / 127.0,
            11 => self.expression[scope as usize] = f64::from(value.min(127)) / 127.0,
            64 => {
                if value >= 64 {
                    self.pedal |= 1 << scope;
                } else {
                    self.pedal &= !(1 << scope);
                    for v in &mut self.voices {
                        if v.active && v.scope == scope && v.sustained && !v.held {
                            v.sustained = false;
                            v.release(self.internal, self.parameters[RELEASE]);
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
        self.voices.iter().any(|v| v.active && v.scope >= 16) || (self.tail > 0 && self.tail_live)
    }
    fn reset(&mut self) {
        for v in &mut self.voices {
            v.clear();
        }
        self.silence();
        self.held.fill([0; 128]);
        self.repeats.fill([0; 128]);
        self.order.fill([0; 128]);
        self.pedal = 0;
        self.age = 0;
        self.wheel.fill(0.0);
        self.breath.fill(0.0);
        self.expression.fill(1.0);
        self.pressure = 0.0;
        self.bend = 0.0;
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
        let mut sounding = false;
        let mut live = false;
        for v in &self.voices {
            sounding |= v.active;
            live |= v.active && v.scope >= 16;
        }
        if sounding {
            self.tail = self.tail_length;
            self.tail_live = live;
        } else if self.tail == 0 {
            return;
        } else {
            self.tail -= 1;
            if self.tail == 0 {
                self.silence();
                return;
            }
        }
        let model = self.parameters[MODEL] as usize;
        let bend = self.bend * f64::from(self.bend_range);
        let mut dry = 0.0;
        for _ in 0..self.oversample {
            let mut sum = 0.0;
            for v in &mut self.voices {
                if !v.active {
                    continue;
                }
                if v.countdown == 0 {
                    v.countdown = CTRL;
                    let scope = v.scope as usize;
                    let controls = Controls {
                        drive: self.breath[scope] + self.pressure * 0.5 + self.wheel[scope] * 0.25,
                        wheel: self.wheel[scope],
                        expression: self.expression[scope],
                        bend,
                    };
                    v.control(self.internal, &self.parameters, model, controls);
                    if !v.active {
                        continue;
                    }
                }
                v.countdown -= 1;
                let mut x = v.tick(model) * v.chord.gain();
                if v.steal != 0.0 {
                    x += v.steal;
                    v.steal *= self.steal_decay;
                    if v.steal.abs() < 1.0e-9 {
                        v.steal = 0.0;
                    }
                }
                v.last = x;
                sum += x;
            }
            if self.oversample == 2 {
                self.decimator.push(sum);
            } else {
                dry = sum;
            }
        }
        if self.oversample == 2 {
            dry = self.decimator.output();
        }
        dry *= self.parameters[LEVEL];
        // A few decorrelated early reflections place the mono column in a
        // small room; the direct sound stays centred and mono compatible.
        let (mut l, mut r) = (dry, dry);
        for (delay, gain) in self.room_left {
            l += gain * self.room.tap(delay);
        }
        for (delay, gain) in self.room_right {
            r += gain * self.room.tap(delay);
        }
        self.room
            .push(crate::flush_denormal(self.room_tone.process(dry)));
        *left += l as f32;
        *right += r as f32;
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
                // The room reflections differ between the channels.
                assert!(l.is_finite() && r.is_finite());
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
