//! Plucked-string waveguide instrument.
use super::core::{Allpass1, Body, DelayLine, OnePole, solve_loop_loss};
use super::voice::{Voice, VoicePool};
use crate::ParameterMetadata;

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

struct StringVoice {
    lines: [DelayLine; 2],
    filters: [OnePole; 2],
    dispersion: [Allpass1; 2],
    excitation_pending: bool,
    rate: f64,
    period: f64,
    gain: f64,
    remaining: usize,
    excitation: f64,
    smooth: f64,
    comb: DelayLine,
    comb_length: f64,
    release_left: usize,
    release_envelope: f64,
    release_step: f64,
    active: bool,
    amplitude: f64,
    measured_level: f64,
    model: usize,
    mute: f64,
    bend_factor: f64,
}
impl StringVoice {
    fn new(rate: f64) -> Self {
        let max = (rate / 8.0).ceil() as usize + 8;
        Self {
            lines: [DelayLine::new(max), DelayLine::new(max)],
            filters: [OnePole::new(0.0); 2],
            dispersion: [Allpass1::new(0.0); 2],
            excitation_pending: false,
            rate,
            period: 100.0,
            gain: 1.0,
            remaining: 0,
            excitation: 0.0,
            smooth: 0.0,
            comb: DelayLine::new(max),
            comb_length: 2.0,
            release_left: 0,
            release_envelope: 1.0,
            release_step: 1.0,
            active: false,
            amplitude: 0.0,
            measured_level: 0.0,
            model: 0,
            mute: 0.0,
            bend_factor: 1.0,
        }
    }
    fn sample(&mut self) -> f64 {
        if !self.active {
            return 0.0;
        }
        let mut out = [0.0; 2];
        let bend = self.bend_factor;
        for (i, sample) in out.iter_mut().enumerate() {
            let detune = if i == 0 { 1.0 } else { 1.00035 };
            let x = self.lines[i].read((self.period * bend * detune).max(2.0));
            *sample = x;
        }
        let mut excitation = 0.0;
        if self.remaining > 0 {
            // A short pick-contact impulse avoids a random, velocity-dependent
            // comb spectrum while leaving the resonating string linear.
            let n = if self.excitation_pending { 1.0 } else { 0.0 };
            self.excitation_pending = false;
            self.smooth += (n - self.smooth) * self.excitation;
            let delayed = self.comb.read(self.comb_length);
            self.comb.push(self.smooth);
            excitation = (self.smooth - delayed) * self.amplitude;
            self.remaining -= 1;
        }
        let release_gain = if self.release_left > 0 {
            self.release_left -= 1;
            if self.release_left == 0 {
                self.reset();
                return 0.0;
            }
            self.release_envelope *= self.release_step;
            if self.model == 3 {
                1.0
            } else {
                1.0 - 0.004 * (1.0 - self.release_envelope)
            }
        } else {
            1.0
        };
        for i in 0..2 {
            let coupled = out[i] * 0.999 + out[1 - i] * 0.001;
            let filtered = self.filters[i].process(coupled);
            let dispersed = if self.model == 1 || self.model == 2 {
                self.dispersion[i].process(filtered)
            } else {
                filtered
            };
            self.lines[i].push(dispersed * self.gain * release_gain + excitation);
        }
        let output = (out[0] + out[1]) * 0.5 * self.release_envelope;
        self.measured_level = self.measured_level * 0.999 + output.abs() * 0.001;
        output
    }
}
impl Voice for StringVoice {
    fn start(&mut self, note: u8, velocity: u8) {
        self.reset();
        let frequency = 440.0 * 2.0_f64.powf((f64::from(note.min(127)) - 69.0) / 12.0);
        let period = self.rate / frequency;
        let t60 = [3.0, 4.0, 3.5, 9.0][self.model] * (1.0 - 0.88 * self.mute);
        let (gain, pole) = solve_loop_loss(
            self.rate,
            period,
            frequency,
            t60,
            (frequency * 4.0)
                .min(self.rate * 0.45)
                .max(frequency * 1.01),
            t60 * 0.4,
        )
        .unwrap_or((0.999, 0.0));
        self.filters = [OnePole::new(pole); 2];
        self.dispersion = [Allpass1::new(0.9); 2];
        let filter_delay = pole / (1.0 - pole);
        let dispersion_delay = if self.model == 1 || self.model == 2 {
            0.05263
        } else {
            0.0
        };
        self.period = (period - filter_delay - dispersion_delay).max(2.0);
        // Compensate the fractional-delay interpolator's attenuation at the fundamental.
        let omega = std::f64::consts::TAU * frequency / self.rate;
        let attenuation = |delay: f64| {
            let x = (1.0 - delay.fract()).fract();
            let weights = [
                -x * (x - 1.0) * (x - 2.0) / 6.0,
                (x + 1.0) * (x - 1.0) * (x - 2.0) / 2.0,
                -(x + 1.0) * x * (x - 2.0) / 2.0,
                (x + 1.0) * x * (x - 1.0) / 6.0,
            ];
            let (re, im) = weights
                .iter()
                .enumerate()
                .fold((0.0, 0.0), |(re, im), (i, weight)| {
                    let phase = omega * i as f64;
                    (re + weight * phase.cos(), im + weight * phase.sin())
                });
            re.hypot(im)
        };
        let loss = (attenuation(self.period) + attenuation(self.period * 1.00035)) * 0.5;
        self.gain = (gain / loss).min(0.999_999);
        self.comb_length = (period * [0.18, 0.13, 0.2, 0.11][self.model]).max(2.0);
        self.remaining = period.ceil() as usize;
        // Pick contact becomes stiffer with velocity. Express its cutoff in Hz
        // relative to the string fundamental, then convert to a per-sample pole.
        let cutoff = frequency * (0.35 + 3.0 * f64::from(velocity) / 127.0);
        self.excitation = 1.0 - (-std::f64::consts::TAU * cutoff / self.rate).exp();
        // Fixed headroom, independent of the number of active notes: adding or
        // releasing another voice must never change the gain of a ringing string.
        // Normalize impulse energy for period and sample rate at the reference note.
        self.amplitude = f64::from(velocity) / 127.0
            * [0.1805, 0.19475, 0.16625, 0.2128][self.model]
            * 29.05
            * (self.rate / 48_000.0)
            * (130.8128 / frequency);
        self.excitation_pending = true;
        self.active = true;
    }
    fn release(&mut self) {
        self.release_left = (self.rate * if self.model == 3 { 15.0 } else { 0.18 }) as usize;
        self.release_envelope = 1.0;
        self.release_step = if self.model == 3 {
            1.0
        } else {
            (-1.0 / (0.012 * self.rate)).exp()
        };
    }
    fn reset(&mut self) {
        for d in &mut self.lines {
            d.reset();
        }
        self.comb.reset();
        for f in &mut self.filters {
            f.reset();
        }
        for a in &mut self.dispersion {
            a.reset();
        }
        self.remaining = 0;
        self.release_left = 0;
        self.release_envelope = 1.0;
        self.smooth = 0.0;
        self.active = false;
        self.measured_level = 0.0;
    }
    fn active(&self) -> bool {
        self.active
    }
    fn level(&self) -> f64 {
        self.measured_level
    }
}

/// Sixteen-voice plucked-string instrument.
pub struct Pluck {
    voices: VoicePool<StringVoice, 16>,
    bodies: [Body<8>; 32],
    dirty: u32,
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
    /// Allocates all waveguides and the body.
    pub fn new(sample_rate: u32) -> Self {
        let rate = f64::from(sample_rate.max(1));
        let mut bodies: [Body<8>; 32] = std::array::from_fn(|_| Body::new(rate));
        for body in &mut bodies {
            for (i, frequency) in [110.0, 180.0, 260.0, 390.0, 540.0, 760.0, 1100.0, 1600.0]
                .into_iter()
                .enumerate()
            {
                body.set_mode(i, rate, frequency, 0.16, 0.00003);
            }
        }
        Self {
            voices: VoicePool::new(|| StringVoice::new(rate)),
            bodies,
            dirty: 0,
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
            "model" => {
                self.model = value.round().clamp(0.0, 3.0) as usize;
                let scale = [1.0, 1.12, 0.72, 1.35][self.model];
                for (i, frequency) in [110.0, 180.0, 260.0, 390.0, 540.0, 760.0, 1100.0, 1600.0]
                    .into_iter()
                    .enumerate()
                {
                    for body in &mut self.bodies {
                        body.set_mode(
                            i,
                            self.rate,
                            frequency * scale,
                            [0.16, 0.20, 0.13, 0.30][self.model],
                            0.00003,
                        );
                    }
                }
            }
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
        self.voices.note_on_with(note, velocity, scope, |v| {
            v.model = self.model;
            v.mute = self.mute;
            v.bend_factor = 2.0_f64.powf(-self.bend / 12.0);
        });
    }
    /// Releases the oldest matching note in the scope.
    pub fn note_off_scoped(&mut self, note: u8, scope: u8) {
        self.voices.note_off(note, scope);
    }
    /// Handles sustain and all-notes-off in the specified scope.
    pub fn control_change_scoped(&mut self, controller: u8, value: u8, scope: u8) {
        match controller {
            1 => self.modulation = f64::from(value.min(127)) / 127.0,
            64 => self.voices.sustain(scope, value >= 64),
            120 | 123 if scope < 32 => {
                self.voices.all_notes_off(scope);
                self.bodies[scope as usize].reset();
                self.dirty &= !(1 << scope);
            }
            _ => {}
        }
    }
    /// Sets the 14-bit pitch bend.
    pub fn pitch_bend(&mut self, value: u16) {
        self.bend = (f64::from(value.min(16383)) - 8192.0) / 8192.0 * f64::from(self.bend_range);
        let factor = 2.0_f64.powf(-self.bend / 12.0);
        self.voices.for_each_mut(|v| v.bend_factor = factor);
    }
    /// Sets the pitch bend range in semitones.
    pub fn set_pitch_bend_range(&mut self, range: u8) {
        self.bend_range = range.min(48);
    }
    /// Sets channel pressure.
    pub fn channel_pressure(&mut self, value: u8) {
        self.pressure = f64::from(value.min(127)) / 127.0;
    }
    /// Returns whether an audition-scope voice remains active.
    pub fn has_live_notes(&self) -> bool {
        self.voices.has_live_notes()
    }
    /// Clears all voices and the body.
    pub fn reset(&mut self) {
        self.voices.reset();
        for body in &mut self.bodies {
            body.reset();
        }
        self.dirty = 0;
    }
    /// Adds one synthesized frame to a stereo frame.
    pub fn process_frame(&mut self, left: &mut f32, right: &mut f32) {
        if !self.voices.active() && self.dirty == 0 {
            return;
        }
        let mut sums = [0.0; 32];
        let mut active = 0u32;
        self.voices.for_each_scoped_mut(|scope, voice| {
            sums[scope as usize] += voice.sample();
            if voice.active() {
                active |= 1 << scope;
            }
        });
        let mut sum = 0.0;
        let mut body = 0.0;
        for (scope, &scope_sum) in sums.iter().enumerate() {
            let bit = 1 << scope;
            if active & bit != 0 {
                sum += scope_sum;
                body += self.bodies[scope].process(scope_sum);
            } else if self.dirty & bit != 0 {
                self.bodies[scope].reset();
            }
        }
        self.dirty = active;
        let x = ((sum + body)
            * self.level
            * (if self.model == 2 { 1.01 } else { 1.0 })
            * (1.0 + 0.1 * self.modulation + 0.1 * self.pressure)) as f32;
        *left += x;
        *right += x;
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
mod polyphony_tests {
    use super::{Pluck, Voice};

    #[test]
    fn all_sixteen_held_voices_remain_active_for_the_measurement() {
        for model in 0..4 {
            let mut p = Pluck::new(48_000);
            p.set_parameter("model", f64::from(model));
            for note in 48..64 {
                p.note_on_scoped(note, 127, 0);
            }
            for frame in 0..96_000 {
                if frame % 4_800 == 0 {
                    let mut active = 0;
                    p.voices
                        .for_each_mut(|voice| active += usize::from(voice.active()));
                    assert_eq!(active, 16, "model={model} frame={frame}");
                }
                let (mut l, mut r) = (0.0, 0.0);
                p.process_frame(&mut l, &mut r);
            }
            let mut active = 0;
            p.voices
                .for_each_mut(|voice| active += usize::from(voice.active()));
            assert_eq!(active, 16);
        }
    }
}
