pub mod physical;

use physical::{Case, EnvelopeCheck::Decay};

pub const CASES: &[Case] = &[
    Case {
        id: "float.pluck",
        model: 0,
        notes: &[40, 52, 64, 76, 88],
        envelope: &[
            (
                40,
                Decay {
                    min: 2.00,
                    max: 4.55,
                },
            ),
            (
                60,
                Decay {
                    min: 1.84,
                    max: 4.16,
                },
            ),
            (
                88,
                Decay {
                    min: 1.44,
                    max: 4.16,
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
                    min: 2.72,
                    max: 5.72,
                },
            ),
            (
                60,
                Decay {
                    min: 2.40,
                    max: 5.20,
                },
            ),
            (
                88,
                Decay {
                    min: 2.1,
                    max: 5.59,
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
        model: 2,
        notes: &[28, 40, 52, 64, 76],
        envelope: &[
            (
                28,
                Decay {
                    min: 2.00,
                    max: 4.29,
                },
            ),
            (
                52,
                Decay {
                    min: 2.08,
                    max: 4.55,
                },
            ),
            (
                76,
                Decay {
                    min: 1.84,
                    max: 4.29,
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
            (24, Decay { min: 5.0, max: 8.0 }),
            (
                60,
                Decay {
                    min: 4.40,
                    max: 9.36,
                },
            ),
            (96, Decay { min: 2.3, max: 9.5 }),
        ],
        early: (0.5, 1.0),
        late: (3.5, 4.0),
        silence_seconds: 15.1,
        polyphony: 16,
        budget: 0.30,
        partial_target: None,
    },
    Case {
        id: "float.mallets",
        model: 0,
        notes: &[48, 60, 72],
        envelope: &[
            (48, Decay { min: 2.0, max: 5.0 }),
            (60, Decay { min: 2.0, max: 5.0 }),
            (72, Decay { min: 2.0, max: 5.0 }),
        ],
        early: (0.5, 1.0),
        late: (2.5, 3.0),
        silence_seconds: 15.0,
        polyphony: 24,
        budget: 0.30,
        partial_target: Some(|note, n| {
            440.0
                * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0)
                * [1.0, 4.0, 10.0, 18.0, 28.0, 40.0][n - 1]
        }),
    },
    Case {
        id: "float.mallets",
        model: 1,
        notes: &[48, 60, 72],
        envelope: &[
            (
                48,
                Decay {
                    min: 6.0,
                    max: 13.0,
                },
            ),
            (
                60,
                Decay {
                    min: 6.0,
                    max: 13.0,
                },
            ),
            (
                72,
                Decay {
                    min: 6.0,
                    max: 13.0,
                },
            ),
        ],
        early: (0.5, 1.0),
        late: (2.5, 3.0),
        silence_seconds: 1.1,
        polyphony: 24,
        budget: 0.30,
        partial_target: Some(|note, n| {
            440.0
                * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0)
                * [1.0, 4.0, 10.0, 18.0, 28.0, 40.0][n - 1]
        }),
    },
    Case {
        id: "float.mallets",
        model: 2,
        notes: &[60, 72, 84],
        envelope: &[
            (
                60,
                Decay {
                    min: 4.0,
                    max: 10.0,
                },
            ),
            (
                72,
                Decay {
                    min: 4.0,
                    max: 10.0,
                },
            ),
            (
                84,
                Decay {
                    min: 4.0,
                    max: 10.0,
                },
            ),
        ],
        early: (0.5, 1.0),
        late: (2.5, 3.0),
        silence_seconds: 29.0,
        polyphony: 24,
        budget: 0.30,
        partial_target: Some(|note, n| {
            440.0
                * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0)
                * [1.0, 2.76, 5.4, 8.93, 13.34, 18.64][n - 1]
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
        partial_target: Some(|note, n| {
            440.0
                * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0)
                * [
                    2.0 / 8.933,
                    5.512 / 8.933,
                    10.808 / 8.933,
                    2.0,
                    26.70 / 8.933,
                    37.30 / 8.933,
                ][n - 1]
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
        partial_target: Some(|note, n| {
            440.0
                * 2.0_f64.powf((f64::from(note) - 69.0) / 12.0)
                * [1.0, 6.267, 17.55, 34.39, 56.84, 84.91][n - 1]
        }),
    },
];
