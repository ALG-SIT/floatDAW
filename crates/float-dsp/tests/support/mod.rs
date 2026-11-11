pub mod physical;

use physical::{
    Case,
    EnvelopeCheck::{Decay, Sustain},
};

/// Stiff-string closed form `f_n = n f0 sqrt(1 + B n^2)` (Fletcher 1964) with
/// the inharmonicity B written out per test note, so that a change of the
/// model's own B is caught instead of followed.
fn stiff_partial(note: u8, n: usize, table: &[(u8, f64)]) -> f64 {
    let b = table
        .iter()
        .find(|entry| entry.0 == note)
        .expect("a reference B for every piano test note")
        .1;
    let n = n as f64;
    440.0 * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0) * n * (1.0 + b * n * n).sqrt()
}
/// Source: B fitted to the Iowa MIS Steinway recordings `Piano.ff.*.aiff` and
/// `Piano.mf.*.aiff` (tools/piano/out/ref_fit2.txt), mean of the two dynamics:
/// A0 2.7e-4 (ff only), C2 1.2/1.3e-4, C3 1.2/1.2e-4, C4 3.1/3.5e-4,
/// C5 1.1/1.0e-3, C6 2.8/2.5e-3, C7 mf 1.0e-2 (the ff fit, 1.5e-2, is not
/// used: it breaks the trend of its neighbours).
/// Tolerance: the battery's 5 cents on each of six partials.
fn piano_partial(note: u8, n: usize) -> f64 {
    const B: [(u8, f64); 7] = [
        (21, 2.7e-4),
        (36, 1.25e-4),
        (48, 1.2e-4),
        (60, 3.3e-4),
        (72, 1.05e-3),
        (84, 2.65e-3),
        (96, 1.0e-2),
    ];
    stiff_partial(note, n, &B)
}
/// INSUFFICIENT BASIS: no upright was recorded. These are the grand's
/// reference values times an assumed stiffness factor (2.2 at A0 falling
/// linearly to 1.15 at C3 and above). The numbers are written out so that the
/// test does not follow the model, but they are an assumption, not a
/// measurement. Tolerance: 5 cents on each of six partials.
fn upright_partial(note: u8, n: usize) -> f64 {
    const B: [(u8, f64); 7] = [
        (21, 5.94e-4),
        (36, 2.0208e-4),
        (48, 1.38e-4),
        (60, 3.795e-4),
        (72, 1.2075e-3),
        (84, 3.0475e-3),
        (96, 1.15e-2),
    ];
    stiff_partial(note, n, &B)
}
/// Equal-tempered frequency of `note` times the `n`-th of `ratios`; zero once
/// the list is exhausted, which ends the battery's partial check for the note.
fn bar_partial(note: u8, n: usize, ratios: &[f64]) -> f64 {
    ratios.get(n - 1).map_or(0.0, |ratio| {
        440.0 * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0) * ratio
    })
}

// Decay bounds reviewed in reports/bounds-review.md are set from the reference
// value by one of three stated tolerances:
//   SAME     a complete-window two-window RMS T60 (or, for the bars, the
//            fundamental's fitted T60) of the same note or its neighbour a
//            semitone away: 0.8 x smallest .. 1.25 x largest reference value.
//   NEAREST  the same quantity from the nearest recorded note two to eight
//            semitones away: 0.67 x smallest .. 1.5 x largest.
//   EARLY    only an early fundamental fit exists, because the recording ends
//            before the late window: 0.5 x .. 2 x the fitted T60.

pub const CASES: &[Case] = &[
    Case {
        id: "float.piano",
        model: 0,
        notes: &[21, 36, 48, 60, 72, 84, 96],
        envelope: &[
            (
                21,
                Decay {
                    min: 10.0,
                    max: 40.0,
                },
            ),
            (
                60,
                Decay {
                    min: 4.0,
                    max: 18.0,
                },
            ),
            (96, Decay { min: 1.0, max: 7.0 }),
        ],
        early: (0.5, 1.0),
        late: (3.5, 4.0),
        silence_seconds: 2.0,
        polyphony: 48,
        budget: 0.50,
        partial_target: Some(piano_partial),
    },
    Case {
        id: "float.piano",
        model: 1,
        notes: &[21, 36, 48, 60, 72, 84, 96],
        envelope: &[
            (
                21,
                Decay {
                    min: 8.0,
                    max: 32.0,
                },
            ),
            (
                60,
                Decay {
                    min: 3.0,
                    max: 15.0,
                },
            ),
            (96, Decay { min: 0.8, max: 6.0 }),
        ],
        early: (0.5, 1.0),
        late: (3.5, 4.0),
        silence_seconds: 2.0,
        polyphony: 48,
        budget: 0.50,
        partial_target: Some(upright_partial),
    },
    // Pluck decay bounds follow the reference recordings measured with the
    // same RMS windows (tools/pluck/meas.py): nylon E2 7.3 s, E3 5.3 s, E4 4.4 s;
    // steel E2 10-11 s, E3 7.0 s, E4 6.4 s; electric bass 10-29 s over E1-C5;
    // harp 32 s at E1, 13.8 s at C3, 9.8 s at B3, 5.1 s at C5, 4.4 s at B5.
    // The first-generation bounds (2-4.5 s everywhere) described the old model.
    // The top envelope notes are nylon E5 and harp C6: above them the measured
    // fundamentals decay in about a second (nylon E5 1.9 s, harp B6 1.1 s), so
    // nothing is left in the 3.5-4 s window the battery compares against.
    Case {
        id: "float.pluck",
        model: 0,
        notes: &[40, 52, 64, 76, 88],
        envelope: &[
            (
                40,
                Decay {
                    min: 5.0,
                    max: 10.0,
                },
            ),
            // NEAREST. Source: FreePats Spanish guitar 064_mf, RMS T60 4.35 s
            // (tools/pluck/out_ref.txt). The same-note recording (060, 2.398 s long)
            // ends inside the late window and gives no complete-window value.
            (60, Decay { min: 2.9, max: 6.5 }),
            // EARLY. Source: FreePats Spanish guitar 076_mf, early fundamental fit
            // 1.88 s; the recording is 1.318 s long.
            (
                76,
                Decay {
                    min: 0.94,
                    max: 3.76,
                },
            ),
        ],
        early: (0.5, 1.0),
        late: (3.5, 4.0),
        silence_seconds: 1.0,
        polyphony: 16,
        budget: 0.30,
        partial_target: None,
    },
    Case {
        id: "float.pluck",
        model: 1,
        notes: &[40, 52, 64, 76, 88],
        envelope: &[
            (
                40,
                Decay {
                    min: 7.0,
                    max: 14.0,
                },
            ),
            // NEAREST. Source: FreePats FSS steel guitar 064, RMS T60 6.41 s. The
            // same-note ff recording (3.567 s) ends inside the late window.
            (60, Decay { min: 4.3, max: 9.6 }),
            // EARLY. Source: FreePats FSS steel guitar 083, early fundamental fit
            // 2.4 s. No recording of MIDI 88.
            (88, Decay { min: 1.2, max: 4.8 }),
        ],
        early: (0.5, 1.0),
        late: (3.5, 4.0),
        silence_seconds: 1.0,
        polyphony: 16,
        budget: 0.30,
        partial_target: None,
    },
    Case {
        id: "float.pluck",
        model: 2,
        notes: &[28, 40, 52, 64, 76],
        envelope: &[
            // NEAREST. Source: bass reference MIDI 35, RMS T60 19.15 / 23.44 / 26.84 s
            // (ff / mf / pp, tools/pluck/meas.py). No recording of MIDI 28.
            (
                28,
                Decay {
                    min: 12.8,
                    max: 40.3,
                },
            ),
            // SAME. Source: bass reference MIDI 52, RMS T60 14.68 / 16.05 / 23.41 s
            // (ff / mf / pp).
            (
                52,
                Decay {
                    min: 11.7,
                    max: 29.3,
                },
            ),
            // NEAREST. Source: bass reference MIDI 72, RMS T60 8.72-10.17 s. No
            // recording of MIDI 76.
            (
                76,
                Decay {
                    min: 5.84,
                    max: 15.3,
                },
            ),
        ],
        early: (0.5, 1.0),
        late: (3.5, 4.0),
        silence_seconds: 1.0,
        polyphony: 16,
        budget: 0.30,
        partial_target: None,
    },
    Case {
        id: "float.pluck",
        model: 3,
        notes: &[24, 36, 48, 60, 72, 84, 96],
        envelope: &[
            // NEAREST. Source: harp reference MIDI 28, RMS T60 31.88 s. No recording
            // of MIDI 24.
            (
                24,
                Decay {
                    min: 21.4,
                    max: 47.8,
                },
            ),
            (
                60,
                Decay {
                    min: 5.5,
                    max: 12.0,
                },
            ),
            // SAME. Source: harp reference MIDI 83 (mf), RMS T60 4.35 s.
            (
                84,
                Decay {
                    min: 3.48,
                    max: 5.44,
                },
            ),
        ],
        early: (0.5, 1.0),
        late: (3.5, 4.0),
        silence_seconds: 15.1,
        polyphony: 16,
        budget: 0.30,
        partial_target: None,
    },
    Case {
        id: "float.epiano",
        model: 0,
        notes: &[28, 33, 48, 60, 72, 88, 100],
        envelope: &[
            (
                33,
                Decay {
                    min: 20.0,
                    max: 50.0,
                },
            ),
            (
                60,
                Decay {
                    min: 12.0,
                    max: 26.0,
                },
            ),
            // NEAREST. Source: jRhodes3d MIDI 86, RMS T60 8.10-8.97 s. The MIDI 91
            // recordings are shorter than 4 s.
            (
                88,
                Decay {
                    min: 5.43,
                    max: 13.5,
                },
            ),
        ],
        early: (0.5, 1.0),
        late: (3.5, 4.0),
        silence_seconds: 0.7,
        polyphony: 32,
        budget: 0.30,
        partial_target: None,
    },
    Case {
        id: "float.epiano",
        model: 1,
        notes: &[33, 48, 60, 72, 88, 96],
        envelope: &[
            (
                33,
                Decay {
                    min: 18.0,
                    max: 45.0,
                },
            ),
            // INSUFFICIENT BASIS, unchanged: the neighbouring EP200 recordings (ab3,
            // db4) last 1.0-3.2 s, so no reference value exists for the 3.5-4 s
            // window. The bound extrapolates the low-register fit and only guards
            // against drift of the model.
            (
                60,
                Decay {
                    min: 5.5,
                    max: 12.0,
                },
            ),
            // INSUFFICIENT BASIS, unchanged: the neighbouring EP200 recordings (db6,
            // ab6) last 0.83-1.24 s; no reference value for this window.
            (88, Decay { min: 2.0, max: 4.5 }),
        ],
        early: (0.5, 1.0),
        late: (3.5, 4.0),
        silence_seconds: 0.7,
        polyphony: 32,
        budget: 0.30,
        partial_target: None,
    },
    Case {
        id: "float.strings",
        model: 0,
        notes: &[55, 67, 79, 91, 100],
        envelope: &[
            (55, Sustain { min: 0.8, max: 1.2 }),
            (79, Sustain { min: 0.8, max: 1.2 }),
            (100, Sustain { min: 0.8, max: 1.2 }),
        ],
        early: (0.5, 1.0),
        late: (2.0, 2.5),
        silence_seconds: 1.0,
        polyphony: 8,
        budget: 0.30,
        partial_target: None,
    },
    Case {
        id: "float.strings",
        model: 1,
        notes: &[48, 60, 72, 84, 88],
        envelope: &[
            (48, Sustain { min: 0.8, max: 1.2 }),
            (72, Sustain { min: 0.8, max: 1.2 }),
            (88, Sustain { min: 0.8, max: 1.2 }),
        ],
        early: (0.5, 1.0),
        late: (2.0, 2.5),
        silence_seconds: 1.0,
        polyphony: 8,
        budget: 0.30,
        partial_target: None,
    },
    Case {
        id: "float.strings",
        model: 2,
        notes: &[36, 48, 60, 72, 84],
        envelope: &[
            (36, Sustain { min: 0.8, max: 1.2 }),
            (60, Sustain { min: 0.8, max: 1.2 }),
            (84, Sustain { min: 0.8, max: 1.2 }),
        ],
        early: (0.5, 1.0),
        late: (2.0, 2.5),
        silence_seconds: 1.0,
        polyphony: 8,
        budget: 0.30,
        partial_target: None,
    },
    Case {
        id: "float.strings",
        model: 3,
        notes: &[28, 40, 52, 64, 67],
        envelope: &[
            (28, Sustain { min: 0.8, max: 1.2 }),
            (52, Sustain { min: 0.8, max: 1.2 }),
            (67, Sustain { min: 0.8, max: 1.2 }),
        ],
        early: (0.5, 1.0),
        late: (2.0, 2.5),
        silence_seconds: 1.0,
        polyphony: 8,
        budget: 0.30,
        partial_target: None,
    },
    Case {
        id: "float.winds",
        model: 0,
        notes: &[60, 72, 84, 96],
        envelope: &[
            (60, physical::EnvelopeCheck::Sustain { min: 0.8, max: 1.2 }),
            (79, physical::EnvelopeCheck::Sustain { min: 0.8, max: 1.2 }),
            (96, physical::EnvelopeCheck::Sustain { min: 0.8, max: 1.2 }),
        ],
        early: (0.5, 1.0),
        late: (1.5, 2.0),
        silence_seconds: 0.5,
        polyphony: 4,
        budget: 0.30,
        partial_target: None,
    },
    Case {
        id: "float.winds",
        model: 1,
        notes: &[50, 62, 74, 86, 94],
        envelope: &[
            (50, physical::EnvelopeCheck::Sustain { min: 0.8, max: 1.2 }),
            (72, physical::EnvelopeCheck::Sustain { min: 0.8, max: 1.2 }),
            (94, physical::EnvelopeCheck::Sustain { min: 0.8, max: 1.2 }),
        ],
        early: (0.5, 1.0),
        late: (1.5, 2.0),
        silence_seconds: 0.5,
        polyphony: 4,
        budget: 0.30,
        partial_target: None,
    },
    Case {
        id: "float.winds",
        model: 2,
        notes: &[49, 61, 73, 85, 88],
        envelope: &[
            (49, physical::EnvelopeCheck::Sustain { min: 0.8, max: 1.2 }),
            (69, physical::EnvelopeCheck::Sustain { min: 0.8, max: 1.2 }),
            (88, physical::EnvelopeCheck::Sustain { min: 0.8, max: 1.2 }),
        ],
        early: (0.5, 1.0),
        late: (1.5, 2.0),
        silence_seconds: 0.5,
        polyphony: 4,
        budget: 0.30,
        partial_target: None,
    },
    Case {
        id: "float.brass",
        model: 0,
        notes: &[54, 60, 67, 74, 82],
        envelope: &[
            (54, physical::EnvelopeCheck::Sustain { min: 0.9, max: 1.1 }),
            (67, physical::EnvelopeCheck::Sustain { min: 0.9, max: 1.1 }),
            (82, physical::EnvelopeCheck::Sustain { min: 0.9, max: 1.1 }),
        ],
        early: (0.5, 0.7),
        late: (1.0, 1.2),
        silence_seconds: 0.6,
        polyphony: 4,
        budget: 0.30,
        partial_target: None,
    },
    Case {
        id: "float.brass",
        model: 1,
        notes: &[40, 48, 55, 62, 70],
        envelope: &[
            (40, physical::EnvelopeCheck::Sustain { min: 0.9, max: 1.1 }),
            (55, physical::EnvelopeCheck::Sustain { min: 0.9, max: 1.1 }),
            (70, physical::EnvelopeCheck::Sustain { min: 0.9, max: 1.1 }),
        ],
        early: (0.5, 0.7),
        late: (1.0, 1.2),
        silence_seconds: 0.6,
        polyphony: 4,
        budget: 0.30,
        partial_target: None,
    },
    Case {
        id: "float.brass",
        model: 2,
        notes: &[35, 43, 53, 65, 77],
        envelope: &[
            (35, physical::EnvelopeCheck::Sustain { min: 0.9, max: 1.1 }),
            (53, physical::EnvelopeCheck::Sustain { min: 0.9, max: 1.1 }),
            (77, physical::EnvelopeCheck::Sustain { min: 0.9, max: 1.1 }),
        ],
        early: (0.5, 0.7),
        late: (1.0, 1.2),
        silence_seconds: 0.6,
        polyphony: 4,
        budget: 0.30,
        partial_target: None,
    },
    Case {
        id: "float.mallets",
        model: 0,
        notes: &[48, 60, 72],
        // Fundamental T60 fitted on the Iowa MIS marimba (yarn, ff): 3.28 s at C3,
        // 1.35 s at C4, 0.98 s at C5, so the windows sit inside the first 0.7 s.
        // A rosewood bar rings far less than the 2-5 s the first model assumed.
        envelope: &[
            (48, Decay { min: 2.5, max: 4.3 }),
            (60, Decay { min: 1.0, max: 1.8 }),
            (
                72,
                Decay {
                    min: 0.75,
                    max: 1.3,
                },
            ),
        ],
        early: (0.1, 0.3),
        late: (0.5, 0.7),
        silence_seconds: 15.0,
        polyphony: 24,
        budget: 0.30,
        // Above the fundamental only the torsional mode near 3f and the tuned
        // 4f flexural mode outlast the first 0.2 s on every test note.
        // The strike mode near 10 f is checked by EARLY_BAR_MODES.
        // Source: Iowa MIS marimba C4, 2.996 and 3.992 (bounds-evidence).
        partial_target: Some(|note, n| bar_partial(note, n, &[1.0, 3.0, 4.0])),
    },
    Case {
        id: "float.mallets",
        model: 1,
        notes: &[48, 60, 72],
        // Fundamental T60 fitted on the Iowa MIS vibraphone (pedal down, ff):
        // 19.3 s at C4, 15.4 s at C5, 17.2 s at C6. C3 could not be fitted and is
        // extrapolated to 22 s.
        envelope: &[
            // SAME. Source: Iowa MIS vibraphone C3, RMS T60 27.553 s over these
            // windows (reports/bounds-evidence/bounds-ref-results.txt). The
            // fundamental fit failed on this note.
            (
                48,
                Decay {
                    min: 22.0,
                    max: 34.4,
                },
            ),
            (
                60,
                Decay {
                    min: 14.5,
                    max: 25.0,
                },
            ),
            (
                72,
                Decay {
                    min: 11.5,
                    max: 20.0,
                },
            ),
        ],
        early: (0.5, 1.0),
        late: (2.5, 3.0),
        silence_seconds: 1.1,
        polyphony: 24,
        budget: 0.30,
        // The fourth and fifth flexural modes are gone within 0.2 s.
        // Source: Iowa MIS vibraphone C4, 4.000 and 10.002 (bounds-evidence).
        partial_target: Some(|note, n| bar_partial(note, n, &[1.0, 4.0, 10.0])),
    },
    Case {
        id: "float.mallets",
        model: 2,
        notes: &[79, 91, 103],
        // Notes cover the instrument's real range (G5-C8). Fundamental T60 fitted
        // on the Iowa MIS bells: 9.3 s at C6, 3.1 s at B7.
        envelope: &[
            // SAME. Source: Iowa MIS bells G5, fitted fundamental T60 7.934 s. The
            // recordings' RMS T60 is not used for the bells: it runs past the fitted
            // segment and includes beating (G6: 84.6 s).
            (
                79,
                Decay {
                    min: 6.35,
                    max: 9.92,
                },
            ),
            // SAME. Source: Iowa MIS bells G6, fitted fundamental T60 16.818 s
            // (recomputed 16.978 s).
            (
                91,
                Decay {
                    min: 13.4,
                    max: 21.0,
                },
            ),
            // SAME. Source: Iowa MIS bells G7, fitted fundamental T60 3.334 s.
            (
                103,
                Decay {
                    min: 2.67,
                    max: 4.17,
                },
            ),
        ],
        early: (0.5, 1.0),
        late: (2.5, 3.0),
        silence_seconds: 29.0,
        polyphony: 24,
        budget: 0.30,
        // Second partial measured on the Iowa MIS bells at the test notes
        // themselves: G5 3.202, G6 3.008, G7 2.879
        // (reports/bounds-evidence/bounds_extra.py). Tolerance: 5 cents. The
        // strike modes are checked by EARLY_BAR_MODES.
        partial_target: Some(|note, n| {
            let second = match note {
                79 => 3.202,
                91 => 3.008,
                _ => 2.879,
            };
            bar_partial(note, n, &[1.0, second])
        }),
    },
    Case {
        id: "float.mallets",
        model: 3,
        notes: &[48, 60, 72],
        envelope: &[
            (
                48,
                Decay {
                    min: 9.0,
                    max: 20.0,
                },
            ),
            (
                60,
                Decay {
                    min: 9.0,
                    max: 20.0,
                },
            ),
            (
                72,
                // Dominant fourth flexural mode: 14 s / 1.42, shortened
                // by the high register. An orchestral chime still rings >7 s.
                Decay {
                    min: 7.0,
                    max: 13.0,
                },
            ),
        ],
        early: (0.5, 1.0),
        late: (2.5, 3.0),
        silence_seconds: 57.0,
        polyphony: 24,
        budget: 0.30,
        // Ratios measured on the VSCO-2 CE chimes (C4: 1.222, 2.006, 2.965, 4.088
        // against a strike note one octave below mode four).
        // INSUFFICIENT BASIS for the two lowest modes: 0.2239 and 0.617 are
        // thin-tube theory values scaled to mode four; the recordings do not
        // resolve them.
        partial_target: Some(|note, n| {
            440.0
                * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0)
                * [0.2239, 0.617, 1.22, 2.0, 2.97, 4.09][n - 1]
        }),
    },
    Case {
        id: "float.mallets",
        model: 4,
        notes: &[36, 48, 59],
        envelope: &[
            (36, Decay { min: 1.8, max: 5.0 }),
            (48, Decay { min: 1.8, max: 5.0 }),
            (59, Decay { min: 1.8, max: 5.0 }),
        ],
        early: (0.5, 1.0),
        late: (2.5, 3.0),
        silence_seconds: 13.0,
        polyphony: 24,
        budget: 0.30,
        // Source: kalimba recording at C4, 1.9999 f (soundbox) and 6.4115 f
        // (bounds-evidence); the ideal clamped bar would give 6.267 f. Only
        // C4 was recorded. Tolerance: 5 cents.
        partial_target: Some(|note, n| bar_partial(note, n, &[1.0, 2.0, 6.4115])),
    },
];
