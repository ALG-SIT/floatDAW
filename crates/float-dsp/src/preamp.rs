//! Transparent gain and soft-saturating analog preamp.

#![deny(missing_docs)]

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use crate::{
    AtomicFloat, ParameterMetadata, StereoProcessor, db_to_linear, flush_denormal_f32,
    smooth_atomic, valid_parameter,
};

/// Preamp operating mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreampMode {
    /// Pure linear gain with drive ignored.
    Clean = 0,
    /// Soft saturation using tanh transfer curve.
    Analog = 1,
}

/// Preamp parameter metadata.
pub const PREAMP_PARAMETERS: &[ParameterMetadata] = &[
    ParameterMetadata {
        id: "mode",
        name: "Mode",
        unit: "choice",
        min: 0.0,
        max: 1.0,
        default: 0.0,
        description: "Selects clean linear amplification or analog saturation.",
    },
    ParameterMetadata {
        id: "input_gain_db",
        name: "Input Gain",
        unit: "dB",
        min: -60.0,
        max: 24.0,
        default: 0.0,
        description: "Controls the input level before saturation.",
    },
    ParameterMetadata {
        id: "drive_db",
        name: "Drive",
        unit: "dB",
        min: 0.0,
        max: 24.0,
        default: 0.0,
        description: "Controls saturation intensity in Analog mode.",
    },
    ParameterMetadata {
        id: "output_gain_db",
        name: "Output Gain",
        unit: "dB",
        min: -60.0,
        max: 24.0,
        default: 0.0,
        description: "Controls the post-saturation output trim.",
    },
];

/// Transparent gain and soft-saturating preamp processor.
pub struct Preamp {
    mode: AtomicU8,
    input_gain_db: AtomicFloat,
    drive_db: AtomicFloat,
    output_gain_db: AtomicFloat,
    current_mode: AtomicFloat,
    current_input_gain_db: AtomicFloat,
    current_drive_db: AtomicFloat,
    current_output_gain_db: AtomicFloat,
    started: AtomicBool,
}

impl Preamp {
    /// Creates a transparent clean preamp.
    pub fn new(_sample_rate: u32) -> Self {
        Self {
            mode: AtomicU8::new(0),
            input_gain_db: AtomicFloat::new(0.0),
            drive_db: AtomicFloat::new(0.0),
            output_gain_db: AtomicFloat::new(0.0),
            current_mode: AtomicFloat::new(0.0),
            current_input_gain_db: AtomicFloat::new(0.0),
            current_drive_db: AtomicFloat::new(0.0),
            current_output_gain_db: AtomicFloat::new(0.0),
            started: AtomicBool::new(false),
        }
    }

    /// Sets one parameter in its display-unit domain.
    pub fn set_parameter(&self, id: &str, value: f64) -> bool {
        match id {
            "mode" if valid_parameter(value, 0.0, 1.0) => {
                // Core and automation validate the continuous metadata interval.
                // Follow other built-in choices and quantize at the midpoint.
                self.mode.store(u8::from(value >= 0.5), Ordering::Relaxed);
            }
            "input_gain_db" if valid_parameter(value, -60.0, 24.0) => {
                self.input_gain_db.store(value);
            }
            "drive_db" if valid_parameter(value, 0.0, 24.0) => {
                self.drive_db.store(value);
            }
            "output_gain_db" if valid_parameter(value, -60.0, 24.0) => {
                self.output_gain_db.store(value);
            }
            _ => return false,
        }
        if !self.started.load(Ordering::Relaxed) {
            match id {
                "mode" => self
                    .current_mode
                    .store(f64::from(self.mode.load(Ordering::Relaxed))),
                "input_gain_db" => self.current_input_gain_db.store(value),
                "drive_db" => self.current_drive_db.store(value),
                "output_gain_db" => self.current_output_gain_db.store(value),
                _ => {}
            }
        }
        true
    }

    /// Reads one parameter in its display-unit domain.
    pub fn parameter(&self, id: &str) -> Option<f64> {
        match id {
            "mode" => Some(f64::from(self.mode.load(Ordering::Relaxed))),
            "input_gain_db" => Some(self.input_gain_db.load()),
            "drive_db" => Some(self.drive_db.load()),
            "output_gain_db" => Some(self.output_gain_db.load()),
            _ => None,
        }
    }

    /// Processes one stereo frame in place.
    pub fn process_frame(&self, left: &mut f32, right: &mut f32) {
        self.started.store(true, Ordering::Relaxed);

        let target_mode = f64::from(self.mode.load(Ordering::Relaxed));
        let smoothed_mode = smooth_atomic(&self.current_mode, target_mode, 0.002);
        // Finish the crossfade exactly: an asymptotic residue must not leave
        // the Analog path (including its tiny-signal flush) active forever.
        let mode_blend = if (smoothed_mode - target_mode).abs() < 1.0e-9 {
            self.current_mode.store(target_mode);
            target_mode
        } else {
            smoothed_mode
        };
        let in_gain_db = smooth_atomic(
            &self.current_input_gain_db,
            self.input_gain_db.load(),
            0.002,
        );
        let drive_db = smooth_atomic(&self.current_drive_db, self.drive_db.load(), 0.002);
        let out_gain_db = smooth_atomic(
            &self.current_output_gain_db,
            self.output_gain_db.load(),
            0.002,
        );

        let in_gain = db_to_linear(in_gain_db);
        let out_gain = db_to_linear(out_gain_db);
        let drive_gain = db_to_linear(drive_db);

        let is_clean_unity = in_gain_db == 0.0 && out_gain_db == 0.0;

        for sample in [left, right] {
            let input = *sample;
            if !input.is_finite() {
                *sample = 0.0;
                continue;
            }

            // Clean path: linear amplification, drive ignored. Bit-unity at 0 dB.
            let clean_out = if is_clean_unity {
                input
            } else {
                input * in_gain * out_gain
            };

            let output = if mode_blend <= 0.0 {
                clean_out
            } else {
                // Analog path: tanh(input * input_gain * drive_gain) * output_gain
                // Does NOT normalize small-signal drive gain.
                let saturated = (input * in_gain * drive_gain).tanh() * out_gain;
                if mode_blend >= 1.0 {
                    saturated
                } else {
                    let b = mode_blend as f32;
                    clean_out * (1.0 - b) + saturated * b
                }
            };

            let finite_out = if output.is_finite() { output } else { 0.0 };
            // Clean is a feed-forward gain path, not a gate: preserve tiny
            // finite samples and signed zero as well as ordinary audio.
            *sample = if mode_blend <= 0.0 {
                finite_out
            } else {
                flush_denormal_f32(finite_out)
            };
        }
    }

    /// Resets all signal-history state without changing parameters.
    pub fn reset(&self) {
        self.current_mode
            .store(f64::from(self.mode.load(Ordering::Relaxed)));
        self.current_input_gain_db.store(self.input_gain_db.load());
        self.current_drive_db.store(self.drive_db.load());
        self.current_output_gain_db
            .store(self.output_gain_db.load());
        self.started.store(false, Ordering::Relaxed);
    }
}

impl StereoProcessor for Preamp {
    fn parameters(&self) -> &'static [ParameterMetadata] {
        PREAMP_PARAMETERS
    }

    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        Preamp::set_parameter(self, id, value)
    }

    fn parameter(&self, id: &str) -> Option<f64> {
        Preamp::parameter(self, id)
    }

    fn process_stereo(&mut self, samples: &mut [f32]) {
        for frame in samples.as_chunks_mut::<2>().0 {
            let (left, right) = frame.split_at_mut(1);
            self.process_frame(&mut left[0], &mut right[0]);
        }
    }

    fn reset(&mut self) {
        Preamp::reset(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_mode_bit_unity_and_gain_and_drive_ignored() {
        let preamp = Preamp::new(48_000);

        // 1. Clean default (0 dB) is bit-unity.
        let mut left = 0.42_f32;
        let mut right = -0.73_f32;
        let original_left = left;
        let original_right = right;
        preamp.process_frame(&mut left, &mut right);
        assert_eq!(left.to_bits(), original_left.to_bits());
        assert_eq!(right.to_bits(), original_right.to_bits());

        // 2. Drive change is completely ignored in Clean mode.
        assert!(preamp.set_parameter("drive_db", 18.0));
        let mut left = 0.5_f32;
        let mut right = -0.5_f32;
        preamp.process_frame(&mut left, &mut right);
        assert_eq!(left, 0.5_f32);
        assert_eq!(right, -0.5_f32);

        // 3. Non-zero input gain changes amplitude linearly.
        let gain_preamp = Preamp::new(48_000);
        assert!(gain_preamp.set_parameter("input_gain_db", 6.020599913279624)); // ~2.0x linear
        let mut left = 0.25_f32;
        let mut right = -0.25_f32;
        gain_preamp.process_frame(&mut left, &mut right);
        assert!((left - 0.5_f32).abs() < 1e-4, "left was {left}");
        assert!((right - -0.5_f32).abs() < 1e-4, "right was {right}");
    }

    #[test]
    fn analog_mode_deterministic_transfer_and_harmonics() {
        let preamp = Preamp::new(48_000);
        assert!(preamp.set_parameter("mode", 1.0));
        assert!(preamp.set_parameter("input_gain_db", 0.0));
        assert!(preamp.set_parameter("drive_db", 6.020599913279624)); // ~2.0x linear drive
        assert!(preamp.set_parameter("output_gain_db", 0.0));

        // 1. Transfer test: input = 0.1, drive ~ 2.0. Expected: tanh(0.1 * 2.0) = tanh(0.2) ≈ 0.19737532
        let mut left = 0.1_f32;
        let mut right = -0.1_f32;
        preamp.process_frame(&mut left, &mut right);
        let expected = 0.2_f32.tanh();
        assert!(
            (left - expected).abs() < 1e-5,
            "left was {left}, expected {expected}"
        );
        assert!(
            (right - -expected).abs() < 1e-5,
            "right was {right}, expected -{expected}"
        );

        // 2. Zero-preserving: zero in -> zero out
        let mut zero_l = 0.0_f32;
        let mut zero_r = 0.0_f32;
        preamp.process_frame(&mut zero_l, &mut zero_r);
        assert_eq!(zero_l, 0.0_f32);
        assert_eq!(zero_r, 0.0_f32);

        // 3. Determinism: identical input yields bit-exact output
        let mut run1_l = 0.35_f32;
        let mut run1_r = -0.65_f32;
        preamp.process_frame(&mut run1_l, &mut run1_r);

        let preamp2 = Preamp::new(48_000);
        assert!(preamp2.set_parameter("mode", 1.0));
        assert!(preamp2.set_parameter("drive_db", 6.020599913279624));
        let mut run2_l = 0.35_f32;
        let mut run2_r = -0.65_f32;
        preamp2.process_frame(&mut run2_l, &mut run2_r);
        assert_eq!(run1_l.to_bits(), run2_l.to_bits());
        assert_eq!(run1_r.to_bits(), run2_r.to_bits());

        // 4. Harmonics: drive adds odd harmonics
        let harmonic_ratio = |drive_db: f64| {
            let p = Preamp::new(48_000);
            assert!(p.set_parameter("mode", 1.0));
            assert!(p.set_parameter("drive_db", drive_db));
            let mut harmonics = [0.0_f64; 4];
            for frame in 0..4_800 {
                let input = (std::f32::consts::TAU * 1_000.0 * frame as f32 / 48_000.0).sin() * 0.5;
                let (mut l, mut r) = (input, input);
                p.process_frame(&mut l, &mut r);
                for h in 1..=4 {
                    let phase =
                        std::f64::consts::TAU * 1_000.0 * h as f64 * frame as f64 / 48_000.0;
                    harmonics[h - 1] += f64::from(l) * phase.sin();
                }
            }
            harmonics[1..].iter().map(|v| v * v).sum::<f64>()
                / (harmonics[0] * harmonics[0]).max(1.0e-20)
        };
        assert!(harmonic_ratio(18.0) > harmonic_ratio(0.0));
    }

    #[test]
    fn smoothing_and_initial_state_no_ramp_on_load() {
        // 1. Initial set_parameter before processing applies immediately with no ramp.
        let p = Preamp::new(48_000);
        assert!(p.set_parameter("input_gain_db", 6.020599913279624)); // ~2x linear
        let mut left = 0.5_f32;
        let mut right = 0.5_f32;
        p.process_frame(&mut left, &mut right);
        // The very first frame must already be fully scaled (no smoothing ramp from 0dB).
        assert!((left - 1.0_f32).abs() < 1e-4, "first frame left was {left}");

        // 2. Mid-stream parameter change IS smoothed (gradual transition, not instant step).
        assert!(p.set_parameter("input_gain_db", 0.0)); // target: 1x linear
        let mut l2 = 0.5_f32;
        let mut r2 = 0.5_f32;
        p.process_frame(&mut l2, &mut r2);
        // Should be between 0.5 and 1.0 due to smoothing
        assert!(l2 > 0.51 && l2 < 0.999, "smoothed frame was {l2}");

        // 3. Reset clears started flag and allows instant re-targeting without ramp.
        p.reset();
        assert!(p.set_parameter("input_gain_db", -6.020599913279624)); // ~0.5x
        let mut l3 = 1.0_f32;
        let mut r3 = 1.0_f32;
        p.process_frame(&mut l3, &mut r3);
        assert!((l3 - 0.5_f32).abs() < 1e-4, "reset first frame was {l3}");

        // 4. Mode change during playback is smoothed (crossfade without hard step).
        let mode_preamp = Preamp::new(48_000);
        assert!(mode_preamp.set_parameter("drive_db", 18.0)); // high drive in analog
        let mut ml = 0.5_f32;
        let mut mr = 0.5_f32;
        mode_preamp.process_frame(&mut ml, &mut mr);
        assert_eq!(ml, 0.5_f32); // clean mode output

        // Switch to analog while running
        assert!(mode_preamp.set_parameter("mode", 1.0));
        let mut ml2 = 0.5_f32;
        let mut mr2 = 0.5_f32;
        mode_preamp.process_frame(&mut ml2, &mut mr2);
        // Because of smoothing, mode_blend is ~0.002, so output is close to 0.5 (clean), not instant analog
        assert!(ml2 > 0.49 && ml2 < 0.51, "mode switch was {ml2}");
    }

    #[test]
    fn stereo_independence_and_finite_boundaries() {
        let p = Preamp::new(48_000);
        assert!(p.set_parameter("mode", 1.0));
        assert!(p.set_parameter("drive_db", 12.0));

        // 1. Stereo independence: L signal does not bleed into R silence
        let mut l = 0.8_f32;
        let mut r = 0.0_f32;
        p.process_frame(&mut l, &mut r);
        assert!(l > 0.0_f32);
        assert_eq!(r, 0.0_f32);

        // 2. R signal does not bleed into L silence
        let mut l2 = 0.0_f32;
        let mut r2 = 0.7_f32;
        p.process_frame(&mut l2, &mut r2);
        assert_eq!(l2, 0.0_f32);
        assert!(r2 > 0.0_f32);

        // 3. Boundaries: NaN and Inf inputs are flushed to finite 0.0
        let mut l_nan = f32::NAN;
        let mut r_inf = f32::INFINITY;
        p.process_frame(&mut l_nan, &mut r_inf);
        assert_eq!(l_nan, 0.0_f32);
        assert_eq!(r_inf, 0.0_f32);

        let mut l_neg_inf = f32::NEG_INFINITY;
        let mut r_denorm = 1.0e-38_f32;
        p.process_frame(&mut l_neg_inf, &mut r_denorm);
        assert_eq!(l_neg_inf, 0.0_f32);
        assert_eq!(r_denorm, 0.0_f32);
    }
}
