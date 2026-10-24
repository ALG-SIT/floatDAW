//! Cross-layer scalar-domain regressions for the built-in preamp.
use float_dsp::Preamp;

#[test]
fn fractional_modes_quantize_like_other_builtin_choices() {
    // Core validates the metadata interval, and automation can emit every
    // intermediate value; rejecting those would bypass a restored processor.
    for (value, expected) in [
        (0.0, 0.0),
        (0.25, 0.0),
        (0.499, 0.0),
        (0.5, 1.0),
        (0.75, 1.0),
        (1.0, 1.0),
    ] {
        let processor = Preamp::new(48_000);
        assert!(
            processor.set_parameter("mode", value),
            "mode {value} is inside the declared scalar domain"
        );
        assert_eq!(processor.parameter("mode"), Some(expected));
        let (mut left, mut right) = (0.5_f32, -0.25_f32);
        processor.process_frame(&mut left, &mut right);
        let wanted = if expected == 0.0 {
            0.5_f32
        } else {
            0.5_f32.tanh()
        };
        assert_eq!(left.to_bits(), wanted.to_bits());
        assert!(right.is_finite());
    }
}

#[test]
fn clean_unity_preserves_tiny_finite_samples_and_signed_zero() {
    let processor = Preamp::new(48_000);
    for input in [
        0.0_f32,
        -0.0,
        1.0e-21,
        -1.0e-30,
        f32::MIN_POSITIVE,
        f32::from_bits(1),
        f32::MAX,
    ] {
        let (mut left, mut right) = (input, -input);
        processor.process_frame(&mut left, &mut right);
        assert_eq!(
            left.to_bits(),
            input.to_bits(),
            "Clean unity must not gate finite audio"
        );
        assert_eq!(right.to_bits(), (-input).to_bits());
    }
}

#[test]
fn switching_back_to_clean_eventually_restores_exact_unity() {
    let processor = Preamp::new(48_000);
    assert!(processor.set_parameter("mode", 1.0));
    let (mut left, mut right) = (0.5, 0.5);
    processor.process_frame(&mut left, &mut right);
    assert!(processor.set_parameter("mode", 0.0));
    for _ in 0..48_000 {
        left = 0.5;
        right = 0.5;
        processor.process_frame(&mut left, &mut right);
    }
    left = 1.0e-21;
    right = -0.0;
    processor.process_frame(&mut left, &mut right);
    assert_eq!(left.to_bits(), 1.0e-21_f32.to_bits());
    assert_eq!(right.to_bits(), (-0.0_f32).to_bits());
}

#[test]
fn invalid_parameters_are_rejected_without_changing_targets_and_extremes_stay_finite() {
    let p = Preamp::new(48_000);
    for (name, min, max) in [
        ("mode", 0.0, 1.0),
        ("input_gain_db", -60.0, 24.0),
        ("drive_db", 0.0, 24.0),
        ("output_gain_db", -60.0, 24.0),
    ] {
        for invalid in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            min - 1.0,
            max + 1.0,
        ] {
            let before = p.parameter(name);
            assert!(!p.set_parameter(name, invalid));
            assert_eq!(p.parameter(name), before);
        }
        assert!(p.set_parameter(name, min));
        assert!(p.set_parameter(name, max));
    }
    assert!(!p.set_parameter("unknown", 0.0));
    for mode in [0.0, 1.0] {
        p.reset();
        assert!(p.set_parameter("mode", mode));
        for input in [
            f32::MAX,
            -f32::MAX,
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            0.0,
        ] {
            let (mut l, mut r) = (input, 0.0);
            p.process_frame(&mut l, &mut r);
            assert!(l.is_finite());
            assert_eq!(r, 0.0);
        }
    }
}
