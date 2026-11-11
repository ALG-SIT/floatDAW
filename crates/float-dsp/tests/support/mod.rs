pub mod physical;

use physical::{
    Case,
    EnvelopeCheck::{Decay, Sustain},
};

fn piano_partial(note: u8, n: usize) -> f64 {
    float_dsp::physical::piano::partial_frequency(note, n, false)
}
fn upright_partial(note: u8, n: usize) -> f64 {
    float_dsp::physical::piano::partial_frequency(note, n, true)
}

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
            (60, Decay { min: 2.5, max: 6.5 }),
            (76, Decay { min: 0.8, max: 3.5 }),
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
            (60, Decay { min: 4.0, max: 9.0 }),
            (88, Decay { min: 1.5, max: 5.0 }),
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
            (
                28,
                Decay {
                    min: 12.0,
                    max: 30.0,
                },
            ),
            (
                52,
                Decay {
                    min: 9.0,
                    max: 20.0,
                },
            ),
            (
                76,
                Decay {
                    min: 3.0,
                    max: 14.0,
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
            (
                24,
                Decay {
                    min: 20.0,
                    max: 45.0,
                },
            ),
            (
                60,
                Decay {
                    min: 5.5,
                    max: 12.0,
                },
            ),
            (84, Decay { min: 1.2, max: 4.5 }),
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
            (88, Decay { min: 4.5, max: 9.0 }),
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
            (
                60,
                Decay {
                    min: 5.5,
                    max: 12.0,
                },
            ),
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
        partial_target: Some(|note, n| {
            440.0
                * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0)
                * [1.0, 3.0, 4.0, 1.0, 3.0, 4.0][n - 1]
        }),
    },
    Case {
        id: "float.mallets",
        model: 1,
        notes: &[48, 60, 72],
        // Fundamental T60 fitted on the Iowa MIS vibraphone (pedal down, ff):
        // 19.3 s at C4, 15.4 s at C5, 17.2 s at C6. C3 could not be fitted and is
        // extrapolated to 22 s.
        envelope: &[
            (
                48,
                Decay {
                    min: 15.0,
                    max: 30.0,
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
        partial_target: Some(|note, n| {
            440.0
                * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0)
                * [1.0, 4.0, 10.0, 1.0, 4.0, 10.0][n - 1]
        }),
    },
    Case {
        id: "float.mallets",
        model: 2,
        notes: &[79, 91, 103],
        // Notes cover the instrument's real range (G5-C8). Fundamental T60 fitted
        // on the Iowa MIS bells: 9.3 s at C6, 3.1 s at B7.
        envelope: &[
            (
                79,
                Decay {
                    min: 7.5,
                    max: 14.0,
                },
            ),
            (91, Decay { min: 5.3, max: 9.5 }),
            (103, Decay { min: 3.0, max: 5.3 }),
        ],
        early: (0.5, 1.0),
        late: (2.5, 3.0),
        silence_seconds: 29.0,
        polyphony: 24,
        budget: 0.30,
        // Measured second partial: 3.13 f at C6 falling to 2.86 f at B7 (thick
        // bars), not the thin-bar 2.76 f. Higher modes die within 0.2 s.
        partial_target: Some(|note, n| {
            let second = 3.13 - 0.27 * ((f64::from(note) - 84.0) / 23.0).clamp(0.0, 1.0);
            440.0
                * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0)
                * [1.0, second, 1.0, second, 1.0, second][n - 1]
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
        // Ratios measured on the VSCO-2 CE chimes (C4: 2.01, 2.97, 4.09 against
        // a strike note one octave below mode four).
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
        // The clamped-bar overtones above 6.267 f die within 0.2 s; 2 f is the
        // soundbox partial measured on the kalimba recording.
        partial_target: Some(|note, n| {
            440.0
                * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0)
                * [1.0, 2.0, 6.267, 1.0, 2.0, 6.267][n - 1]
        }),
    },
];
