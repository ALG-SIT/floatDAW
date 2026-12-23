//! Acceptance tests for every physical instrument model.
mod support;
use support::{CASES, physical};

/// Runs an independent check for every case on up to four threads. The next free
/// thread takes the next case, because rendering cost differs widely by model.
fn for_each_case(check: fn(&physical::Case)) {
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while let Some(case) =
                    CASES.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    check(case);
                }
            });
        }
    });
}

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
    for_each_case(physical::tuning);
}
/// Bar modes that are gone before the battery's 0.2-0.8 s tuning window:
/// `(model, note, ratio to the fundamental)`, checked on the first 0.15 s by
/// `early_bar_modes_are_present_and_in_tune`. Sources: marimba C4 9.942 and
/// vibraphone C4 10.002, Iowa MIS recordings recomputed in
/// reports/bounds-evidence/bounds-ref-results.txt; glockenspiel C6 6.21 and
/// 9.72, Iowa MIS bells (reports/mallets.md). Tolerance: 5 cents.
const EARLY_BAR_MODES: &[(usize, u8, f64)] = &[
    (0, 60, 9.942),
    (1, 60, 10.002),
    (2, 84, 6.21),
    (2, 84, 9.72),
];
/// The strike modes of a bar are gone before the 0.2-0.8 s window of `tuning`.
/// They are checked here on the first 0.15 s: within 5 cents of the measured
/// ratio, and present (more than 1 % of the fundamental's spectral line).
#[test]
fn early_bar_modes_are_present_and_in_tune() {
    let line = |x: &[f32], rate: u32, hz: f64| {
        let (mut re, mut im) = (0.0, 0.0);
        for (i, &v) in x.iter().enumerate() {
            let window = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / x.len() as f64).cos();
            let phase = std::f64::consts::TAU * hz * i as f64 / f64::from(rate);
            re += f64::from(v) * window * phase.cos();
            im += f64::from(v) * window * phase.sin();
        }
        re.hypot(im)
    };
    for &(model, note, ratio) in EARLY_BAR_MODES {
        for rate in [44_100, 48_000, 88_200, 96_000] {
            let x = physical::render("float.mallets", model, rate, note, 127, 0.15);
            let fundamental = 440.0 * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0);
            let target = fundamental * ratio;
            let actual = physical::spectral_partial(&x, rate, target);
            let cents = 1200.0 * (actual / target).log2();
            let presence = line(&x, rate, actual) / line(&x, rate, fundamental);
            eprintln!(
                "early-mode model={model} note={note} ratio={ratio} rate={rate} cents={cents:.3} presence={presence:.4}"
            );
            assert!(
                cents.abs() < 5.0,
                "model={model} ratio={ratio} cents={cents}"
            );
            assert!(
                presence > 0.01,
                "model={model} ratio={ratio} presence={presence}"
            );
        }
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
    for_each_case(physical::timbre);
}
#[test]
fn levels() {
    for case in CASES {
        physical::levels(case);
    }
}
/// Ten-note velocity-127 chords stay inside full scale in every register and
/// voicing, not only in the 48..57 cluster of `levels`.
/// Source of the limit: the family brief (a ten-note ff chord must not clip);
/// 1.0 is full scale. Tolerance: none.
#[test]
fn ten_note_chords_stay_inside_full_scale() {
    let results: Vec<Vec<physical::ChordPeak>> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..4)
            .map(|worker| {
                scope.spawn(move || {
                    CASES
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| i % 4 == worker)
                        .map(|(i, case)| (i, physical::chord_peaks(case)))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut all: Vec<_> = workers
            .into_iter()
            .flat_map(|w| w.join().unwrap())
            .collect();
        all.sort_by_key(|(i, _)| *i);
        all.into_iter().map(|(_, peaks)| peaks).collect()
    });
    let mut faults = Vec::new();
    for (case, peaks) in CASES.iter().zip(&results) {
        let worst = peaks
            .iter()
            .max_by(|a, b| a.peak.total_cmp(&b.peak))
            .unwrap();
        eprintln!(
            "chord {} model={} worst={:.6} at {} base={} rate={} stagger={} velocity={} notes={}",
            case.id,
            case.model,
            worst.peak,
            worst.voicing,
            worst.base,
            worst.rate,
            worst.stagger,
            worst.velocity,
            worst.count
        );
        for chord in peaks {
            eprintln!(
                "chord-row {} model={} {} base={} rate={} stagger={} velocity={} notes={} peak={:.6}",
                case.id,
                case.model,
                chord.voicing,
                chord.base,
                chord.rate,
                chord.stagger,
                chord.velocity,
                chord.count,
                chord.peak
            );
            if chord.peak > 1.0 {
                faults.push(format!("{} model={} {chord:?}", case.id, case.model));
            }
        }
    }
    assert!(
        faults.is_empty(),
        "{} chords above full scale:\n{}",
        faults.len(),
        faults.join("\n")
    );
}
/// Families whose voices add linearly from independent per-note state, so
/// that the steal's effect on the old voices can be isolated exactly.
const ADDITIVE: [&str; 3] = ["float.piano", "float.pluck", "float.mallets"];
/// Velocities of (the other voices, the new note) for the two steal scenes.
const STEAL_QUIET: (u8, u8) = (1, 1);
const STEAL_LOUD: (u8, u8) = (64, 127);
/// Limits for one steal. Source: the waveform before the steal moves by
/// `usual` per sample; the steal may not move the output faster than that.
/// Tolerance: 25 % for the slope the voice would have had on the next sample,
/// plus 2 % of the stolen voice's amplitude for the first sample of a fade
/// (a 2 ms exponential fade at 44.1 kHz moves 1.13 %).
fn steal_faults(
    case: &physical::Case,
    quiet: &physical::StealMeasurement,
    loud: &physical::StealMeasurement,
) -> Vec<String> {
    let mut faults = Vec::new();
    let mut check = |name: &str, m: &physical::StealMeasurement, value: f64, usual: f64| {
        let amplitude = m.stolen.0.abs().max(m.stolen.1.abs());
        let limit = 1.25 * usual + 0.02 * amplitude;
        if value > limit {
            faults.push(format!("{name}={value:.5} limit={limit:.5}"));
        }
        if amplitude < 0.02 {
            faults.push(format!("stolen voice too quiet to judge: {amplitude:.5}"));
        }
    };
    // Under load, the whole output across the steal frame.
    check("loud.raw_boundary", loud, loud.raw_boundary, loud.raw_usual);
    // The steal's effect on the old voices, isolated by subtraction. It is
    // only that if the effect is the oldest voice's removal: `closure`.
    let limit = if ADDITIVE.contains(&case.id) {
        1.0e-3
    } else {
        0.2
    };
    let decomposed = loud.closure <= limit;
    if decomposed {
        check("loud.boundary", loud, loud.boundary, loud.usual);
        check("loud.after", loud, loud.after, loud.usual_through);
    }
    // Every other voice and the new note at velocity 1. Where that leaves the
    // stolen voice and little else (`remaining`, -7 dB), the whole output is
    // judged across the steal frame and for 50 ms.
    let alone = quiet.remaining <= 0.2;
    if alone {
        check(
            "quiet.raw_boundary",
            quiet,
            quiet.raw_boundary,
            quiet.raw_usual,
        );
        check("quiet.raw_after", quiet, quiet.raw_after, quiet.raw_usual);
    }
    // One of the two must have shown that the oldest voice was taken.
    if !(decomposed || alone && !ADDITIVE.contains(&case.id)) {
        faults.push(format!(
            "steal not isolated: loud.closure={:.1e} quiet.remaining={:.1e}",
            loud.closure, quiet.remaining
        ));
    }
    faults
}
#[test]
fn a_stolen_voice_does_not_step_at_the_steal_boundary() {
    let mut failures = Vec::new();
    for case in CASES {
        for rate in [44_100, 48_000, 96_000] {
            for crest in [true, false] {
                let quiet = physical::steal_measurement(case, rate, crest, STEAL_QUIET, 0.0);
                let loud = physical::steal_measurement(case, rate, crest, STEAL_LOUD, 0.0);
                let faults = steal_faults(case, &quiet, &loud);
                eprintln!(
                    "steal {} model={} rate={rate} crest={crest} quiet: stolen={:.4} usual={:.5} boundary={:.5} after={:.5} | loud: stolen={:.4} raw_usual={:.5} raw_boundary={:.5} usual={:.5} boundary={:.5} after={:.5} closure={:.1e} remaining={:.1e} {}",
                    case.id,
                    case.model,
                    quiet.stolen.0,
                    quiet.raw_usual,
                    quiet.raw_boundary,
                    quiet.raw_after,
                    loud.stolen.0,
                    loud.raw_usual,
                    loud.raw_boundary,
                    loud.usual,
                    loud.boundary,
                    loud.after,
                    loud.closure,
                    quiet.remaining,
                    if faults.is_empty() { "ok" } else { "FAULT" }
                );
                if !faults.is_empty() {
                    failures.push(format!(
                        "{} model={} rate={rate} crest={crest}: {}",
                        case.id,
                        case.model,
                        faults.join(", ")
                    ));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
/// The steal measurement must see a step: 0.20 added to the output from the
/// steal frame onwards (the size the review injected) is a fault in every
/// model in the loud scene alone, and in the quiet scene alone wherever that
/// scene is judged.
#[test]
fn the_steal_measurement_detects_an_injected_step() {
    for case in CASES {
        for crest in [true, false] {
            let clean = |scene| physical::steal_measurement(case, 48_000, crest, scene, 0.0);
            let stepped = |scene| physical::steal_measurement(case, 48_000, crest, scene, 0.20);
            let loud = steal_faults(case, &clean(STEAL_QUIET), &stepped(STEAL_LOUD));
            assert!(
                !loud.is_empty(),
                "{} model={} crest={crest}",
                case.id,
                case.model
            );
            // The quiet scene is judged only where it leaves the stolen voice alone.
            if clean(STEAL_QUIET).remaining <= 0.2 {
                let quiet = steal_faults(case, &stepped(STEAL_QUIET), &clean(STEAL_LOUD));
                assert!(
                    !quiet.is_empty(),
                    "{} model={} crest={crest}",
                    case.id,
                    case.model
                );
            }
        }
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
