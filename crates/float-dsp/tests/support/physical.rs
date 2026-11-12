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
                    if target <= 0.0 {
                        // The model has fewer distinct long-lived partials.
                        continue;
                    }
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
/// Ten-note voicings of the chord-peak sweep: (name, lowest note, intervals).
/// Clusters put ten adjacent semitones in one register. The spread voicings
/// are the reviewer's C major (36 43 48 52 55 60 64 67 72 76), stacked
/// fifths and octaves, whose partials coincide, and doubled octaves.
pub const CHORD_VOICINGS: [(&str, &[u8], [u8; 10]); 4] = [
    (
        "cluster",
        &[24, 36, 48, 60, 72, 84, 96],
        [0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
    ),
    (
        "major",
        &[24, 36, 48],
        [0, 7, 12, 16, 19, 24, 28, 31, 36, 40],
    ),
    (
        "fifths",
        &[24, 36, 48],
        [0, 7, 12, 19, 24, 31, 36, 43, 48, 55],
    ),
    ("octaves", &[24, 36], [0, 12, 24, 36, 48, 7, 19, 31, 43, 55]),
];
/// One rendered chord of the sweep.
#[derive(Debug, Clone)]
pub struct ChordPeak {
    pub voicing: &'static str,
    pub base: u8,
    pub rate: u32,
    /// Frames between successive note-ons; zero is a simultaneous chord.
    pub stagger: usize,
    pub velocity: u8,
    /// Notes of the voicing that were played, from its lowest.
    pub count: usize,
    pub peak: f32,
}
/// Peak of one ten-note velocity-127 chord with every loudness controller at
/// its maximum, as in `levels`.
pub fn chord_peak(
    case: &Case,
    rate: u32,
    notes: &[u8],
    stagger: usize,
    seconds: f64,
    velocity: u8,
) -> f32 {
    let mut p = instrument(case, rate);
    for parameter in p.registration().parameters {
        if parameter.id == "poly" {
            p.set_parameter("poly", parameter.max);
        }
        if parameter.id == "mono_legato" {
            p.set_parameter("mono_legato", 0.0);
        }
    }
    p.control_change_scoped(1, 127, 0);
    p.channel_pressure(127);
    let mut peak = 0.0_f32;
    let mut next = 0;
    for frame in 0..(f64::from(rate) * seconds) as usize {
        while next < notes.len() && frame >= next * stagger {
            p.note_on(notes[next], velocity);
            next += 1;
        }
        let (mut l, mut r) = (0.0, 0.0);
        p.process_frame(&mut l, &mut r);
        assert!(l.is_finite() && r.is_finite());
        peak = peak.max(l.abs()).max(r.abs());
    }
    peak
}
/// Renders every voicing of the sweep for one model: all four sample rates
/// for simultaneous chords, and at 48 kHz also a 7 ms strum, which moves every
/// note's phase against the others, velocities 100 and 64, and the lowest
/// four, six and eight notes of the voicing, simultaneous and strummed.
pub fn chord_peaks(case: &Case) -> Vec<ChordPeak> {
    let mut peaks = Vec::new();
    for (voicing, bases, intervals) in CHORD_VOICINGS {
        for &base in bases {
            let notes = intervals.map(|i| base + i);
            for (rate, stagger, seconds, velocity) in [
                (48_000, 0, 2.0, 127),
                (48_000, 336, 2.0, 127),
                (44_100, 0, 1.0, 127),
                (88_200, 0, 1.0, 127),
                (96_000, 0, 1.0, 127),
                (48_000, 0, 1.0, 100),
                (48_000, 0, 1.0, 64),
            ] {
                peaks.push(ChordPeak {
                    voicing,
                    base,
                    rate,
                    stagger,
                    velocity,
                    count: notes.len(),
                    peak: chord_peak(case, rate, &notes, stagger, seconds, velocity),
                });
            }
            // Fewer notes: a budget that only holds for ten notes lets the
            // first notes of a strum through at full level.
            for count in [4, 6, 8] {
                for stagger in [0, 336] {
                    peaks.push(ChordPeak {
                        voicing,
                        base,
                        rate: 48_000,
                        stagger,
                        velocity: 127,
                        count,
                        peak: chord_peak(case, 48_000, &notes[..count], stagger, 1.0, 127),
                    });
                }
            }
        }
    }
    peaks
}
/// Largest sample-to-sample change of either channel over `x[from..to]`,
/// including the change from `x[from - 1]` into `x[from]`.
fn largest_step(x: &[(f64, f64)], from: usize, to: usize) -> f64 {
    (from..to)
        .map(|i| (x[i].0 - x[i - 1].0).abs().max((x[i].1 - x[i - 1].1).abs()))
        .fold(0.0, f64::max)
}
/// Measurement of one voice steal; see [`steal_measurement`].
pub struct StealMeasurement {
    /// Output of the stolen voice alone on the last frame before the steal.
    pub stolen: (f64, f64),
    /// Largest sample-to-sample change of the stolen voice alone in the 10 ms
    /// (or one and a half periods, if longer) before the steal: what its own waveform does when nothing is wrong.
    pub usual: f64,
    /// The same from there to 50 ms after the steal: once the voice is gone,
    /// its removal moves the output as fast as the voice itself would have.
    pub usual_through: f64,
    /// Change, on the first frame after the steal, of everything the steal
    /// did to the voices that were already sounding.
    pub boundary: f64,
    /// Largest sample-to-sample change of the same signal over 50 ms.
    pub after: f64,
    /// Largest sample-to-sample change of the whole output across the steal
    /// frame, with nothing subtracted.
    pub raw_boundary: f64,
    /// Largest sample-to-sample change of the whole output in the 10 ms before.
    pub raw_usual: f64,
    /// Largest sample-to-sample change of the whole output over the 50 ms
    /// from the steal frame on.
    pub raw_after: f64,
    /// Energy of the whole output over the energy of the stolen voice alone,
    /// 20-50 ms after the steal. With every other voice and the new note at
    /// velocity 1 this is near zero only if the oldest voice really was taken.
    pub remaining: f64,
    /// Energy of (effect of the steal + stolen voice) over the energy of the
    /// stolen voice, 20-50 ms after the steal. Near zero only when the oldest
    /// voice really was taken and the model adds its voices linearly.
    pub closure: f64,
}
/// Fills every voice, the oldest one at velocity 127 and the rest at `others`,
/// then starts one more note at velocity `fresh_velocity` on the
/// frame after the oldest voice's own output reaches its positive (`crest`)
/// or negative extreme, where cutting it would step by its whole amplitude.
///
/// Four renders share every event up to the steal: `main` (all voices, then
/// the new note), `solo` (only the oldest voice), `pair` (the oldest voice,
/// then the new note in a free voice) and `twin` (all voices, no new note).
/// `pair - solo` is the new note's own attack (scaled by `k`, its chord-budget
/// gain in the full bank) and `twin` is what the old
/// voices would have done, so `main - k (pair - solo) - twin` is zero up to the
/// steal and afterwards holds only what the steal did to the old voices. In a
/// model that adds its voices that is the stolen voice's removal and nothing
/// else. That isolation needs voices that add linearly from per-note state;
/// for the other models, pass velocity 1 for `others` and `fresh_velocity` so
/// that the whole output is the stolen voice and little else, and judge the
/// `raw_*` fields. `inject` is added to `main` from the steal onwards and
/// exists to prove that the measurement sees a step.
pub fn steal_measurement(
    case: &Case,
    rate: u32,
    crest: bool,
    (others, fresh_velocity): (u8, u8),
    inject: f64,
) -> StealMeasurement {
    let oldest = case.notes[0];
    let fresh = case.notes[case.notes.len() / 2];
    let make = |full: bool| {
        let mut p = instrument(case, rate);
        for parameter in p.registration().parameters {
            if parameter.id == "poly" {
                p.set_parameter("poly", parameter.max);
            }
            if parameter.id == "mono_legato" {
                p.set_parameter("mono_legato", 0.0);
            }
        }
        p.note_on_scoped(oldest, 127, 0);
        // The oldest note starts one frame before the others in every render,
        // so that it has the chord budget to itself and the same gain in all
        // four.
        let (mut l, mut r) = (0.0, 0.0);
        p.process_frame(&mut l, &mut r);
        if !full && case.id == "float.winds" {
            // Winds seed each note's breath noise from the count of note-ons.
            // Notes that are released at once keep that count, and so the
            // new note's noise, equal to the full render's; their 250 ms of
            // release are over before the steal.
            for i in 1..case.polyphony {
                p.note_on_scoped(case.notes[i % case.notes.len()] + 1, 1, 0);
                p.note_off_scoped(case.notes[i % case.notes.len()] + 1, 0);
            }
        }
        if full {
            for i in 1..case.polyphony {
                let note = case.notes[i % case.notes.len()] + 1 + (i / case.notes.len()) as u8;
                p.note_on_scoped(note, others, 0);
            }
        }
        p
    };
    let run = |p: &mut PhysicalInstrument, frames: usize, out: &mut Vec<(f64, f64)>| {
        for _ in 0..frames {
            let (mut l, mut r) = (0.0, 0.0);
            p.process_frame(&mut l, &mut r);
            out.push((f64::from(l), f64::from(r)));
        }
    };
    let window = (rate / 100) as usize;
    let (lead, tail) = (25 * window, 5 * window);
    let hz = 440.0 * 2.0_f64.powf((f64::from(oldest) - 69.0) / 12.0);
    let period = (f64::from(rate) / hz).ceil() as usize + 1;
    // "Usual" covers at least a period and a half of the stolen voice.
    let usual = window.max(period * 3 / 2);
    let mut solo = Vec::new();
    run(&mut make(false), lead + period + tail, &mut solo);
    let at = (lead..lead + period)
        .max_by(|&a, &b| {
            let (a, b) = (solo[a - 1].0, solo[b - 1].0);
            if crest {
                a.total_cmp(&b)
            } else {
                b.total_cmp(&a)
            }
        })
        .unwrap();
    let mut outputs = [Vec::new(), Vec::new(), Vec::new()];
    for (i, out) in outputs.iter_mut().enumerate() {
        let mut p = make(i != 1);
        run(&mut p, at, out);
        if i != 2 {
            p.note_on_scoped(fresh, fresh_velocity, 0);
        }
        run(&mut p, tail, out);
    }
    let [mut main, pair, twin] = outputs;
    // The new note starts with the gain the chord budget leaves it, which is
    // smaller in `main` (full bank) than in `pair`. Its share `k` of the
    // `pair` attack is measured 20-50 ms after the steal, once the stolen
    // voice has gone: there `main - twin + solo` is the new note alone.
    let (mut cross, mut power) = (0.0, 0.0);
    for i in at + 2 * window..at + tail {
        for (m, t, s, q) in [
            (main[i].0, twin[i].0, solo[i].0, pair[i].0),
            (main[i].1, twin[i].1, solo[i].1, pair[i].1),
        ] {
            cross += (m - t + s) * (q - s);
            power += (q - s) * (q - s);
        }
    }
    let k = if power > 1.0e-12 {
        (cross / power).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let effect_at = |main: &[(f64, f64)], i: usize| {
        (
            main[i].0 - k * (pair[i].0 - solo[i].0) - twin[i].0,
            main[i].1 - k * (pair[i].1 - solo[i].1) - twin[i].1,
        )
    };
    // The isolation proofs describe the model, so they are taken before the
    // test step is injected.
    let (mut error, mut reference, mut remaining) = (0.0, 0.0, 0.0);
    for i in at + 2 * window..at + tail {
        let effect = effect_at(&main, i);
        remaining += main[i].0.powi(2) + main[i].1.powi(2);
        error += (effect.0 + solo[i].0).powi(2) + (effect.1 + solo[i].1).powi(2);
        reference += solo[i].0.powi(2) + solo[i].1.powi(2);
    }
    for frame in &mut main[at..] {
        frame.0 += inject;
        frame.1 += inject;
    }
    let effect: Vec<(f64, f64)> = (0..at + tail).map(|i| effect_at(&main, i)).collect();
    StealMeasurement {
        stolen: solo[at - 1],
        usual: largest_step(&solo, at - usual, at),
        usual_through: largest_step(&solo, at - usual, at + tail),
        boundary: largest_step(&effect, at, at + 1),
        after: largest_step(&effect, at, at + tail),
        raw_boundary: largest_step(&main, at, at + 1),
        raw_usual: largest_step(&main, at - usual, at),
        raw_after: largest_step(&main, at, at + tail),
        remaining: remaining / reference.max(1.0e-30),
        closure: error / reference.max(1.0e-30),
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
