//! Acceptance tests for every physical instrument model.
mod support;
use support::{CASES, physical};

#[test]
fn adding_a_voice_does_not_rescale_a_ringing_string() {
    use float_dsp::physical::PhysicalInstrument;
    for model in 0..4 {
        let mut a = PhysicalInstrument::new("float.pluck", 48_000).unwrap();
        let mut b = PhysicalInstrument::new("float.pluck", 48_000).unwrap();
        let mut combined = PhysicalInstrument::new("float.pluck", 48_000).unwrap();
        for p in [&mut a, &mut b, &mut combined] {
            p.set_parameter("model", f64::from(model));
        }
        a.note_on_scoped(60, 100, 0);
        combined.note_on_scoped(60, 100, 0);
        for frame in 0..4_800 {
            if frame == 1_000 {
                b.note_on_scoped(67, 100, 16);
                combined.note_on_scoped(67, 100, 16);
            }
            let mut outputs = [(0.0, 0.0); 3];
            for (p, output) in [&mut a, &mut b, &mut combined]
                .into_iter()
                .zip(&mut outputs)
            {
                p.process_frame(&mut output.0, &mut output.1);
            }
            for channel in 0..2 {
                let sample = |i: usize| {
                    if channel == 0 {
                        outputs[i].0
                    } else {
                        outputs[i].1
                    }
                };
                assert!((sample(2) - sample(0) - sample(1)).abs() < 1.0e-6);
            }
        }
    }
}

#[test]
fn tuning() {
    for case in CASES {
        physical::tuning(case);
    }
}
#[test]
fn lifecycle() {
    for case in CASES {
        physical::lifecycle(case);
    }
}
#[test]
fn timbre() {
    for case in CASES {
        physical::timbre(case);
    }
}
#[test]
fn levels() {
    for case in CASES {
        physical::levels(case);
    }
}
#[test]
#[ignore = "release-mode full-polyphony performance measurement"]
fn full_polyphony_realtime_factor() {
    for case in CASES {
        physical::performance(case);
    }
}

#[test]
fn live_scopes_release_and_all_notes_off_are_independent() {
    use float_dsp::physical::PhysicalInstrument;
    let mut p = PhysicalInstrument::new("float.pluck", 48_000).unwrap();
    p.note_on_scoped(60, 127, 0);
    assert!(!p.has_live_notes());
    p.note_on_scoped(64, 127, 16);
    assert!(p.has_live_notes());
    p.control_change_scoped(123, 0, 0);
    assert!(p.has_live_notes());
    p.note_off_scoped(64, 16);
    assert!(p.has_live_notes());
    for _ in 0..9_000 {
        let (mut l, mut r) = (0.0, 0.0);
        p.process_frame(&mut l, &mut r);
    }
    assert!(!p.has_live_notes());
    p.note_on_scoped(64, 127, 31);
    p.control_change_scoped(120, 0, 31);
    assert!(!p.has_live_notes());
}

#[test]
fn all_notes_off_removes_only_its_own_body_history() {
    use float_dsp::physical::PhysicalInstrument;
    let mut a = PhysicalInstrument::new("float.pluck", 48_000).unwrap();
    let mut b = PhysicalInstrument::new("float.pluck", 48_000).unwrap();
    for p in [&mut a, &mut b] {
        p.note_on_scoped(64, 127, 16);
    }
    a.note_on_scoped(48, 127, 0);
    for _ in 0..8_000 {
        for p in [&mut a, &mut b] {
            let (mut l, mut r) = (0.0, 0.0);
            p.process_frame(&mut l, &mut r);
        }
    }
    a.control_change_scoped(123, 0, 0);
    for _ in 0..8_000 {
        let (mut al, mut ar, mut bl, mut br) = (0.0, 0.0, 0.0, 0.0);
        a.process_frame(&mut al, &mut ar);
        b.process_frame(&mut bl, &mut br);
        assert_eq!((al, ar), (bl, br));
    }
}

#[test]
fn releases_are_smooth_and_harp_rings() {
    use float_dsp::physical::PhysicalInstrument;
    for model in 0..4 {
        let mut p = PhysicalInstrument::new("float.pluck", 48_000).unwrap();
        p.set_parameter("model", model as f64);
        p.note_on_scoped(40, 127, 16);
        for _ in 0..4800 {
            let (mut l, mut r) = (0.0, 0.0);
            p.process_frame(&mut l, &mut r);
        }
        p.note_off_scoped(40, 16);
        let mut peak_after_two = 0.0_f32;
        let mut previous = 0.0_f32;
        let frames = if model == 3 { 15 * 48_000 + 1 } else { 9_000 };
        for i in 0..frames {
            let (mut l, mut r) = (0.0, 0.0);
            p.process_frame(&mut l, &mut r);
            if i > 2 * 48_000 {
                peak_after_two = peak_after_two.max(l.abs());
            }
            if i == if model == 3 { 15 * 48_000 - 1 } else { 8639 } {
                assert!(
                    previous.abs() < 0.0001 && l.abs() < 0.0001,
                    "model={model} previous={previous} l={l}"
                );
            }
            previous = l;
        }
        if model == 3 {
            assert!(peak_after_two > 0.0001, "harp={peak_after_two}");
        }
    }
}

#[test]
fn spectral_partial_measures_known_stretched_harmonics() {
    let rate = 48_000;
    let b = 0.0002_f64;
    let target = |n: usize| 220.0 * n as f64 * (1.0 + b * (n * n) as f64).sqrt();
    let samples: Vec<f32> = (0..rate)
        .map(|i| {
            (1..=6)
                .map(|n| {
                    (std::f64::consts::TAU * target(n) * f64::from(i) / f64::from(rate)).sin()
                        / n as f64
                })
                .sum::<f64>() as f32
        })
        .collect();
    for n in 1..=6 {
        let actual = physical::spectral_partial(&samples, rate, target(n));
        assert!((1200.0 * (actual / target(n)).log2()).abs() < 1.0);
    }
}
