//! Regression tests for fixed-band spectral analysis.

use float_dsp::{AnalysisKind, analyze_interleaved};

fn tone(frequency: f64, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|frame| {
            (0.25 * (std::f64::consts::TAU * frequency * frame as f64 / 48_000.0).sin()) as f32
        })
        .collect()
}

#[test]
fn spectrum_includes_music_before_a_silent_export_tail() {
    let mut samples = tone(1_000.0, 48_000);
    samples.resize(96_000, 0.0);
    let spectrum = analyze_interleaved(&samples, 1, 48_000, AnalysisKind::Spectrum)
        .spectrum
        .unwrap();
    assert!(
        (spectrum.centroid_hz - 1_000.0).abs() < 40.0,
        "{spectrum:?}"
    );
    // A .25-amplitude sine active for half the file has .015625 mean-square energy.
    assert!(
        (spectrum.bands.mid_db - 10.0_f64 * 0.015625_f64.log10()).abs() < 0.5,
        "{spectrum:?}"
    );
}

#[test]
fn spectrum_measures_stereo_energy_without_phase_cancellation() {
    let mono = tone(1_000.0, 48_000);
    let stereo: Vec<_> = mono.iter().flat_map(|sample| [*sample, -*sample]).collect();
    let spectrum = analyze_interleaved(&stereo, 2, 48_000, AnalysisKind::Spectrum)
        .spectrum
        .unwrap();
    assert!(
        (spectrum.centroid_hz - 1_000.0).abs() < 40.0,
        "{spectrum:?}"
    );
    assert!(
        (spectrum.bands.mid_db - 10.0_f64 * 0.03125_f64.log10()).abs() < 0.5,
        "{spectrum:?}"
    );
}

#[test]
fn spectrum_includes_the_upper_half_of_the_audible_range() {
    let samples = tone(16_000.0, 48_000);
    let spectrum = analyze_interleaved(&samples, 1, 48_000, AnalysisKind::Spectrum)
        .spectrum
        .unwrap();
    assert!(
        (spectrum.centroid_hz - 16_000.0).abs() < 50.0,
        "{spectrum:?}"
    );
    assert!(
        (spectrum.bands.high_db - 10.0_f64 * 0.03125_f64.log10()).abs() < 0.5,
        "{spectrum:?}"
    );
}

#[test]
fn spectrum_short_and_silent_inputs_remain_finite() {
    for samples in [vec![], vec![0.0], vec![0.2], vec![0.0; 9_000]] {
        let spectrum = analyze_interleaved(&samples, 1, 48_000, AnalysisKind::Spectrum)
            .spectrum
            .unwrap();
        assert!(spectrum.centroid_hz.is_finite());
        assert!(spectrum.bands.low_db.is_finite());
        assert!(spectrum.crest_factor_db.is_finite());
    }
}

#[test]
fn spectrum_is_polarity_invariant_and_silent_bands_use_the_db_floor() {
    let positive = tone(8_000.0, 12_000);
    let negative: Vec<_> = positive.iter().map(|sample| -*sample).collect();
    let positive_spectrum = analyze_interleaved(&positive, 1, 48_000, AnalysisKind::Spectrum)
        .spectrum
        .unwrap();
    let negative_spectrum = analyze_interleaved(&negative, 1, 48_000, AnalysisKind::Spectrum)
        .spectrum
        .unwrap();
    assert!((positive_spectrum.centroid_hz - 8_000.0).abs() < 60.0);
    assert!((positive_spectrum.centroid_hz - negative_spectrum.centroid_hz).abs() < 1e-9);
    assert!(
        (positive_spectrum.bands.high_mid_db - negative_spectrum.bands.high_mid_db).abs() < 1e-9
    );

    let silence = analyze_interleaved(&vec![0.0; 8_192], 1, 48_000, AnalysisKind::Spectrum)
        .spectrum
        .unwrap();
    assert_eq!(silence.centroid_hz, 0.0);
    assert_eq!(silence.bands.low_db, -120.0);
    assert_eq!(silence.bands.high_db, -120.0);
}

#[test]
fn short_tone_energy_is_calibrated_across_silent_tail_lengths() {
    for active_frames in [128, 256, 512, 1_024, 2_048, 4_096] {
        let mut samples = tone(1_000.0, active_frames);
        samples.resize(active_frames * 2, 0.0);
        let spectrum = analyze_interleaved(&samples, 1, 48_000, AnalysisKind::Spectrum)
            .spectrum
            .unwrap();
        let expected_db = 10.0 * (0.03125 * active_frames as f64 / samples.len() as f64).log10();
        assert!(
            (spectrum.bands.mid_db - expected_db).abs() < 0.8,
            "active={active_frames} expected={expected_db} measured={}",
            spectrum.bands.mid_db
        );
    }
}
