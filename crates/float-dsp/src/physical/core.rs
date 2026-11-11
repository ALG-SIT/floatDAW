//! Allocation-free signal processing primitives for physical models.
//!
//! Buffers are allocated at construction. Callers must choose a maximum delay
//! that covers the lowest supported note at the highest supported sample rate.

use std::f64::consts::PI;

use crate::flush_denormal;

/// Circular delay with third-order Lagrange interpolation.
pub struct DelayLine {
    samples: Vec<f64>,
    write: usize,
}

impl DelayLine {
    /// Allocates a delay able to read up to `maximum_delay` samples.
    pub fn new(maximum_delay: usize) -> Self {
        Self {
            samples: vec![0.0; maximum_delay.max(4) + 4],
            write: 0,
        }
    }

    /// Clears the delay without changing its capacity.
    pub fn reset(&mut self) {
        self.samples.fill(0.0);
        self.write = 0;
    }

    /// Writes one sample and advances the circular buffer.
    pub fn push(&mut self, sample: f64) {
        self.samples[self.write] = flush_denormal(sample);
        self.write = (self.write + 1) % self.samples.len();
    }

    /// Reads a delay in samples, clamped to the allocated range.
    ///
    /// The supported range starts at two samples, allowing four-point interpolation.
    pub fn read(&self, delay: f64) -> f64 {
        let delay = if delay.is_finite() {
            delay.clamp(2.0, (self.samples.len() - 4) as f64)
        } else {
            2.0
        };
        let position = (self.write as f64 - delay).rem_euclid(self.samples.len() as f64);
        let base = position.floor() as usize;
        let x = position - base as f64;
        let n = self.samples.len();
        let y0 = self.samples[(base + n - 1) % n];
        let y1 = self.samples[base];
        let y2 = self.samples[(base + 1) % n];
        let y3 = self.samples[(base + 2) % n];
        y0 * (-x * (x - 1.0) * (x - 2.0) / 6.0) + y1 * ((x + 1.0) * (x - 1.0) * (x - 2.0) / 2.0)
            - y2 * ((x + 1.0) * x * (x - 2.0) / 2.0)
            + y3 * ((x + 1.0) * x * (x - 1.0) / 6.0)
    }
}

/// First-order allpass, usable for fractional delay or dispersion.
#[derive(Default, Clone, Copy)]
pub struct Allpass1 {
    coefficient: f64,
    x1: f64,
    y1: f64,
}
impl Allpass1 {
    /// Creates an allpass with a stable coefficient in (-1, 1).
    pub fn new(coefficient: f64) -> Self {
        Self {
            coefficient: coefficient.clamp(-0.999_999, 0.999_999),
            ..Self::default()
        }
    }
    /// Constructs the first-order Thiran allpass for a delay between zero and one sample.
    pub fn thiran(delay: f64) -> Self {
        let d = delay.clamp(0.000_001, 1.0);
        Self::new((1.0 - d) / (1.0 + d))
    }
    /// Processes one sample.
    pub fn process(&mut self, input: f64) -> f64 {
        let output =
            flush_denormal(self.coefficient * input + self.x1 - self.coefficient * self.y1);
        self.x1 = input;
        self.y1 = output;
        output
    }
    /// Clears filter history.
    pub fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }
}

/// One-pole lowpass with a coefficient in [0, 1).
#[derive(Default, Clone, Copy)]
pub struct OnePole {
    coefficient: f64,
    state: f64,
}
impl OnePole {
    /// Creates a lowpass; larger coefficients produce more smoothing.
    pub fn new(coefficient: f64) -> Self {
        Self {
            coefficient: coefficient.clamp(0.0, 0.999_999),
            state: 0.0,
        }
    }
    /// Processes one sample.
    pub fn process(&mut self, input: f64) -> f64 {
        self.state =
            flush_denormal((1.0 - self.coefficient) * input + self.coefficient * self.state);
        self.state
    }
    /// Clears filter history.
    pub fn reset(&mut self) {
        self.state = 0.0;
    }
}

/// First-order DC rejection filter.
#[derive(Clone, Copy)]
pub struct DcBlocker {
    coefficient: f64,
    x1: f64,
    y1: f64,
}
impl DcBlocker {
    /// Creates a blocker with a cutoff in hertz and sample rate in hertz.
    pub fn new(cutoff: f64, sample_rate: f64) -> Self {
        Self {
            coefficient: (-2.0 * PI * cutoff.max(0.0) / sample_rate.max(1.0)).exp(),
            x1: 0.0,
            y1: 0.0,
        }
    }
    /// Processes one sample.
    pub fn process(&mut self, input: f64) -> f64 {
        let output = flush_denormal(input - self.x1 + self.coefficient * self.y1);
        self.x1 = input;
        self.y1 = output;
        output
    }
    /// Clears filter history.
    pub fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }
}

/// Two-tap feed-forward filter.
#[derive(Default, Clone, Copy)]
pub struct OneZero {
    previous: f64,
    b0: f64,
    b1: f64,
}
impl OneZero {
    /// Creates a filter with the supplied numerator coefficients.
    pub fn new(b0: f64, b1: f64) -> Self {
        Self {
            previous: 0.0,
            b0,
            b1,
        }
    }
    /// Processes one sample.
    pub fn process(&mut self, input: f64) -> f64 {
        let output = flush_denormal(self.b0 * input + self.b1 * self.previous);
        self.previous = input;
        output
    }
    /// Clears filter history.
    pub fn reset(&mut self) {
        self.previous = 0.0;
    }
}

/// Direct-form II transposed second-order filter with normalized coefficients.
#[derive(Default, Clone, Copy)]
pub struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}
impl Biquad {
    /// Creates a filter from coefficients normalized to a0 = 1.
    pub fn new(b0: f64, b1: f64, b2: f64, a1: f64, a2: f64) -> Self {
        Self {
            b0,
            b1,
            b2,
            a1,
            a2,
            z1: 0.0,
            z2: 0.0,
        }
    }
    /// Creates an RBJ lowpass. Frequency is clamped below Nyquist and Q above zero.
    pub fn lowpass(sample_rate: f64, frequency: f64, q: f64) -> Self {
        let rate = sample_rate.max(1.0);
        let omega = 2.0 * PI * frequency.clamp(0.0, rate * 0.499) / rate;
        let (sin, cos) = omega.sin_cos();
        let alpha = sin / (2.0 * q.max(0.0001));
        let a0 = 1.0 + alpha;
        Self::new(
            (1.0 - cos) / (2.0 * a0),
            (1.0 - cos) / a0,
            (1.0 - cos) / (2.0 * a0),
            -2.0 * cos / a0,
            (1.0 - alpha) / a0,
        )
    }
    /// Processes one sample.
    pub fn process(&mut self, input: f64) -> f64 {
        let output = flush_denormal(self.b0 * input + self.z1);
        self.z1 = flush_denormal(self.b1 * input - self.a1 * output + self.z2);
        self.z2 = flush_denormal(self.b2 * input - self.a2 * output);
        output
    }
    /// Clears filter history.
    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// Solves a one-pole loop loss for two amplitude T60 targets.
///
/// Returns `(gain, pole)` for `gain * (1 - pole) / (1 - pole * z^-1)`.
/// The high-frequency target must decay at least as quickly as the fundamental.
/// The loop period is expressed in samples. Impossible or invalid targets return `None`.
pub fn solve_loop_loss(
    sample_rate: f64,
    period: f64,
    fundamental: f64,
    fundamental_t60: f64,
    high_frequency: f64,
    high_t60: f64,
) -> Option<(f64, f64)> {
    if ![
        sample_rate,
        period,
        fundamental,
        fundamental_t60,
        high_frequency,
        high_t60,
    ]
    .iter()
    .all(|v| v.is_finite() && *v > 0.0)
        || fundamental >= high_frequency
        || high_frequency >= sample_rate * 0.5
        || high_t60 > fundamental_t60
    {
        return None;
    }
    let low_gain = (-1000.0_f64.ln() * period / (sample_rate * fundamental_t60)).exp();
    let high_gain = (-1000.0_f64.ln() * period / (sample_rate * high_t60)).exp();
    let ratio2 = (high_gain / low_gain).powi(2);
    let low_cos = (2.0 * PI * fundamental / sample_rate).cos();
    let high_cos = (2.0 * PI * high_frequency / sample_rate).cos();
    let a = ratio2 - 1.0;
    let b = 2.0 * (low_cos - ratio2 * high_cos);
    let pole = if a.abs() < 1e-14 {
        0.0
    } else {
        let discriminant = b * b - 4.0 * a * a;
        if discriminant < 0.0 {
            return None;
        }
        // This form avoids cancellation for the root inside the unit circle.
        -2.0 * a / (b + discriminant.sqrt())
    };
    if !(0.0..1.0).contains(&pole) {
        return None;
    }
    let gain = low_gain * (1.0 + pole * pole - 2.0 * pole * low_cos).sqrt() / (1.0 - pole);
    Some((gain, pole))
}

/// Structure-of-arrays bank of exponentially decaying two-pole resonators.
pub struct ModalBank<const N: usize> {
    a1: [f64; N],
    a2: [f64; N],
    gain: [f64; N],
    y1: [f64; N],
    y2: [f64; N],
}
impl<const N: usize> Default for ModalBank<N> {
    fn default() -> Self {
        Self {
            a1: [0.0; N],
            a2: [0.0; N],
            gain: [0.0; N],
            y1: [0.0; N],
            y2: [0.0; N],
        }
    }
}
impl<const N: usize> ModalBank<N> {
    /// Sets a mode's frequency, amplitude T60 in seconds and excitation gain.
    pub fn set_mode(
        &mut self,
        index: usize,
        sample_rate: f64,
        frequency: f64,
        t60: f64,
        gain: f64,
    ) {
        let rate = sample_rate.max(1.0);
        let radius = (-1000.0_f64.ln() / (t60.max(0.0001) * rate)).exp();
        self.a1[index] =
            2.0 * radius * (2.0 * PI * frequency.clamp(0.0, rate * 0.499) / rate).cos();
        self.a2[index] = -radius * radius;
        self.gain[index] = gain;
    }
    /// Excites all modes and returns their sum.
    pub fn process(&mut self, input: f64) -> f64 {
        let mut sum = 0.0;
        for index in 0..N {
            let y = flush_denormal(
                input * self.gain[index]
                    + self.a1[index] * self.y1[index]
                    + self.a2[index] * self.y2[index],
            );
            self.y2[index] = self.y1[index];
            self.y1[index] = y;
            sum += y;
        }
        sum
    }
    /// Clears the resonator histories without changing their coefficients.
    pub fn reset(&mut self) {
        self.y1.fill(0.0);
        self.y2.fill(0.0);
    }
}

/// Linear attack, decay, sustain and release envelope.
#[derive(Clone, Copy)]
pub struct Envelope {
    level: f64,
    sustain: f64,
    attack_samples: usize,
    decay_samples: usize,
    release_samples: usize,
    step: f64,
    remaining: usize,
    stage: EnvelopeStage,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum EnvelopeStage {
    Idle,
    Attack,
    Decay,
    Sustain,
    Release,
}
impl Envelope {
    /// Creates an envelope with segment lengths in samples and sustain in [0, 1].
    pub fn new(
        attack_samples: usize,
        decay_samples: usize,
        sustain: f64,
        release_samples: usize,
    ) -> Self {
        Self {
            level: 0.0,
            sustain: sustain.clamp(0.0, 1.0),
            attack_samples: attack_samples.max(1),
            decay_samples: decay_samples.max(1),
            release_samples: release_samples.max(1),
            step: 0.0,
            remaining: 0,
            stage: EnvelopeStage::Idle,
        }
    }
    /// Starts an attack from the current level.
    pub fn note_on(&mut self) {
        self.stage = EnvelopeStage::Attack;
        self.remaining = self.attack_samples;
        self.step = (1.0 - self.level) / self.remaining as f64;
    }
    /// Starts a release from the current level.
    pub fn note_off(&mut self) {
        self.stage = EnvelopeStage::Release;
        self.remaining = self.release_samples;
        self.step = -self.level / self.remaining as f64;
    }
    /// Advances the envelope by one sample.
    pub fn next_value(&mut self) -> f64 {
        if self.remaining > 0 {
            self.level += self.step;
            self.remaining -= 1;
            if self.remaining == 0 {
                match self.stage {
                    EnvelopeStage::Attack => {
                        self.level = 1.0;
                        self.stage = EnvelopeStage::Decay;
                        self.remaining = self.decay_samples;
                        self.step = (self.sustain - 1.0) / self.remaining as f64;
                    }
                    EnvelopeStage::Decay => {
                        self.level = self.sustain;
                        self.stage = EnvelopeStage::Sustain;
                    }
                    EnvelopeStage::Release => {
                        self.level = 0.0;
                        self.stage = EnvelopeStage::Idle;
                    }
                    EnvelopeStage::Idle | EnvelopeStage::Sustain => {}
                }
            }
        }
        self.level
    }
    /// Immediately silences the envelope.
    pub fn reset(&mut self) {
        self.level = 0.0;
        self.remaining = 0;
        self.stage = EnvelopeStage::Idle;
    }
}

/// Reproducible xorshift32 noise source.
#[derive(Clone, Copy)]
pub struct Noise(u32);
impl Noise {
    /// Creates a generator; zero is replaced by a nonzero seed.
    pub fn new(seed: u32) -> Self {
        Self(if seed == 0 { 0x9e37_79b9 } else { seed })
    }
    /// Returns the next sample in [-1, 1].
    pub fn sample(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        f64::from(x) * (2.0 / f64::from(u32::MAX)) - 1.0
    }
}

/// Linear, fixed-duration parameter ramp.
#[derive(Clone, Copy)]
pub struct Smoothed {
    current: f64,
    target: f64,
    step: f64,
    remaining: usize,
}
impl Smoothed {
    /// Creates a ramp at its initial value.
    pub fn new(value: f64) -> Self {
        Self {
            current: value,
            target: value,
            step: 0.0,
            remaining: 0,
        }
    }
    /// Changes the target over the given number of samples; zero changes immediately.
    pub fn set_target(&mut self, target: f64, samples: usize) {
        self.target = target;
        self.remaining = samples;
        if samples == 0 {
            self.current = target;
            self.step = 0.0;
        } else {
            self.step = (target - self.current) / samples as f64;
        }
    }
    /// Advances the ramp and returns its current value.
    pub fn next_value(&mut self) -> f64 {
        if self.remaining > 0 {
            self.current += self.step;
            self.remaining -= 1;
            if self.remaining == 0 {
                self.current = self.target;
            }
        }
        self.current
    }
}

/// Modal body resonator followed by two short diffuse allpass delays.
pub struct Body<const N: usize> {
    modes: ModalBank<N>,
    delays: [DelayLine; 2],
    lengths: [f64; 2],
}
impl<const N: usize> Body<N> {
    /// Creates a body with delay storage sized for `sample_rate`.
    pub fn new(sample_rate: f64) -> Self {
        let lengths = [sample_rate * 0.0037, sample_rate * 0.0053];
        Self {
            modes: ModalBank::default(),
            delays: [
                DelayLine::new(lengths[0].ceil() as usize + 2),
                DelayLine::new(lengths[1].ceil() as usize + 2),
            ],
            lengths,
        }
    }
    /// Configures one resonant mode.
    pub fn set_mode(
        &mut self,
        index: usize,
        sample_rate: f64,
        frequency: f64,
        t60: f64,
        gain: f64,
    ) {
        self.modes
            .set_mode(index, sample_rate, frequency, t60, gain);
    }
    /// Processes one bridge sample.
    pub fn process(&mut self, input: f64) -> f64 {
        let mut x = self.modes.process(input);
        for (delay, length) in self.delays.iter_mut().zip(self.lengths) {
            let delayed = delay.read(length.max(2.0));
            let y = delayed - 0.45 * x;
            delay.push(x + 0.45 * y);
            x = y;
        }
        x
    }
    /// Clears the body and diffuse tail.
    pub fn reset(&mut self) {
        self.modes.reset();
        for delay in &mut self.delays {
            delay.reset();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delay_interpolates_and_reset_silences() {
        let mut delay = DelayLine::new(32);
        for i in 0..20 {
            delay.push(f64::from(i));
        }
        assert!((delay.read(4.5) - 15.5).abs() < 1e-12);
        delay.reset();
        assert_eq!(delay.read(4.5), 0.0);
    }
    #[test]
    fn loop_loss_matches_both_targets() {
        let rate = 48_000.0;
        let period = rate / 440.0;
        let (gain, pole) = solve_loop_loss(rate, period, 440.0, 4.0, 5_000.0, 1.0).unwrap();
        let magnitude = |frequency: f64| {
            let omega = 2.0 * PI * frequency / rate;
            gain * (1.0 - pole) / (1.0 + pole * pole - 2.0 * pole * omega.cos()).sqrt()
        };
        let target = |t60: f64| (-1000.0_f64.ln() * period / (rate * t60)).exp();
        assert!((magnitude(440.0) - target(4.0)).abs() < 1e-12);
        assert!((magnitude(5_000.0) - target(1.0)).abs() < 1e-12);
    }
    #[test]
    fn modal_reset_clears_resonance() {
        let mut bank = ModalBank::<2>::default();
        bank.set_mode(0, 48_000.0, 440.0, 1.0, 0.5);
        assert_ne!(bank.process(1.0), 0.0);
        assert_ne!(bank.process(0.0), 0.0);
        bank.reset();
        assert_eq!(bank.process(0.0), 0.0);
    }
    #[test]
    fn envelope_releases_to_exact_zero() {
        let mut envelope = Envelope::new(2, 2, 0.5, 4);
        envelope.note_on();
        assert_eq!(envelope.next_value(), 0.5);
        assert_eq!(envelope.next_value(), 1.0);
        assert_eq!(envelope.next_value(), 0.75);
        assert_eq!(envelope.next_value(), 0.5);
        envelope.note_off();
        for _ in 0..4 {
            envelope.next_value();
        }
        assert_eq!(envelope.next_value(), 0.0);
    }
    #[test]
    fn noise_is_seeded_and_ramp_reaches_target() {
        let (mut a, mut b) = (Noise::new(7), Noise::new(7));
        for _ in 0..100 {
            assert_eq!(a.sample(), b.sample());
        }
        let mut ramp = Smoothed::new(0.0);
        ramp.set_target(1.0, 4);
        assert_eq!(
            (0..4).map(|_| ramp.next_value()).collect::<Vec<_>>(),
            vec![0.25, 0.5, 0.75, 1.0]
        );
    }
}
