pub mod physical;

use physical::{Case, EnvelopeCheck::Decay};

pub const CASES: &[Case] = &[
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
