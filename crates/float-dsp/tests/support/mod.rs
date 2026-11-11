pub mod physical;

use physical::{Case, EnvelopeCheck::Decay};

pub const CASES: &[Case] = &[
    Case {
        id: "float.epiano",
        model: 0,
        notes: &[28, 33, 48, 60, 72, 88, 100],
        envelope: &[
            (
                33,
                Decay {
                    min: 5.0,
                    max: 13.0,
                },
            ),
            (
                60,
                Decay {
                    min: 4.0,
                    max: 10.0,
                },
            ),
            (88, Decay { min: 2.0, max: 7.0 }),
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
            (33, Decay { min: 2.5, max: 7.0 }),
            (60, Decay { min: 2.0, max: 5.5 }),
            (88, Decay { min: 1.2, max: 4.0 }),
        ],
        early: (0.5, 1.0),
        late: (3.5, 4.0),
        silence_seconds: 0.7,
        polyphony: 32,
        budget: 0.30,
        partial_target: None,
    },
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
];
