//! Signal primitives private to the wind family.
//!
//! The air columns run at an internal rate of at least 88.2 kHz, so the reed
//! and jet nonlinearities are solved far above the audio band and every
//! filter is specified in hertz. That keeps timbre and intonation the same
//! at 44.1, 48, 88.2 and 96 kHz hosts.
use std::f64::consts::{PI, TAU};

/// Deterministic xorshift noise in [-1, 1).
pub(super) struct Rng(u32);
impl Rng {
    pub(super) fn new(seed: u32) -> Self {
        Self(seed | 1)
    }
    pub(super) fn next(&mut self) -> f64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        f64::from(x) * (2.0 / 4_294_967_296.0) - 1.0
    }
}

/// Power-of-two ring with third-order Lagrange fractional reads.
pub(super) struct Delay {
    data: Vec<f64>,
    mask: usize,
    write: usize,
}
impl Delay {
    pub(super) fn new(min_len: usize) -> Self {
        let len = min_len.next_power_of_two().max(16);
        Self {
            data: vec![0.0; len],
            mask: len - 1,
            write: 0,
        }
    }
    pub(super) fn reset(&mut self) {
        self.data.fill(0.0);
        self.write = 0;
    }
    pub(super) fn push(&mut self, value: f64) {
        self.data[self.write] = value;
        self.write = (self.write + 1) & self.mask;
    }
    /// Sample pushed `back` pushes ago (1 = most recent).
    pub(super) fn tap(&self, back: usize) -> f64 {
        self.data[(self.write + self.data.len() - back) & self.mask]
    }
    /// Fractional read `delay` pushes back; `delay` must be at least 2.
    pub(super) fn read(&self, delay: f64) -> f64 {
        let delay = delay.clamp(2.0, (self.data.len() - 4) as f64);
        let whole = delay.floor();
        let d = delay - whole + 1.0;
        let base = whole as usize - 1;
        let (x0, x1, x2, x3) = (
            self.tap(base),
            self.tap(base + 1),
            self.tap(base + 2),
            self.tap(base + 3),
        );
        // Lagrange weights for a fractional position d in [1, 2).
        let c0 = -(d - 1.0) * (d - 2.0) * (d - 3.0) / 6.0;
        let c1 = d * (d - 2.0) * (d - 3.0) / 2.0;
        let c2 = -d * (d - 1.0) * (d - 3.0) / 2.0;
        let c3 = d * (d - 1.0) * (d - 2.0) / 6.0;
        c0 * x0 + c1 * x1 + c2 * x2 + c3 * x3
    }
}

/// Transposed direct-form II biquad with an analytic response probe.
#[derive(Clone, Copy, Default)]
pub(super) struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}
impl Biquad {
    pub(super) fn reset(&mut self) {
        self.z = [0.0; 2];
    }
    pub(super) fn lowpass(&mut self, hz: f64, q: f64, rate: f64) {
        let w = TAU * (hz / rate).min(0.45);
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha;
        self.b = [
            (1.0 - cos) * 0.5 / a0,
            (1.0 - cos) / a0,
            (1.0 - cos) * 0.5 / a0,
        ];
        self.a = [-2.0 * cos / a0, (1.0 - alpha) / a0];
    }
    pub(super) fn bandpass(&mut self, hz: f64, q: f64, rate: f64) {
        let w = TAU * (hz / rate).min(0.45);
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha;
        self.b = [alpha / a0, 0.0, -alpha / a0];
        self.a = [-2.0 * cos / a0, (1.0 - alpha) / a0];
    }
    pub(super) fn process(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
    /// Complex response (re, im) at `w` radians per sample.
    pub(super) fn response(&self, w: f64) -> (f64, f64) {
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * w).sin_cos();
        let nr = self.b[0] + self.b[1] * c1 + self.b[2] * c2;
        let ni = -self.b[1] * s1 - self.b[2] * s2;
        let dr = 1.0 + self.a[0] * c1 + self.a[1] * c2;
        let di = -self.a[0] * s1 - self.a[1] * s2;
        let den = dr * dr + di * di;
        ((nr * dr + ni * di) / den, (ni * dr - nr * di) / den)
    }
}

/// One-pole lowpass `y = (1-a)x + a*y`.
#[derive(Clone, Copy, Default)]
pub(super) struct OnePole {
    a: f64,
    y: f64,
}
impl OnePole {
    pub(super) fn reset(&mut self) {
        self.y = 0.0;
    }
    pub(super) fn set(&mut self, hz: f64, rate: f64) {
        self.a = (-TAU * hz / rate).exp();
    }
    pub(super) fn process(&mut self, x: f64) -> f64 {
        self.y = (1.0 - self.a) * x + self.a * self.y;
        self.y
    }
    pub(super) fn response(&self, w: f64) -> (f64, f64) {
        let (s, c) = w.sin_cos();
        let (dr, di) = (1.0 - self.a * c, self.a * s);
        let den = dr * dr + di * di;
        ((1.0 - self.a) * dr / den, -(1.0 - self.a) * di / den)
    }
}

/// Multiplies two complex numbers.
pub(super) fn cmul(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
}

const HALF_TAPS: usize = 63;
/// Linear-phase half-band decimator (Kaiser, about 80 dB stop band).
pub(super) struct Halfband {
    taps: [f64; HALF_TAPS],
    ring: [f64; 64],
    write: usize,
}
impl Halfband {
    pub(super) fn new() -> Self {
        let beta = 8.0;
        let bessel = |x: f64| {
            let (mut sum, mut term) = (1.0, 1.0);
            for k in 1..32 {
                term *= (x / (2.0 * f64::from(k))).powi(2);
                sum += term;
            }
            sum
        };
        let middle = (HALF_TAPS - 1) as f64 / 2.0;
        let mut taps = [0.0; HALF_TAPS];
        let mut total = 0.0;
        for (i, tap) in taps.iter_mut().enumerate() {
            let n = i as f64 - middle;
            let sinc = if n == 0.0 {
                0.5
            } else {
                (PI * n * 0.5).sin() / (PI * n)
            };
            let r = n / (middle + 1.0);
            *tap = sinc * bessel(beta * (1.0 - r * r).max(0.0).sqrt()) / bessel(beta);
            total += *tap;
        }
        for tap in &mut taps {
            *tap /= total;
        }
        Self {
            taps,
            ring: [0.0; 64],
            write: 0,
        }
    }
    pub(super) fn reset(&mut self) {
        self.ring = [0.0; 64];
        self.write = 0;
    }
    pub(super) fn push(&mut self, x: f64) {
        self.ring[self.write] = x;
        self.write = (self.write + 1) & 63;
    }
    pub(super) fn output(&self) -> f64 {
        let mut sum = 0.0;
        for (i, tap) in self.taps.iter().enumerate() {
            sum += tap * self.ring[(self.write + 64 - 1 - i) & 63];
        }
        sum
    }
}
