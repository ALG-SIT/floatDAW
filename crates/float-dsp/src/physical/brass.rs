//! Self-excited lip-valve / bore waveguide brass instruments.
//!
//! Signal flow of one voice, running at twice the host rate:
//!
//! * **Bore loop.** The wave sent into the tube returns after one period of the
//!   played note (the standing wave the player locks to) and, more weakly,
//!   after the round trip of the whole tube (valve/slide length, `n` periods).
//!   The second path adds the neighbouring tube resonances, so attacks and
//!   slurs pass through the real instrument's "slots".
//! * **Lip valve.** The lip is a mass-spring resonator driven by the returning
//!   bore pressure. Its displacement opens a one-sided valve (closed lips pass
//!   no flow, wide lips saturate). Mouth pressure sets the loop gain: just
//!   above threshold the motion is sinusoidal, at high pressure the lips slam
//!   shut each cycle. Oscillation exists only through bore feedback.
//! * **Nonlinear propagation.** On its way to the bell the outgoing wave
//!   steepens (pressure-dependent sound speed); this "brassy" enrichment grows
//!   with dynamic level and tube length (trombone > trumpet > horn).
//! * **Bell.** Low frequencies are reflected, high frequencies radiate: a
//!   third-order highpass at the bell cutoff gives each instrument its
//!   formant. The horn adds the hand-in-bell lowpass.
//!
//! Breath turbulence is injected at the lips (so the tube colours it), pitch
//! and pressure carry slow player-like fluctuation, and overlapping notes slur
//! with a valve dip (trumpet, horn) or a slide glide (trombone).
use super::PhysicalModel;
use super::core::{ChordShare, ChordTable, DelayLine, Noise, settle_chord};
use super::oversample::HalfBand;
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

/// Fixed acoustic description of one instrument.
struct Model {
    /// Lowest fundamental of the open tube (concert pitch, Hz).
    open: f64,
    /// Bell cutoff: below it the bell reflects, above it it radiates.
    bell: f64,
    /// Upper radiation limit (hand in the bell for the horn).
    top: f64,
    /// Lip-pulse smoothness: lowpass corner at rest and its growth with effort (Hz).
    soft: (f64, f64),
    /// Nonlinear steepening per unit pressure (seconds).
    steepening: f64,
    /// Share of the reflection that returns after the full tube round trip.
    tube: f64,
    /// Exponent of output level against playing effort.
    dynamics: f64,
    /// Glide time multiplier (the trombone slide is slower than a valve).
    glide: f64,
    /// Depth of the pressure dip while a valve moves during a slur.
    valve_dip: f64,
    /// Output trim.
    gain: f64,
}
const MODELS: [Model; 3] = [
    Model {
        open: 116.54,
        bell: 1150.0,
        top: 9000.0,
        soft: (700.0, 5200.0),
        steepening: 0.22e-3,
        tube: 0.3,
        dynamics: 0.2,
        glide: 1.0,
        valve_dip: 0.45,
        gain: 1.0,
    },
    Model {
        open: 58.27,
        bell: 560.0,
        top: 8000.0,
        soft: (450.0, 16000.0),
        steepening: 1.0e-3,
        tube: 0.3,
        dynamics: 0.3,
        glide: 2.5,
        valve_dip: 0.0,
        gain: 1.15,
    },
    Model {
        open: 43.65,
        bell: 430.0,
        top: 3600.0,
        soft: (330.0, 3800.0),
        steepening: 0.1e-3,
        tube: 0.3,
        dynamics: 0.2,
        glide: 1.0,
        valve_dip: 0.35,
        gain: 1.45,
    },
];
/// Rest opening of the lips relative to the opening at which flow saturates.
const REST_OPENING: f64 = 0.45;
/// Bell reflection magnitude at low frequency.
const REFLECTION: f64 = 0.94;
/// Samples between control-rate updates (pitch, coefficients, player noise).
const CONTROL: usize = 32;

/// Flow through the lip opening: none while closed, with a rounded onset.
fn valve(opening: f64) -> f64 {
    if opening <= 0.0 {
        0.0
    } else {
        opening * opening / (opening + 0.3 * REST_OPENING)
    }
}

// Coefficient updates preserve filter state during bend/glide and automation.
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
    fn highpass(&mut self, rate: f64, frequency: f64, q: f64) {
        let (s, c) = (TAU * frequency.min(rate * 0.45) / rate).sin_cos();
        let a = s / (2.0 * q);
        let a0 = 1.0 + a;
        self.coefficients(
            (1.0 + c) / (2.0 * a0),
            -(1.0 + c) / a0,
            (1.0 + c) / (2.0 * a0),
            -2.0 * c / a0,
            (1.0 - a) / a0,
        );
    }
    /// Constant-peak bandpass: unity gain and zero phase at `frequency`.
    fn bandpass(&mut self, rate: f64, frequency: f64, q: f64) {
        let (s, c) = (TAU * frequency.min(rate * 0.45) / rate).sin_cos();
        let a = s / (2.0 * q);
        self.coefficients(
            a / (1.0 + a),
            0.0,
            -a / (1.0 + a),
            -2.0 * c / (1.0 + a),
            (1.0 - a) / (1.0 + a),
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

/// Magnitude of a second-order highpass (`high`) or lowpass at `ratio = f / corner`.
fn second_order(ratio: f64, q: f64, high: bool) -> f64 {
    let r2 = ratio * ratio;
    let denominator = ((1.0 - r2).powi(2) + r2 / (q * q)).sqrt();
    if high {
        r2 / denominator
    } else {
        1.0 / denominator
    }
}

struct LipVoice {
    /// Last output, and what is left of it after the voice was taken for a
    /// new note: a stolen voice fades over a few milliseconds instead of
    /// stepping to zero.
    last: f64,
    steal: f64,
    chord: ChordShare,
    bore: DelayLine,
    path: DelayLine,
    lip: Filter,
    soft: Filter,
    bell: Filter,
    top: Filter,
    mute_filter: Filter,
    air: Filter,
    noise: Noise,
    reflected: f64,
    blocked: f64,
    bell_low: f64,
    previous: f64,
    slope: f64,
    swing: f64,
    flow: f64,
    inertia: f64,
    last_motion: f64,
    since_crossing: f64,
    trim: f64,
    envelope: f64,
    release_step: f64,
    release_left: usize,
    age: u64,
    scope: u8,
    note: u8,
    down: bool,
    active: bool,
    velocity: f64,
    effort: f64,
    frequency: f64,
    target: f64,
    delay: f64,
    delay_step: f64,
    delay_goal: f64,
    period: f64,
    harmonic: f64,
    harmonic_old: f64,
    harmonic_fade: f64,
    pole: f64,
    block: f64,
    drive: f64,
    normal: f64,
    normal_goal: f64,
    normal_at: f64,
    warp: f64,
    slur: f64,
    slow: f64,
    slow_goal: f64,
    slow_clock: f64,
    fast: f64,
    fast_goal: f64,
    fast_clock: f64,
    vibrato_phase: f64,
    tongue: usize,
    onset: f64,
    onset_decay: f64,
    tongue_length: f64,
    samples: usize,
    measured: f64,
}
impl LipVoice {
    fn new(rate: f64) -> Self {
        Self {
            bore: DelayLine::new((rate / 7.0).ceil() as usize + 8),
            path: DelayLine::new((rate * 0.0009).ceil() as usize + 16),
            lip: Filter::default(),
            soft: Filter::default(),
            bell: Filter::default(),
            top: Filter::default(),
            mute_filter: Filter::default(),
            air: Filter::default(),
            noise: Noise::new(1),
            reflected: 0.0,
            blocked: 0.0,
            bell_low: 0.0,
            previous: 0.0,
            slope: 0.0,
            swing: 0.0,
            flow: 0.0,
            inertia: 1.0,
            last_motion: 0.0,
            since_crossing: -1.0,
            trim: 0.0,
            envelope: 0.0,
            release_step: 0.0,
            release_left: 0,
            age: 0,
            scope: 0,
            note: 0,
            down: false,
            active: false,
            velocity: 0.0,
            effort: 0.0,
            frequency: 440.0,
            target: 440.0,
            delay: 100.0,
            delay_step: 0.0,
            delay_goal: 100.0,
            period: 100.0,
            harmonic: 1.0,
            harmonic_old: 1.0,
            harmonic_fade: 1.0,
            last: 0.0,
            steal: 0.0,
            chord: ChordShare::NONE,
            pole: 0.0,
            block: 0.0,
            drive: 0.0,
            normal: 0.0,
            normal_goal: 0.0,
            normal_at: 0.0,
            warp: 0.0,
            slur: 0.0,
            slow: 0.0,
            slow_goal: 0.0,
            slow_clock: 0.0,
            fast: 0.0,
            fast_goal: 0.0,
            fast_clock: 0.0,
            vibrato_phase: 0.0,
            tongue: 0,
            onset: 0.0,
            onset_decay: 0.0,
            tongue_length: 1.0,
            samples: 0,
            measured: 0.0,
        }
    }
    fn clear(&mut self) {
        self.last = 0.0;
        self.steal = 0.0;
        self.bore.reset();
        self.path.reset();
        for filter in [
            &mut self.lip,
            &mut self.soft,
            &mut self.bell,
            &mut self.top,
            &mut self.mute_filter,
            &mut self.air,
        ] {
            filter.reset();
        }
        self.reflected = 0.0;
        self.blocked = 0.0;
        self.bell_low = 0.0;
        self.previous = 0.0;
        self.slope = 0.0;
        self.swing = 0.0;
        self.flow = 0.0;
        self.last_motion = 0.0;
        self.since_crossing = -1.0;
        self.trim = 0.0;
        self.envelope = 0.0;
        self.active = false;
        self.down = false;
        self.release_left = 0;
        self.samples = 0;
        self.measured = 0.0;
        self.slur = 0.0;
        self.slow = 0.0;
        self.slow_goal = 0.0;
        self.slow_clock = 0.0;
        self.fast = 0.0;
        self.fast_goal = 0.0;
        self.fast_clock = 0.0;
        self.vibrato_phase = 0.0;
        self.normal_at = 0.0;
        self.harmonic_fade = 1.0;
        self.tongue = 0;
    }
    /// Playing effort (0..~1.3) from velocity, the pressure control and aftertouch/breath.
    fn effort_goal(&self, p: &[f64; 13], expression: f64) -> f64 {
        (self.velocity * (0.65 + 0.7 * p[1]) + 0.2 * expression).clamp(0.02, 1.2)
    }
    /// Tunes the loop and the radiation filters to `frequency`.
    fn configure(&mut self, rate: f64, p: &[f64; 13], frequency: f64) {
        let model = &MODELS[p[0] as usize];
        let frequency = frequency.clamp(8.0, rate * 0.2);
        let omega = TAU * frequency / rate;
        let (s, c) = omega.sin_cos();
        // Lip resonator: zero phase at the played pitch. Tension narrows it.
        self.lip.bandpass(rate, frequency, 3.0 + 6.0 * p[2]);
        // Bell reflection lowpass. It follows the note so every pitch has the
        // same loop gain; the absolute bell colour is applied on radiation.
        let corner = (3.5 * frequency).clamp(900.0, rate * 0.2);
        self.pole = (-TAU * corner / rate).exp();
        self.block = 1.0 - (-TAU * 12.0 / rate).exp();
        let lag = (self.pole * s).atan2(1.0 - self.pole * c);
        // One-pole DC blocker H = 1 - b / (1 - (1 - b) z^-1): phase lead at the pitch.
        let k = 1.0 - self.block;
        let (re, im) = (1.0 - k * c, k * s);
        let (num_re, num_im) = (re - self.block, im);
        let lead = num_im.atan2(num_re) - im.atan2(re);
        let magnitude =
            (1.0 - self.pole) / (1.0 - 2.0 * self.pole * c + self.pole * self.pole).sqrt();
        self.period = TAU / omega;
        self.inertia = 96_000.0 / rate;
        // Small-signal lag of the flow inertia (one-pole at the rest opening).
        let follow = (0.26 * self.inertia).min(1.0);
        let inertia_lag = ((1.0 - follow) * s).atan2(1.0 - (1.0 - follow) * c);
        self.delay_goal = ((TAU - lag + lead - inertia_lag) / omega + self.trim).max(2.0);
        self.delay_step = (self.delay_goal - self.delay) / CONTROL as f64;
        let slope = 1.6 / 1.69;
        self.drive = 1.0 / (slope * REFLECTION * magnitude);
        // Radiation.
        let bell = model.bell * 2.0_f64.powf(0.5 - p[3]);
        self.bell.highpass(rate, bell, 0.8);
        self.top
            .lowpass(rate, model.top * 2.0_f64.powf(0.5 - p[3]), 0.6);
        self.mute_filter.highpass(rate, 1500.0, 1.6);
        self.air.bandpass(rate, 2600.0, 0.5);
        // Level compensation across the range: the bell radiates low notes
        // only through their upper harmonics, like the real instrument.
        if (frequency / self.normal_at - 1.0).abs() > 0.004 || self.normal_at == 0.0 {
            self.normal_at = frequency;
            let soft = (model.soft.0 + 0.36 * model.soft.1).max(1.2 * frequency);
            let mut power = 0.0;
            for harmonic in 1..=24 {
                let hz = frequency * f64::from(harmonic);
                let ratio = hz / bell;
                let radiated =
                    second_order(ratio, 0.8, true) * ratio / (1.0 + ratio * ratio).sqrt();
                let level =
                    f64::from(harmonic).powf(-1.2) * radiated * second_order(hz / soft, 0.6, false);
                power += level * level;
            }
            self.normal_goal = 1.0 / power.sqrt().max(0.02);
        }
    }
    fn release(&mut self, rate: f64, seconds: f64) {
        self.release_left = (rate * seconds).max(1.0) as usize;
        self.release_step = self.envelope / self.release_left as f64;
        self.down = false;
    }
    /// Control-rate update: pitch, player fluctuation, coefficients.
    fn control(&mut self, rate: f64, p: &[f64; 13], bend: f64, expression: f64, modulation: f64) {
        let model = &MODELS[p[0] as usize];
        let dt = CONTROL as f64 / rate;
        let seconds = self.samples as f64 / rate;
        let glide = p[7] * model.glide;
        let step = if glide > 0.0 {
            1.0 - (-dt / glide).exp()
        } else {
            1.0
        };
        self.frequency += (self.target - self.frequency) * step;
        // Slow drift and faster jitter of the embouchure (both zero-mean).
        self.slow_clock += dt * 7.0;
        if self.slow_clock >= 1.0 {
            self.slow_clock -= 1.0;
            self.slow_goal = self.noise.sample();
        }
        self.fast_clock += dt * 43.0;
        if self.fast_clock >= 1.0 {
            self.fast_clock -= 1.0;
            self.fast_goal = self.noise.sample();
        }
        self.slow += (self.slow_goal - self.slow) * (1.0 - (-dt / 0.11).exp());
        self.fast += (self.fast_goal - self.fast) * (1.0 - (-dt / 0.012).exp());
        let depth = (p[6] + 12.0 * modulation) * ((seconds - 0.15) * 4.0).clamp(0.0, 1.0);
        self.vibrato_phase = (self.vibrato_phase + dt * 5.3 * (1.0 + 0.05 * self.slow)).fract();
        let vibrato = (TAU * self.vibrato_phase).sin() * depth;
        // Soft notes are approached from slightly below.
        let scoop = (4.0 + 10.0 * (1.0 - self.effort).max(0.0)) * (-seconds / 0.03).exp();
        let cents = bend * 100.0 + p[10] + vibrato + 2.5 * self.slow + 1.2 * self.fast - scoop;
        self.configure(rate, p, self.frequency * 2.0_f64.powf(cents / 1200.0));
        self.effort += (self.effort_goal(p, expression) - self.effort) * (1.0 - (-dt / 0.02).exp());
        self.normal += (self.normal_goal - self.normal) * (1.0 - (-dt / 0.02).exp());
        self.slur *= (-dt / 0.014).exp();
        self.harmonic_fade = (self.harmonic_fade + dt / 0.008).min(1.0);
        let corner = (model.soft.0 + model.soft.1 * self.effort * self.effort)
            .max(1.2 * self.frequency)
            * (1.0 + 0.03 * self.fast);
        self.soft.lowpass(rate, corner, 0.6);
        self.warp = model.steepening * self.effort * self.effort * rate;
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
        let model = &MODELS[p[0] as usize];
        if self.samples.is_multiple_of(CONTROL) {
            self.control(rate, p, bend, expression, modulation);
        }
        self.samples += 1;
        self.delay += self.delay_step;

        // Bell reflections: the played standing wave plus the whole-tube round trip.
        let short = self.bore.read(self.delay);
        let incoming = if self.harmonic > 1.0 || self.harmonic_fade < 1.0 {
            let long = self
                .bore
                .read(self.delay + (self.harmonic - 1.0) * self.period);
            let long = if self.harmonic_fade < 1.0 {
                let old = self
                    .bore
                    .read(self.delay + (self.harmonic_old - 1.0) * self.period);
                old + (long - old) * self.harmonic_fade
            } else {
                long
            };
            short + model.tube * (long - short)
        } else {
            short
        };
        self.reflected = flush_denormal((1.0 - self.pole) * incoming + self.pole * self.reflected);
        self.blocked = flush_denormal(self.blocked + self.block * (self.reflected - self.blocked));
        let returning = REFLECTION * (self.reflected - self.blocked);

        // Lip valve. Mouth pressure sets the loop gain relative to threshold.
        let motion = self.lip.process(returning);
        // The player's ear: the embouchure is corrected until the sounding
        // period matches the intended pitch, whatever the blowing pressure.
        if self.since_crossing >= 0.0 {
            self.since_crossing += 1.0;
        }
        if self.last_motion < 0.0 && motion >= 0.0 {
            let fraction = motion / (motion - self.last_motion);
            if self.since_crossing >= 0.0 {
                let error = self.since_crossing - fraction - self.period;
                if error.abs() < 0.05 * self.period && self.swing > 1e-4 {
                    self.trim =
                        (self.trim - 0.1 * error).clamp(-0.08 * self.period, 0.08 * self.period);
                }
            }
            self.since_crossing = fraction;
        }
        self.last_motion = motion;
        let pressure = (2.0 + 6.0 * self.effort * self.effort)
            * self.envelope
            * (1.0 - model.valve_dip * self.slur)
            * (1.0 + 0.04 * self.slow)
            * (1.0 + 1.5 * self.onset);
        self.onset *= self.onset_decay;
        // Harder blowing presses the lips together for more of each cycle:
        // the flow becomes a narrower pulse and gains even harmonics.
        self.swing = motion.abs().max(self.swing * (1.0 - 30.0 / rate));
        // The lip swing is limited by this closure, not by a ceiling: the
        // larger the swing, the shorter the open phase.
        let swing = pressure * self.drive * self.swing / REST_OPENING;
        let skew = 0.88 * swing / (swing + 2.0);
        let opening = REST_OPENING + pressure * self.drive * (motion - skew * self.swing);
        // Air inertia in the lip channel: flow builds quickly through open
        // lips and is cut off as they close, which skews each pulse.
        let follow = ((0.06 + 0.2 * opening.max(0.0) / REST_OPENING) * self.inertia).min(1.0);
        self.flow += follow * (valve(opening) - valve(REST_OPENING) - self.flow);
        let flow = self.flow;
        let white = self.noise.sample();
        let breath = p[5] * (1.3 * self.effort * self.effort).min(1.6);
        // Turbulence scales with the flow through the open lips.
        let turbulence = white * breath * 0.6 * (0.25 + valve(opening)) * self.envelope;
        // Tongue release: one puff of air about half a period long.
        let tongue = if self.tongue > 0 {
            self.tongue -= 1;
            let phase = self.tongue as f64 / self.tongue_length;
            (0.1 + 0.3 * self.effort.min(1.0)) * (TAU * phase).sin() * (1.0 + 0.2 * white)
        } else {
            0.0
        };
        self.bore.push(flow + turbulence + tongue);

        // Towards the bell: lip-pulse smoothness, then nonlinear steepening.
        let smooth = self.soft.process(flow + turbulence);
        self.path.push(smooth);
        let slope = (smooth - self.previous).abs();
        self.previous = smooth;
        self.slope = slope.max(self.slope * (1.0 - 20.0 / rate));
        let centre = rate * 0.00035 + 4.0;
        let warp = self.warp.min(0.9 / self.slope.max(1e-9));
        let advance = (warp * smooth).clamp(-rate * 0.0003, rate * 0.0003);
        let steep = self.path.read(centre - advance);

        // Bell radiation (third-order highpass) and upper limit.
        let bell = model.bell * 2.0_f64.powf(0.5 - p[3]);
        let coefficient = 1.0 - (-TAU * bell / rate).exp();
        self.bell_low = flush_denormal(self.bell_low + coefficient * (steep - self.bell_low));
        let radiated = self.top.process(self.bell.process(steep - self.bell_low));
        let muted = self.mute_filter.process(radiated);
        let air = self.air.process(white) * breath * 0.3;
        let output = (radiated + (0.8 * muted - radiated) * p[4] + air)
            * self.envelope
            * (1.0 + 0.035 * self.slow + 0.02 * self.fast)
            * self.effort.powf(model.dynamics)
            * self.normal
            * model.gain
            * 0.176;
        self.measured += 0.001 * (output.abs() - self.measured);
        self.chord.track(self.measured);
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

/// Which tube harmonic the player uses for `frequency` on this instrument.
fn tube_harmonic(model: usize, frequency: f64) -> f64 {
    (frequency / MODELS[model].open - 0.02).ceil().max(1.0)
}

/// Chord budget tables, one per model.
/// Source: tools/chord/calibrate.py on the raw chord peaks in
/// reports/gates/boundsfix-chord-RED-models-at-27dc2a35.log (ten notes) and
/// boundsfix-chord-raw-subsets-at-27dc2a35.log (one to eight notes), target 0.94.
const CHORD_COST: [ChordTable; 3] = [
    ChordTable {
        exponent: 1.8,
        cost: [
            0.4689, 0.2804, 0.4652, 0.3243, 0.5938, 0.4950, 0.2677, 0.2677,
        ],
    },
    ChordTable {
        exponent: 1.4,
        cost: [
            0.3698, 0.2998, 0.2915, 0.2982, 0.3774, 0.2908, 0.1824, 0.1824,
        ],
    },
    ChordTable {
        exponent: 2.0,
        cost: [
            0.3924, 0.4942, 0.5166, 0.6116, 0.5605, 0.4558, 0.3510, 0.3510,
        ],
    },
];

/// Four preallocated brass voices, with scoped mono legato by default.
pub struct Brass {
    voices: [LipVoice; 4],
    /// Notes have started since the chord budget was last shared out.
    unsettled: bool,
    decimator: HalfBand,
    parameters: [f64; 13],
    rate: f64,
    steal_decay: f64,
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
            unsettled: false,
            decimator: HalfBand::new(),
            parameters: std::array::from_fn(|i| PARAMETERS[i].default),
            rate,
            steal_decay: (-1.0 / (0.002 * rate)).exp(),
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
    fn retarget(&mut self, index: usize, note: u8) {
        let model = self.parameters[0] as usize;
        let v = &mut self.voices[index];
        v.note = note;
        v.target = 440.0 * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0);
        let harmonic = tube_harmonic(model, v.target);
        if harmonic != v.harmonic {
            v.harmonic_old = v.harmonic;
            v.harmonic = harmonic;
            v.harmonic_fade = 0.0;
        }
        v.slur = 1.0;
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
            && let Some(index) = self
                .voices
                .iter()
                .position(|v| v.active && v.scope == scope && v.down)
        {
            self.retarget(index, note);
            self.voices[index].velocity = f64::from(velocity.min(127)) / 127.0;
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
        let model = self.parameters[0] as usize;
        let expression = self.pressure + self.breath[s];
        self.unsettled = true;
        let v = &mut self.voices[index];
        let carried = v.last;
        v.clear();
        v.steal = carried;
        v.chord.begin(
            &CHORD_COST[model.min(2)],
            f64::from(note),
            0.4 + 0.6 * f64::from(velocity.min(127)) / 127.0,
        );
        self.age = self.age.wrapping_add(1);
        v.age = self.age;
        v.scope = scope;
        v.note = note;
        v.down = true;
        v.active = true;
        v.velocity = f64::from(velocity.min(127)) / 127.0;
        v.target = frequency;
        v.frequency = frequency;
        v.harmonic = tube_harmonic(model, frequency);
        v.harmonic_old = v.harmonic;
        v.noise = Noise::new(0x3217 + u32::from(note));
        v.effort = v.effort_goal(&self.parameters, expression);
        v.configure(self.rate, &self.parameters, frequency);
        v.delay = v.delay_goal;
        v.delay_step = 0.0;
        v.normal = v.normal_goal;
        // The tongue releases a short burst of air into the mouthpiece. It is a
        // one-off initial condition: the note itself only grows through bore feedback.
        v.onset = 1.0;
        v.onset_decay = (-1.0 / (self.rate * 0.025)).exp();
        v.tongue = v.period.max(2.0) as usize;
        v.tongue_length = v.tongue as f64;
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
        if let Some(index) = self
            .voices
            .iter()
            .enumerate()
            .filter(|(_, v)| v.active && v.down && v.scope == scope && v.note == note)
            .min_by_key(|(_, v)| v.age)
            .map(|(i, _)| i)
        {
            if self.parameters[11] == 1.0 && self.held_len[s] > 0 {
                self.retarget(index, self.held[s][self.held_len[s] - 1]);
            } else if self.sustain & (1 << scope) == 0 {
                self.voices[index].release(self.rate, self.parameters[9]);
            } else {
                self.voices[index].down = false;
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
        self.decimator.reset();
        self.sustain = 0;
        self.held_len.fill(0);
        self.age = 0;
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
        let mut pair = [0.0; 2];
        for v in &mut self.voices {
            if v.active {
                let s = v.scope as usize;
                for sample in &mut pair {
                    let mut x = v.tick(
                        self.rate,
                        &self.parameters,
                        self.bend,
                        self.pressure + self.breath[s],
                        self.modulation[s],
                    ) * v.chord.gain();
                    if v.steal != 0.0 {
                        x += v.steal;
                        v.steal *= self.steal_decay;
                        if v.steal.abs() < 1.0e-9 {
                            v.steal = 0.0;
                        }
                    }
                    v.last = if v.active { x } else { 0.0 };
                    *sample += x;
                }
            }
        }
        // Static section trim: more players are set slightly further back.
        let section = self.parameters[11].powf(-0.25);
        let output =
            (self.decimator.decimate(pair[0], pair[1]) * self.parameters[12] * section) as f32;
        *left += output;
        *right += output;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
