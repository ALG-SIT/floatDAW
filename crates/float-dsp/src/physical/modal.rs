//! Bank of damped complex resonators with stereo outputs.
//!
//! Each mode is a rotating phasor `z ← r·e^{jω}·z + input`. The imaginary part
//! is the displacement of a mass–spring mode driven by force, so a mode has an
//! exact frequency and decay rate at every sample rate and cannot alias. Modes
//! are stored in lanes of eight so the kernel vectorises without reordering
//! floating-point sums. All storage is allocated by [`ModeBank::new`].

/// Number of modes processed together.
pub const LANE: usize = 8;

#[derive(Clone, Copy, Default)]
#[repr(align(32))]
struct Lane {
    c: [f32; LANE],
    s: [f32; LANE],
    re: [f32; LANE],
    im: [f32; LANE],
    drive: [f32; LANE],
    left_re: [f32; LANE],
    left_im: [f32; LANE],
    right_re: [f32; LANE],
    right_im: [f32; LANE],
    tap_a: [f32; LANE],
    tap_b: [f32; LANE],
    omega: [f32; LANE],
    radius: [f32; LANE],
}

/// One mode's coefficients.
#[derive(Clone, Copy, Default)]
pub struct Mode {
    /// Angular frequency in radians per sample.
    pub omega: f64,
    /// Amplitude decay in nepers per sample.
    pub decay: f64,
    /// Gain from the drive input to the mode's velocity phasor.
    pub drive: f64,
    /// Left output gain and phase (radians).
    pub left: (f64, f64),
    /// Right output gain and phase (radians).
    pub right: (f64, f64),
    /// Weight of the displacement in the first auxiliary sum.
    pub tap_a: f64,
    /// Weight of the displacement in the second auxiliary sum.
    pub tap_b: f64,
}

/// Output of one bank step.
#[derive(Clone, Copy, Default)]
pub struct Frame {
    /// Left output.
    pub left: f32,
    /// Right output.
    pub right: f32,
    /// First auxiliary displacement sum.
    pub tap_a: f32,
    /// Second auxiliary displacement sum.
    pub tap_b: f32,
}

/// Fixed-capacity modal resonator bank.
pub struct ModeBank {
    lanes: Vec<Lane>,
    active: usize,
}

impl ModeBank {
    /// Allocates room for at least `capacity` modes.
    pub fn new(capacity: usize) -> Self {
        Self {
            lanes: vec![Lane::default(); capacity.div_ceil(LANE).max(1)],
            active: 0,
        }
    }
    /// Number of modes that can be configured.
    pub fn capacity(&self) -> usize {
        self.lanes.len() * LANE
    }
    /// Number of modes still being computed (a multiple of [`LANE`]).
    pub fn len(&self) -> usize {
        self.active * LANE
    }
    /// Whether every mode has been culled or none was configured.
    pub fn is_empty(&self) -> bool {
        self.active == 0
    }
    /// Removes all modes and their state.
    pub fn clear(&mut self) {
        for lane in &mut self.lanes[..self.active] {
            *lane = Lane::default();
        }
        self.active = 0;
    }
    /// Zeroes the phasors while keeping the coefficients.
    pub fn silence(&mut self) {
        for lane in &mut self.lanes {
            lane.re = [0.0; LANE];
            lane.im = [0.0; LANE];
        }
    }
    /// Sets the number of computed modes, rounded up to a whole lane.
    pub fn set_len(&mut self, modes: usize) {
        self.active = modes.div_ceil(LANE).min(self.lanes.len());
    }
    /// Configures mode `index` without touching its state. Modes at or above
    /// 0.98 of the Nyquist frequency are muted.
    pub fn set(&mut self, index: usize, mode: Mode) {
        let (lane, k) = (&mut self.lanes[index / LANE], index % LANE);
        let audible = mode.omega > 0.0 && mode.omega < std::f64::consts::PI * 0.98;
        let radius = if audible { (-mode.decay).exp() } else { 0.0 };
        lane.omega[k] = mode.omega as f32;
        lane.radius[k] = radius as f32;
        lane.c[k] = (radius * mode.omega.cos()) as f32;
        lane.s[k] = (radius * mode.omega.sin()) as f32;
        lane.drive[k] = if audible { mode.drive as f32 } else { 0.0 };
        // Output = gain·Im(z·e^{jφ}) = gain·(re·sin φ + im·cos φ).
        lane.left_re[k] = (mode.left.0 * mode.left.1.sin()) as f32;
        lane.left_im[k] = (mode.left.0 * mode.left.1.cos()) as f32;
        lane.right_re[k] = (mode.right.0 * mode.right.1.sin()) as f32;
        lane.right_im[k] = (mode.right.0 * mode.right.1.cos()) as f32;
        lane.tap_a[k] = mode.tap_a as f32;
        lane.tap_b[k] = mode.tap_b as f32;
    }
    /// Multiplies the per-sample radius of mode `index` by `factor` (extra damping).
    pub fn damp(&mut self, index: usize, factor: f64) {
        let (lane, k) = (&mut self.lanes[index / LANE], index % LANE);
        let f = factor as f32;
        lane.radius[k] *= f;
        lane.c[k] *= f;
        lane.s[k] *= f;
    }
    /// Multiplies the radius of every active mode by `factor`.
    pub fn damp_all(&mut self, factor: f64) {
        let f = factor as f32;
        for lane in &mut self.lanes[..self.active] {
            for k in 0..LANE {
                lane.radius[k] *= f;
                lane.c[k] *= f;
                lane.s[k] *= f;
            }
        }
    }
    /// Recomputes every active mode's rotation for a frequency ratio.
    pub fn retune(&mut self, ratio: f64) {
        for lane in &mut self.lanes[..self.active] {
            for k in 0..LANE {
                let w = f64::from(lane.omega[k]) * ratio;
                let r = if w < std::f64::consts::PI * 0.98 {
                    f64::from(lane.radius[k])
                } else {
                    0.0
                };
                lane.c[k] = (r * w.cos()) as f32;
                lane.s[k] = (r * w.sin()) as f32;
            }
        }
    }
    /// Adds `amount` to the velocity phasor of mode `index`.
    pub fn kick(&mut self, index: usize, amount: f64) {
        self.lanes[index / LANE].re[index % LANE] += amount as f32;
    }
    /// Advances every active mode by one sample with a common drive input.
    #[inline]
    pub fn step(&mut self, drive: f32) -> Frame {
        let mut left = [0.0_f32; LANE];
        let mut right = [0.0_f32; LANE];
        let mut tap_a = [0.0_f32; LANE];
        let mut tap_b = [0.0_f32; LANE];
        for lane in &mut self.lanes[..self.active] {
            for k in 0..LANE {
                let re = lane.c[k] * lane.re[k] - lane.s[k] * lane.im[k] + lane.drive[k] * drive;
                let im = lane.s[k] * lane.re[k] + lane.c[k] * lane.im[k];
                lane.re[k] = re;
                lane.im[k] = im;
                left[k] += lane.left_re[k] * re + lane.left_im[k] * im;
                right[k] += lane.right_re[k] * re + lane.right_im[k] * im;
                tap_a[k] += lane.tap_a[k] * im;
                tap_b[k] += lane.tap_b[k] * im;
            }
        }
        Frame {
            left: left.iter().sum(),
            right: right.iter().sum(),
            tap_a: tap_a.iter().sum(),
            tap_b: tap_b.iter().sum(),
        }
    }
    /// Advances every active mode without drive or auxiliary sums.
    #[inline]
    pub fn step_free(&mut self) -> (f32, f32) {
        let mut left = [0.0_f32; LANE];
        let mut right = [0.0_f32; LANE];
        for lane in &mut self.lanes[..self.active] {
            for k in 0..LANE {
                let re = lane.c[k] * lane.re[k] - lane.s[k] * lane.im[k];
                let im = lane.s[k] * lane.re[k] + lane.c[k] * lane.im[k];
                lane.re[k] = re;
                lane.im[k] = im;
                left[k] += lane.left_re[k] * re + lane.left_im[k] * im;
                right[k] += lane.right_re[k] * re + lane.right_im[k] * im;
            }
        }
        (left.iter().sum(), right.iter().sum())
    }
    /// Drops trailing lanes whose loudest output is below `threshold`.
    /// Order modes so the shortest-lived ones come last. Returns the new length.
    pub fn trim(&mut self, threshold: f32) -> usize {
        let limit = threshold * threshold;
        while self.active > 0 {
            let lane = &self.lanes[self.active - 1];
            let mut loudest = 0.0_f32;
            for k in 0..LANE {
                let gain = (lane.left_re[k].abs() + lane.left_im[k].abs())
                    .max(lane.right_re[k].abs() + lane.right_im[k].abs());
                let power = (lane.re[k] * lane.re[k] + lane.im[k] * lane.im[k]) * gain * gain;
                loudest = loudest.max(power);
            }
            // NaN compares false and is removed with the lane.
            if loudest > limit {
                break;
            }
            self.lanes[self.active - 1] = Lane::default();
            self.active -= 1;
        }
        self.active * LANE
    }
    /// Largest output-weighted phasor magnitude among the active modes.
    pub fn level(&self) -> f32 {
        let mut loudest = 0.0_f32;
        for lane in &self.lanes[..self.active] {
            for k in 0..LANE {
                let gain = (lane.left_re[k].abs() + lane.left_im[k].abs())
                    .max(lane.right_re[k].abs() + lane.right_im[k].abs());
                loudest =
                    loudest.max((lane.re[k] * lane.re[k] + lane.im[k] * lane.im[k]) * gain * gain);
            }
        }
        loudest.sqrt()
    }
}

/// Deterministic value in `[0, 1)` from two integers (construction-time jitter).
pub fn hash01(a: u32, b: u32) -> f64 {
    let mut x = a.wrapping_mul(0x9E37_79B9) ^ b.wrapping_mul(0x85EB_CA6B) ^ 0x27D4_EB2F;
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    x = x.wrapping_mul(0x297A_2D39);
    x ^= x >> 15;
    f64::from(x >> 8) / f64::from(1_u32 << 24)
}

/// Piecewise-linear interpolation through ascending `(x, y)` anchors, clamped at the ends.
pub fn interpolate(table: &[(f64, f64)], x: f64) -> f64 {
    if x <= table[0].0 {
        return table[0].1;
    }
    for pair in table.windows(2) {
        if x <= pair[1].0 {
            let t = (x - pair[0].0) / (pair[1].0 - pair[0].0);
            return pair[0].1 + t * (pair[1].1 - pair[0].1);
        }
    }
    table[table.len() - 1].1
}

/// Level below which [`soft_limit`] is exactly transparent.
pub const LIMIT_KNEE: f32 = 0.7;
/// Polyphonic headroom: identity up to [`LIMIT_KNEE`], then a smooth
/// saturation that never exceeds full scale. Stateless, so it cannot pump.
#[inline]
pub fn soft_limit(x: f32) -> f32 {
    let magnitude = x.abs();
    if magnitude <= LIMIT_KNEE {
        x
    } else {
        let over = (magnitude - LIMIT_KNEE) / (1.0 - LIMIT_KNEE);
        (LIMIT_KNEE + (1.0 - LIMIT_KNEE) * over.tanh()).copysign(x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mode_rings_at_its_frequency_and_decay() {
        let rate = 48_000.0;
        let mut bank = ModeBank::new(8);
        let t60 = 0.5;
        bank.set(
            0,
            Mode {
                omega: std::f64::consts::TAU * 1000.0 / rate,
                decay: 6.907_755 / (t60 * rate),
                drive: 1.0,
                left: (1.0, 0.0),
                right: (1.0, std::f64::consts::FRAC_PI_2),
                tap_a: 1.0,
                tap_b: 0.0,
            },
        );
        bank.set_len(1);
        let mut crossings = 0;
        let mut previous = 0.0;
        let mut frame = bank.step(1.0);
        for i in 0..24_000 {
            if previous <= 0.0 && frame.left > 0.0 {
                crossings += 1;
            }
            previous = frame.left;
            if i == 23_999 {
                let level = bank.level();
                assert!((f64::from(level).log10() * 20.0 + 60.0).abs() < 0.5);
            }
            frame = bank.step(0.0);
        }
        assert!((499..=501).contains(&crossings), "crossings={crossings}");
        assert_eq!(bank.trim(1.0), 0);
        assert!(bank.is_empty());
    }
    #[test]
    fn interpolation_and_hash_are_bounded() {
        let table = [(0.0, 1.0), (10.0, 3.0)];
        assert_eq!(interpolate(&table, -1.0), 1.0);
        assert_eq!(interpolate(&table, 5.0), 2.0);
        assert_eq!(interpolate(&table, 11.0), 3.0);
        for i in 0..1000 {
            let v = hash01(i, 7);
            assert!((0.0..1.0).contains(&v));
        }
    }
}
