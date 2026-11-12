//! Oversampling support shared by the nonlinear physical models.
//!
//! Self-oscillating junctions (lip valve, reed, bow, pickup) run at twice the
//! host rate. [`HalfBand`] brings the sum of all voices back to the host rate
//! with a linear-phase half-band FIR, so content the nonlinearity creates
//! between the host Nyquist and the internal Nyquist is removed instead of
//! folded into the audible band.

const TAPS: usize = 63;

/// Linear-phase 2:1 decimator (Kaiser-windowed half-band, about 80 dB stopband).
pub struct HalfBand {
    taps: [f64; TAPS],
    history: [f64; TAPS],
    position: usize,
}

impl Default for HalfBand {
    fn default() -> Self {
        Self::new()
    }
}

/// Zeroth-order modified Bessel function of the first kind.
fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    for k in 1..32 {
        term *= (x / (2.0 * f64::from(k))).powi(2);
        sum += term;
    }
    sum
}

impl HalfBand {
    /// Designs the filter; no further allocation or design work happens later.
    pub fn new() -> Self {
        let mut taps = [0.0; TAPS];
        let centre = (TAPS / 2) as f64;
        let beta = 8.0;
        let mut sum = 0.0;
        for (i, tap) in taps.iter_mut().enumerate() {
            let n = i as f64 - centre;
            let sinc = if n == 0.0 {
                0.5
            } else {
                (std::f64::consts::PI * n / 2.0).sin() / (std::f64::consts::PI * n)
            };
            let x = n / centre;
            *tap = sinc * bessel_i0(beta * (1.0 - x * x).max(0.0).sqrt()) / bessel_i0(beta);
            sum += *tap;
        }
        for tap in &mut taps {
            *tap /= sum;
        }
        Self {
            taps,
            history: [0.0; TAPS],
            position: 0,
        }
    }

    /// Clears the filter history.
    pub fn reset(&mut self) {
        self.history = [0.0; TAPS];
        self.position = 0;
    }

    /// Consumes two consecutive oversampled values and returns one host-rate value.
    pub fn decimate(&mut self, first: f64, second: f64) -> f64 {
        self.history[self.position] = first;
        self.position = (self.position + 1) % TAPS;
        self.history[self.position] = second;
        self.position = (self.position + 1) % TAPS;
        let (older, newer) = self.history.split_at(self.position);
        let mut sum = 0.0;
        for (tap, value) in self.taps.iter().zip(newer.iter().chain(older)) {
            sum += tap * value;
        }
        sum
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gain(frequency: f64) -> f64 {
        let mut filter = HalfBand::new();
        let (mut energy, mut count) = (0.0, 0.0);
        for i in 0..4000 {
            let a = (std::f64::consts::TAU * frequency * f64::from(2 * i)).sin();
            let b = (std::f64::consts::TAU * frequency * f64::from(2 * i + 1)).sin();
            let y = filter.decimate(a, b);
            if i > 200 {
                energy += y * y;
                count += 1.0;
            }
        }
        (2.0 * energy / count).sqrt()
    }

    #[test]
    fn passes_the_audible_band_and_rejects_the_image_band() {
        // Frequencies are in cycles per oversampled sample.
        assert!((gain(0.05) - 1.0).abs() < 0.001);
        assert!((gain(0.19) - 1.0).abs() < 0.01);
        assert!(gain(0.31) < 0.001);
        assert!(gain(0.45) < 0.0002);
    }

    #[test]
    fn silence_in_gives_exact_silence_out() {
        let mut filter = HalfBand::new();
        filter.decimate(1.0, -1.0);
        for _ in 0..TAPS {
            filter.decimate(0.0, 0.0);
        }
        assert_eq!(filter.decimate(0.0, 0.0), 0.0);
    }
}
