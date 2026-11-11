//! Reusable physical instrument acceptance battery. Construct one `Case` per model.
#![allow(dead_code)]
use float_dsp::physical::PhysicalInstrument;

pub fn render(id: &str, model: usize, rate: u32, note: u8, velocity: u8, seconds: f64) -> Vec<f32> {
    let mut p = PhysicalInstrument::new(id, rate).unwrap();
    p.set_parameter("model", model as f64);
    p.note_on(note, velocity);
    (0..(f64::from(rate) * seconds) as usize)
        .map(|_| {
            let (mut l, mut r) = (0.0, 0.0);
            p.process_frame(&mut l, &mut r);
            l
        })
        .collect()
}
pub fn frequency(samples: &[f32], rate: u32, expected: f64) -> f64 {
    let min = (f64::from(rate) / expected / 1.15) as usize;
    let max = (f64::from(rate) / expected / 0.85) as usize;
    let scores: Vec<f64> = (min..=max)
        .map(|lag| {
            let (cross, aa, bb) = samples[lag..].iter().zip(samples).fold(
                (0.0, 0.0, 0.0),
                |(cross, aa, bb), (a, b)| {
                    let (a, b) = (f64::from(*a), f64::from(*b));
                    (cross + a * b, aa + a * a, bb + b * b)
                },
            );
            cross / (aa * bb).sqrt()
        })
        .collect();
    let i = scores
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .unwrap()
        .0;
    let frac = if i > 0 && i + 1 < scores.len() {
        let (a, b, c) = (scores[i - 1], scores[i], scores[i + 1]);
        0.5 * (a - c) / (a - 2.0 * b + c)
    } else {
        0.0
    };
    f64::from(rate) / (min as f64 + i as f64 + frac)
}
/// Measures a partial near its expected frequency using a Hann-windowed spectral search.
pub fn spectral_partial(samples: &[f32], rate: u32, target: f64) -> f64 {
    let magnitude = |hz: f64| {
        let step = std::f64::consts::TAU * hz / f64::from(rate);
        let (mut re, mut im) = (0.0, 0.0);
        for (i, &v) in samples.iter().enumerate() {
            let window =
                0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / samples.len() as f64).cos();
            let phase = step * i as f64;
            re += f64::from(v) * window * phase.cos();
            im += f64::from(v) * window * phase.sin();
        }
        re.hypot(im)
    };
    // A Hann spectrum has many sidelobes: ternary search over the entire
    // +/-2% interval is not unimodal for high, inharmonic partials. Locate
    // the main lobe on a half-bin grid before refining its position.
    let step = f64::from(rate) / samples.len() as f64 * 0.5;
    let first = target * 0.98;
    let bins = ((target * 0.04) / step).ceil() as usize;
    let best = (0..=bins)
        .map(|i| first + i as f64 * step)
        .max_by(|a, b| magnitude(*a).total_cmp(&magnitude(*b)))
        .unwrap();
    let (mut lo, mut hi) = (best - step, best + step);
    for _ in 0..24 {
        let a = lo + (hi - lo) / 3.0;
        let b = hi - (hi - lo) / 3.0;
        if magnitude(a) < magnitude(b) {
            lo = a;
        } else {
            hi = b;
        }
    }
    (lo + hi) / 2.0
}
/// Signal envelope criterion for each register.
#[derive(Clone, Copy)]
pub enum EnvelopeCheck {
    /// Estimated T60 lies within the supplied seconds.
    Decay { min: f64, max: f64 },
    /// Late RMS / early RMS lies within the supplied ratio.
    Sustain { min: f64, max: f64 },
}

/// Per-model acceptance parameters; windows are seconds and MIDI notes.
#[derive(Clone, Copy)]
pub struct Case {
    pub id: &'static str,
    pub model: usize,
    pub notes: &'static [u8],
    /// Each register has its own measured T60 limits in seconds.
    pub envelope: &'static [(u8, EnvelopeCheck)],
    pub early: (f64, f64),
    pub late: (f64, f64),
    pub silence_seconds: f64,
    pub polyphony: usize,
    pub budget: f64,
    /// Optional expected partial frequency callback, including inharmonic stretch.
    pub partial_target: Option<fn(u8, usize) -> f64>,
}
fn instrument(case: &Case, rate: u32) -> PhysicalInstrument {
    let mut p = PhysicalInstrument::new(case.id, rate).unwrap();
    assert!(p.set_parameter("model", case.model as f64));
    p
}
/// Verifies deterministic output, finite stereo levels and pitch at four rates.
pub fn tuning(case: &Case) {
    for rate in [44_100, 48_000, 88_200, 96_000] {
        for &note in case.notes {
            let a = render(case.id, case.model, rate, note, 100, 0.8);
            let b = render(case.id, case.model, rate, note, 100, 0.8);
            assert_eq!(a, b);
            assert!(a.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
            let target = 440.0 * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0);
            if let Some(target_partial) = case.partial_target {
                for partial in 1..=6 {
                    let target = target_partial(note, partial);
                    let actual = spectral_partial(&a[(rate / 5) as usize..], rate, target);
                    let cents = 1200.0 * (actual / target).log2();
                    eprintln!(
                        "{} model={} rate={rate} note={note} partial={partial} cents={cents:.4}",
                        case.id, case.model
                    );
                    assert!(cents.abs() < 5.0);
                }
                // The first partial already verifies the stretched fundamental.
                // Inharmonic strings need not satisfy an equal-tempered
                // autocorrelation-period test in addition to those partials.
                continue;
            }
            let actual = frequency(&a[(rate / 5) as usize..], rate, target);
            let cents = 1200.0 * (actual / target).log2();
            eprintln!(
                "{} model={} rate={rate} note={note} hz={actual:.3} cents={cents:.2}",
                case.id, case.model
            );
            assert!(cents.abs() < 5.0, "note={note} cents={cents}");
        }
    }
}
/// Checks scoped sustain, release-to-silence, and reset while a voice is sounding.
pub fn lifecycle(case: &Case) {
    let mut p = instrument(case, 48_000);
    p.note_on_scoped(60, 100, 0);
    p.note_on_scoped(60, 100, 16);
    p.control_change_scoped(64, 127, 16);
    p.note_off_scoped(60, 0);
    p.note_off_scoped(60, 16);
    for _ in 0..48_000 {
        let (mut l, mut r) = (0.0, 0.0);
        p.process_frame(&mut l, &mut r);
    }
    assert!(p.has_live_notes(), "sustain must retain a voice");
    p.control_change_scoped(64, 0, 16);
    for _ in 0..(48_000.0 * case.silence_seconds) as usize {
        let (mut l, mut r) = (0.0, 0.0);
        p.process_frame(&mut l, &mut r);
    }
    assert!(!p.has_live_notes());
    for _ in 0..1000 {
        let (mut l, mut r) = (0.0, 0.0);
        p.process_frame(&mut l, &mut r);
        assert_eq!((l, r), (0.0, 0.0));
    }
    p.note_on_scoped(60, 127, 16);
    let mut peak = 0.0_f32;
    for _ in 0..4800 {
        let (mut l, mut r) = (0.0, 0.0);
        p.process_frame(&mut l, &mut r);
        peak = peak.max(l.abs()).max(r.abs());
    }
    assert!(p.has_live_notes() && peak > 0.0);
    p.reset();
    assert!(!p.has_live_notes());
    for _ in 0..1000 {
        let (mut l, mut r) = (0.0, 0.0);
        p.process_frame(&mut l, &mut r);
        assert_eq!((l, r), (0.0, 0.0));
    }
}

fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
}
pub fn centroid(x: &[f32], rate: f64) -> f64 {
    let mut weighted = 0.0;
    let mut total = 0.0;
    // The window duration determines bin spacing, not an arbitrary 4 kHz
    // cutoff: treble fundamentals can have their next partial above that band.
    for bin in 1..=x.len() / 2 {
        let angle = -std::f64::consts::TAU * bin as f64 / x.len() as f64;
        let (step_i, step_r) = angle.sin_cos();
        let (mut re, mut im, mut cr, mut ci) = (0.0, 0.0, 1.0, 0.0);
        for (i, v) in x.iter().enumerate() {
            let window = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / x.len() as f64).cos();
            let value = f64::from(*v) * window;
            re += value * cr;
            im += value * ci;
            (cr, ci) = (cr * step_r - ci * step_i, cr * step_i + ci * step_r);
        }
        let magnitude = re.hypot(im);
        total += magnitude;
        weighted += magnitude * bin as f64 * rate / x.len() as f64;
    }
    weighted / total
}
#[test]
fn centroid_includes_treble_harmonics_above_four_khz() {
    let rate = 48_000.0;
    let samples: Vec<f32> = (0..4800)
        .map(|i| {
            let phase = std::f64::consts::TAU * f64::from(i) / rate;
            ((4000.0 * phase).sin() + (8000.0 * phase).sin()) as f32
        })
        .collect();
    assert!((centroid(&samples, rate) - 6000.0).abs() < 10.0);
}

/// Measures velocity brightness and per-register T60 from rendered audio.
pub fn timbre(case: &Case) {
    for rate in [44_100, 48_000, 88_200, 96_000] {
        for note in case.notes.iter().copied().chain(
            case.envelope
                .iter()
                .map(|(note, _)| *note)
                .filter(|note| !case.notes.contains(note)),
        ) {
            let check = case
                .envelope
                .iter()
                .find(|(n, _)| *n == note)
                .map(|(_, check)| *check);
            let mut previous = 0.0;
            for velocity in [20, 60, 100, 127] {
                let x = render(case.id, case.model, rate, note, velocity, case.late.1);
                let c = centroid(
                    &x[(rate as f64 * 0.05) as usize..(rate as f64 * 0.15) as usize],
                    f64::from(rate),
                );
                let slice = |range: (f64, f64)| {
                    &x[(range.0 * f64::from(rate)) as usize..(range.1 * f64::from(rate)) as usize]
                };
                let early = rms(slice(case.early));
                let late = rms(slice(case.late));
                let interval = (case.late.0 + case.late.1 - case.early.0 - case.early.1) / 2.0;
                let t60 = -60.0 * interval / (20.0 * (late / early).log10());
                eprintln!(
                    "{} model={} rate={rate} note={note} velocity={velocity} centroid={c:.1} t60={t60:.2}",
                    case.id, case.model
                );
                assert!(
                    c > previous,
                    "rate={rate} note={note} velocity={velocity} centroid {c} <= {previous}"
                );
                previous = c;
                match check {
                    None => {}
                    Some(EnvelopeCheck::Decay { min, max }) => {
                        // Finite RMS windows include beating between detuned polarisations.
                        assert!(
                            (min..max).contains(&t60),
                            "rate={rate} note={note} t60={t60}"
                        );
                    }
                    Some(EnvelopeCheck::Sustain { min, max }) => assert!(
                        (min..max).contains(&(late / early)),
                        "note={note} ratio={}",
                        late / early
                    ),
                }
            }
        }
    }
}
/// Checks both stereo channels for full-velocity single-note and chord peaks.
pub fn levels(case: &Case) {
    for (count, max_controllers) in [(1, false), (1, true), (10, true)] {
        let mut p = instrument(case, 48_000);
        if count == 10 {
            for parameter in p.registration().parameters {
                if parameter.id == "poly" {
                    p.set_parameter("poly", parameter.max);
                }
                if parameter.id == "mono_legato" {
                    p.set_parameter("mono_legato", 0.0);
                }
            }
        }
        if max_controllers {
            p.control_change_scoped(1, 127, 0);
            p.channel_pressure(127);
        }
        for note in 48..48 + count {
            p.note_on(note, 127);
        }
        let mut peak = [0.0_f32; 2];
        for _ in 0..48_000 {
            let (mut l, mut r) = (0.0, 0.0);
            p.process_frame(&mut l, &mut r);
            for (i, v) in [l, r].into_iter().enumerate() {
                assert!(v.is_finite() && v.abs() <= 1.0);
                peak[i] = peak[i].max(v.abs());
            }
        }
        eprintln!(
            "{} model={} rate=48000 notes={count} max_controllers={max_controllers} peaks={peak:?}",
            case.id, case.model
        );
        for v in peak {
            assert!(v > 0.0);
            if count == 1 {
                assert!((0.125..=0.502).contains(&v), "peak={v}");
                if !max_controllers && !matches!(case.id, "float.strings" | "float.mallets") {
                    assert!(
                        (-13.5..=-10.5).contains(&(20.0 * peak[0].max(peak[1]).log10())),
                        "default single peak={peak:?}"
                    );
                }
            }
        }
    }
}
/// Times full polyphony while every note remains held and producing audio.
pub fn performance(case: &Case) {
    let mut p = instrument(case, 48_000);
    // Metadata declares maximum polyphony; mono defaults must be explicitly disabled.
    for parameter in p.registration().parameters {
        match parameter.id {
            "poly" => {
                assert_eq!(parameter.max as usize, case.polyphony);
                assert!(p.set_parameter("poly", parameter.max));
            }
            "mono_legato" => {
                assert!(p.set_parameter("mono_legato", 0.0));
            }
            _ => {}
        }
    }
    assert_eq!(p.registration().polyphony, case.polyphony);
    for n in 0..case.polyphony {
        p.note_on_scoped(48 + n as u8, 127, 16);
    }
    let start = std::time::Instant::now();
    let mut energy = 0.0_f64;
    for _ in 0..96_000 {
        let (mut l, mut r) = (0.0, 0.0);
        p.process_frame(&mut l, &mut r);
        energy += f64::from(l).abs() + f64::from(r).abs();
        std::hint::black_box((l, r));
    }
    let factor = start.elapsed().as_secs_f64() / 2.0;
    eprintln!(
        "{} model={} rate=48000 voices={} realtime_factor={factor:.4} energy={energy:.4}",
        case.id, case.model, case.polyphony
    );
    assert!(p.has_live_notes() && energy > 0.0 && factor <= case.budget);
}
/// Runs event and audio paths under the caller's calibrated global allocator.
pub fn realtime(case: &Case) {
    let mut p = instrument(case, 48_000);
    assert_no_alloc::assert_no_alloc(|| {
        p.set_parameter("model", case.model as f64);
        p.note_on_scoped(60, 127, 0);
        p.pitch_bend(9000);
        p.set_pitch_bend_range(3);
        p.channel_pressure(100);
        p.control_change_scoped(1, 100, 0);
        p.control_change_scoped(64, 127, 0);
        p.note_off_scoped(60, 0);
        p.control_change_scoped(64, 0, 0);
        for _ in 0..1024 {
            let (mut l, mut r) = (0.0, 0.0);
            p.process_frame(&mut l, &mut r);
        }
        p.reset();
    });
}
