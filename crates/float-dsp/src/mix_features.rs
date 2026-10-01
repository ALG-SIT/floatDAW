//! Mix Predictor v2 feature contract (ADR-0093).
//!
//! The data factory and the runtime both call [`extract_mix_features`], so the
//! features a model is trained on are computed by the same code that feeds it
//! at inference time.

use super::{Biquad, Coefficients, OnePole, energy_to_lufs, mean, window_energies};

/// Contract identifier stored in data-factory records and ONNX metadata.
pub const MIX_RESTORE_CONTRACT: &str = "mix-restore-v2";

/// Number of features produced by [`extract_mix_features`].
pub const MIX_FEATURE_COUNT: usize = 14;

/// Feature names in model-input order.
pub const MIX_FEATURE_NAMES: [&str; MIX_FEATURE_COUNT] = [
    "loudness_lufs",
    "true_peak_dbtp",
    "crest_factor_db",
    "band_sub_rel_db",
    "band_low_rel_db",
    "band_lowmid_rel_db",
    "band_mid_rel_db",
    "band_highmid_rel_db",
    "band_presence_rel_db",
    "band_air_rel_db",
    "spectral_center_log2_khz",
    "lr_balance_db",
    "lr_correlation",
    "side_to_mid_db",
];

/// Number of correction outputs a v2 model returns.
pub const MIX_CORRECTION_COUNT: usize = 4;

/// Correction names in model-output order. Each value is a delta to add to the
/// target track's current setting.
pub const MIX_CORRECTION_NAMES: [&str; MIX_CORRECTION_COUNT] = [
    "track_volume_db_delta",
    "track_pan_delta",
    "eq_low_gain_db_delta",
    "eq_mid_gain_db_delta",
];

/// Loudness below which a render is treated as silence and not analyzed.
pub const MIX_SILENCE_LUFS: f64 = -60.0;

/// Crossovers of the one-pole split cascade. 180 Hz and 1 kHz match the
/// `float.eq` low split and default mid split, so EQ changes move the
/// corresponding bands directly.
const SPLITS_HZ: [f64; 6] = [90.0, 180.0, 450.0, 1_000.0, 2_500.0, 6_000.0];
/// Geometric band centers used for the spectral-center feature.
const BAND_CENTERS_HZ: [f64; 7] = [55.0, 127.0, 285.0, 671.0, 1_581.0, 3_873.0, 9_798.0];
const BAND_REL_FLOOR_DB: f64 = -60.0;

/// Extracts the 14 v2 features from interleaved stereo PCM.
///
/// Returns `None` when the input is not stereo, is empty, or is quieter than
/// [`MIX_SILENCE_LUFS`]; a silent track has nothing to restore.
pub fn extract_mix_features(
    interleaved: &[f32],
    channels: u16,
    sample_rate: u32,
) -> Option<[f32; MIX_FEATURE_COUNT]> {
    if channels != 2 || interleaved.len() < 2 || sample_rate == 0 {
        return None;
    }
    let (left, right): (Vec<f64>, Vec<f64>) = interleaved
        .as_chunks::<2>()
        .0
        .iter()
        .map(|frame| (f64::from(frame[0]), f64::from(frame[1])))
        .unzip();

    let loudness = stereo_integrated_lufs(&left, &right, sample_rate)?;
    if loudness < MIX_SILENCE_LUFS {
        return None;
    }

    let frames = left.len() as f64;
    let power_l = left.iter().map(|x| x * x).sum::<f64>() / frames;
    let power_r = right.iter().map(|x| x * x).sum::<f64>() / frames;
    let power = 0.5 * (power_l + power_r);
    let peak = left
        .iter()
        .chain(right.iter())
        .map(|x| x.abs())
        .fold(0.0, f64::max);
    // Contract v2 feature values are frozen for compatibility with existing
    // training records and models. Analysis APIs use the corrected filters.
    let true_peak = legacy_true_peak_linear(&left).max(legacy_true_peak_linear(&right));

    let bands_l = band_powers(&left, sample_rate);
    let bands_r = band_powers(&right, sample_rate);
    let bands: Vec<f64> = bands_l.iter().zip(&bands_r).map(|(l, r)| l + r).collect();
    let band_total: f64 = bands.iter().sum();
    let mut features = [0.0_f32; MIX_FEATURE_COUNT];
    features[0] = loudness as f32;
    features[1] = ratio_db(true_peak * true_peak, 1.0, -70.0, 20.0) as f32;
    features[2] = ratio_db(peak * peak, power, 0.0, 60.0) as f32;
    for (index, band) in bands.iter().enumerate() {
        features[3 + index] = ratio_db(*band, band_total, BAND_REL_FLOOR_DB, 0.0) as f32;
    }
    features[10] = if band_total > 0.0 {
        (bands
            .iter()
            .zip(BAND_CENTERS_HZ)
            .map(|(band, center)| band * (center / 1_000.0).log2())
            .sum::<f64>()
            / band_total) as f32
    } else {
        0.0
    };
    features[11] = ratio_db(power_l, power_r, -30.0, 30.0) as f32;
    let cross = left.iter().zip(&right).map(|(l, r)| l * r).sum::<f64>() / frames;
    let denominator = (power_l * power_r).sqrt();
    features[12] = if denominator > 0.0 {
        (cross / denominator).clamp(-1.0, 1.0) as f32
    } else {
        0.0
    };
    // M = (L + R) / 2 and S = (L - R) / 2, so their powers follow from the
    // channel powers and the cross term without another pass.
    let power_mid = 0.25 * (power_l + power_r + 2.0 * cross);
    let power_side = 0.25 * (power_l + power_r - 2.0 * cross);
    features[13] = ratio_db(power_side, power_mid, -40.0, 20.0) as f32;
    Some(features)
}

/// BS.1770 gated integrated loudness with the two channel powers summed.
fn stereo_integrated_lufs(left: &[f64], right: &[f64], sample_rate: u32) -> Option<f64> {
    let weighted_l = legacy_k_weight(left, sample_rate);
    let weighted_r = legacy_k_weight(right, sample_rate);
    // window_energies squares its input, so feeding hypot(L, R) yields the
    // per-window mean of L² + R², the channel-summed energy BS.1770 gates on.
    let combined: Vec<f64> = weighted_l
        .iter()
        .zip(&weighted_r)
        .map(|(l, r)| l.hypot(*r))
        .collect();
    let block = ((sample_rate as f64 * 0.4).round() as usize).max(1);
    let step = ((sample_rate as f64 * 0.1).round() as usize).max(1);
    let absolute: Vec<f64> = window_energies(&combined, block, step)
        .into_iter()
        .filter(|energy| energy_to_lufs(*energy) >= -70.0)
        .collect();
    let relative_gate = energy_to_lufs(mean(&absolute)) - 10.0;
    let gated: Vec<f64> = absolute
        .into_iter()
        .filter(|energy| energy_to_lufs(*energy) >= relative_gate)
        .collect();
    let integrated = mean(&gated);
    (integrated > 0.0).then(|| energy_to_lufs(integrated))
}

fn legacy_k_weight(input: &[f64], sample_rate: u32) -> Vec<f64> {
    let shelf = legacy_shelf_coefficients(
        sample_rate as f64,
        1_681.974_450_955_533,
        3.999_843_853_973_347,
        0.707_175_236_955_419_6,
    );
    let high_pass = legacy_high_pass_coefficients(
        sample_rate as f64,
        38.135_470_876_024_44,
        0.500_327_037_323_877_3,
    );
    let mut first = Biquad::new(shelf);
    let mut second = Biquad::new(high_pass);
    input
        .iter()
        .map(|sample| second.process(first.process(*sample)))
        .collect()
}

fn legacy_shelf_coefficients(
    sample_rate: f64,
    frequency: f64,
    gain_db: f64,
    q: f64,
) -> Coefficients {
    let a = 10.0_f64.powf(gain_db / 40.0);
    let omega = 2.0 * std::f64::consts::PI * frequency / sample_rate;
    let alpha = omega.sin() / (2.0 * q);
    let beta = 2.0 * a.sqrt() * alpha;
    let cos = omega.cos();
    legacy_normalize(
        a * ((a + 1.0) + (a - 1.0) * cos + beta),
        -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
        a * ((a + 1.0) + (a - 1.0) * cos - beta),
        (a + 1.0) - (a - 1.0) * cos + beta,
        2.0 * ((a - 1.0) - (a + 1.0) * cos),
        (a + 1.0) - (a - 1.0) * cos - beta,
    )
}

fn legacy_high_pass_coefficients(sample_rate: f64, frequency: f64, q: f64) -> Coefficients {
    let omega = 2.0 * std::f64::consts::PI * frequency / sample_rate;
    let alpha = omega.sin() / (2.0 * q);
    let cos = omega.cos();
    legacy_normalize(
        (1.0 + cos) / 2.0,
        -(1.0 + cos),
        (1.0 + cos) / 2.0,
        1.0 + alpha,
        -2.0 * cos,
        1.0 - alpha,
    )
}

fn legacy_normalize(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Coefficients {
    Coefficients {
        b0: b0 / a0,
        b1: b1 / a0,
        b2: b2 / a0,
        a1: a1 / a0,
        a2: a2 / a0,
    }
}

fn legacy_true_peak_linear(samples: &[f64]) -> f64 {
    samples.windows(2).fold(
        samples.first().copied().unwrap_or(0.0).abs(),
        |peak, pair| {
            (1..=4).fold(peak, |candidate, phase| {
                let t = phase as f64 / 4.0;
                candidate.max((pair[0] + (pair[1] - pair[0]) * t).abs())
            })
        },
    )
}

/// Mean power of each of the seven bands of a one-pole split cascade.
fn band_powers(samples: &[f64], sample_rate: u32) -> [f64; 7] {
    let mut filters = [
        OnePole::default(),
        OnePole::default(),
        OnePole::default(),
        OnePole::default(),
        OnePole::default(),
        OnePole::default(),
    ];
    for (filter, cutoff) in filters.iter_mut().zip(SPLITS_HZ) {
        filter.set_cutoff(f64::from(sample_rate), cutoff);
    }
    let mut powers = [0.0; 7];
    for sample in samples {
        let input = *sample as f32;
        let mut previous = 0.0_f32;
        for (index, filter) in filters.iter_mut().enumerate() {
            let low = filter.process(input);
            let band = f64::from(low - previous);
            powers[index] += band * band;
            previous = low;
        }
        let top = f64::from(input - previous);
        powers[6] += top * top;
    }
    let count = samples.len().max(1) as f64;
    powers.map(|power| power / count)
}

fn ratio_db(numerator: f64, denominator: f64, floor: f64, ceiling: f64) -> f64 {
    if numerator <= 0.0 {
        return floor;
    }
    if denominator <= 0.0 {
        return ceiling;
    }
    (10.0 * (numerator / denominator).log10()).clamp(floor, ceiling)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn tone(frequency: f64, amplitude: f64, gain_l: f64, gain_r: f64) -> Vec<f32> {
        (0..RATE as usize * 2)
            .flat_map(|frame| {
                let value = amplitude
                    * (2.0 * std::f64::consts::PI * frequency * frame as f64 / f64::from(RATE))
                        .sin();
                [(value * gain_l) as f32, (value * gain_r) as f32]
            })
            .collect()
    }

    #[test]
    fn silence_and_non_stereo_input_yield_no_features() {
        assert!(extract_mix_features(&vec![0.0; 96_000], 2, RATE).is_none());
        assert!(extract_mix_features(&tone(440.0, 0.5, 1.0, 1.0), 1, RATE).is_none());
    }

    #[test]
    fn loudness_tracks_gain_one_to_one() {
        let quiet = extract_mix_features(&tone(440.0, 0.1, 1.0, 1.0), 2, RATE).unwrap();
        let loud = extract_mix_features(&tone(440.0, 0.2, 1.0, 1.0), 2, RATE).unwrap();
        let delta = loud[0] - quiet[0];
        assert!((delta - 6.02).abs() < 0.05, "loudness delta {delta}");
        // Level-relative features do not move with gain.
        for index in 3..MIX_FEATURE_COUNT {
            assert!(
                (loud[index] - quiet[index]).abs() < 1.0e-3,
                "feature {index}"
            );
        }
    }

    #[test]
    fn mix_restore_v2_features_keep_the_trained_numeric_contract() {
        let features = extract_mix_features(&tone(1_000.0, 0.1, 1.0, 1.0), 2, RATE).unwrap();
        assert!(
            (features[0] - -20.2527).abs() < 0.002,
            "LUFS feature {}",
            features[0]
        );
        assert!(
            (features[1] - -20.0).abs() < 0.002,
            "true peak feature {}",
            features[1]
        );
    }

    #[test]
    fn stereo_placement_is_observable() {
        let center = extract_mix_features(&tone(440.0, 0.3, 1.0, 1.0), 2, RATE).unwrap();
        let left = extract_mix_features(&tone(440.0, 0.3, 1.0, 0.5), 2, RATE).unwrap();
        assert!(center[11].abs() < 1.0e-3);
        assert!((left[11] - 6.02).abs() < 0.05, "balance {}", left[11]);
        assert!(center[13] <= -39.9, "centered mono has no side");
        assert!(left[13] > -12.0, "panned mono has side energy");
        assert!((center[12] - 1.0).abs() < 1.0e-6);
    }

    #[test]
    fn band_energy_follows_frequency() {
        let low = extract_mix_features(&tone(60.0, 0.3, 1.0, 1.0), 2, RATE).unwrap();
        let high = extract_mix_features(&tone(4_000.0, 0.3, 1.0, 1.0), 2, RATE).unwrap();
        assert!(low[3] > low[8], "60 Hz lands in the sub band");
        assert!(high[8] > high[3], "4 kHz lands in the presence band");
        assert!(high[10] > low[10], "spectral center rises with frequency");
    }

    #[test]
    fn names_match_counts() {
        assert_eq!(MIX_FEATURE_NAMES.len(), MIX_FEATURE_COUNT);
        assert_eq!(MIX_CORRECTION_NAMES.len(), MIX_CORRECTION_COUNT);
    }
}
