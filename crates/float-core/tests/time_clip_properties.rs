//! Property and boundary tests for the Phase 0 time and clip acceptance criteria.

use float_core::{
    AudioClipContent, BeatTick, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement,
    Db, DurationValue, Fade, FadeCurve, MediaId, MidiClipContent, Note, SampleTime, StretchMode,
    TempoMap, TimeBase, set_clip_timebase,
};
use proptest::prelude::*;
use uuid::Uuid;

const PROPERTY_CASES: u32 = 256;

fn clip_id(value: u128) -> ClipId {
    ClipId::from_uuid(Uuid::from_u128(value))
}

fn media_id(value: u128) -> MediaId {
    MediaId::from_uuid(Uuid::from_u128(value))
}

fn audio_clip_at(sample: i64) -> Clip {
    Clip::new(
        clip_id(1),
        ClipPlacement::Absolute {
            start: SampleTime::new(sample).unwrap(),
        },
        ClipExtent::samples(48_000).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media_id(2), SampleTime::ZERO, 96_000, StretchMode::None)
                .unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap()
}

fn arb_beat() -> impl Strategy<Value = BeatTick> {
    (0..=20_000_000i64).prop_map(|value| BeatTick::new(value).unwrap())
}

fn arb_sample() -> impl Strategy<Value = SampleTime> {
    (0..=20_000_000i64).prop_map(|value| SampleTime::new(value).unwrap())
}

fn arb_placement() -> impl Strategy<Value = ClipPlacement> {
    prop_oneof![
        arb_beat().prop_map(|start| ClipPlacement::Musical { start }),
        arb_sample().prop_map(|start| ClipPlacement::Absolute { start }),
    ]
}

fn arb_extent() -> impl Strategy<Value = ClipExtent> {
    prop_oneof![
        arb_beat().prop_map(|len| ClipExtent::Musical { len }),
        (0..=2_000_000i64).prop_map(|len| ClipExtent::Samples { len }),
    ]
}

fn arb_duration() -> impl Strategy<Value = DurationValue> {
    prop_oneof![
        arb_beat().prop_map(DurationValue::Musical),
        (0..=100_000i64).prop_map(DurationValue::Samples),
    ]
}

fn arb_fade() -> impl Strategy<Value = Fade> {
    (
        arb_duration(),
        prop_oneof![Just(FadeCurve::Linear), Just(FadeCurve::EqualPower)],
    )
        .prop_map(|(len, curve)| Fade::new(len, curve).unwrap())
}

fn arb_fades() -> impl Strategy<Value = ClipFades> {
    (prop::option::of(arb_fade()), prop::option::of(arb_fade()))
        .prop_map(|(fade_in, fade_out)| ClipFades { fade_in, fade_out })
}

fn arb_stretch() -> impl Strategy<Value = StretchMode> {
    prop_oneof![
        Just(StretchMode::None),
        (0.25f64..=4.0).prop_map(|rate| StretchMode::rate(rate).unwrap()),
        Just(StretchMode::FitMusicalLength),
    ]
}

fn arb_content() -> impl Strategy<Value = ClipContent> {
    let audio = (any::<u128>(), arb_sample(), 0..=2_000_000i64, arb_stretch()).prop_map(
        |(id, source_start, source_len, stretch)| {
            ClipContent::Audio(
                AudioClipContent::new(media_id(id), source_start, source_len, stretch).unwrap(),
            )
        },
    );

    let note = (arb_beat(), arb_beat(), 0..=127u8, 0..=127u8, 0..=15u8).prop_map(
        |(start, len, key, velocity, channel)| Note {
            start,
            len,
            key,
            velocity,
            channel,
        },
    );
    let midi = (prop::collection::vec(note, 0..8), arb_beat(), arb_beat()).prop_map(
        |(notes, local_start, local_len)| {
            ClipContent::Midi(MidiClipContent {
                notes,
                events: Vec::new(),
                local_start,
                local_len,
            })
        },
    );

    prop_oneof![audio, midi]
}

fn arb_clip() -> impl Strategy<Value = Clip> {
    (
        any::<u128>(),
        arb_placement(),
        arb_extent(),
        arb_content(),
        arb_fades(),
        -90.0f64..=24.0,
    )
        .prop_map(|(id, placement, extent, content, fades, gain)| {
            Clip::new(
                clip_id(id),
                placement,
                extent,
                content,
                fades,
                Db::new(gain).unwrap(),
            )
            .unwrap()
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(PROPERTY_CASES))]

    #[test]
    fn audio_clip_start_accepts_any_sample_position(sample in 0..=i64::MAX) {
        let map = TempoMap::constant(48_000, 120.0).unwrap();
        let clip = audio_clip_at(sample);

        prop_assert_eq!(
            clip.placement.resolve_to_sample(&map),
            SampleTime::new(sample).unwrap()
        );
    }

    #[test]
    fn absolute_placement_is_unchanged_by_tempo(
        sample in 0..=20_000_000i64,
        first_bpm in 20.0f64..=400.0,
        second_bpm in 20.0f64..=400.0,
    ) {
        let clip = audio_clip_at(sample);
        let first_map = TempoMap::constant(48_000, first_bpm).unwrap();
        let second_map = TempoMap::constant(48_000, second_bpm).unwrap();

        prop_assert_eq!(
            clip.placement.resolve_to_sample(&first_map),
            clip.placement.resolve_to_sample(&second_map)
        );
    }

    #[test]
    fn musical_audio_start_tracks_tempo_but_sample_extent_does_not(
        start in 960_000..=15_360_000i64,
        extent in 0..=2_000_000i64,
        first_bpm in 20u16..=400,
        second_bpm in 20u16..=400,
    ) {
        prop_assume!(first_bpm != second_bpm);
        let first_map = TempoMap::constant(48_000, f64::from(first_bpm)).unwrap();
        let second_map = TempoMap::constant(48_000, f64::from(second_bpm)).unwrap();
        let placement = ClipPlacement::Musical {
            start: BeatTick::new(start).unwrap(),
        };
        let extent_value = ClipExtent::samples(extent).unwrap();
        let clip = Clip::new(
            clip_id(3),
            placement,
            extent_value,
            ClipContent::Audio(
                AudioClipContent::new(
                    media_id(4),
                    SampleTime::ZERO,
                    extent,
                    StretchMode::None,
                )
                .unwrap(),
            ),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap();

        let first_sample = clip.placement.resolve_to_sample(&first_map);
        let second_sample = clip.placement.resolve_to_sample(&second_map);
        prop_assert_ne!(first_sample, second_sample);
        prop_assert_eq!(clip.extent, extent_value);
        prop_assert_eq!(
            clip.content,
            ClipContent::Audio(
                AudioClipContent::new(
                    media_id(4),
                    SampleTime::ZERO,
                    extent,
                    StretchMode::None,
                )
                .unwrap()
            )
        );
    }

    #[test]
    fn one_thousand_sample_nudges_have_zero_accumulated_error(start in 0..=20_000_000i64) {
        let original = SampleTime::new(start).unwrap();
        let mut placement = ClipPlacement::Absolute { start: original };
        for _ in 0..1_000 {
            placement.nudge_samples(1).unwrap();
        }
        for _ in 0..1_000 {
            placement.nudge_samples(-1).unwrap();
        }

        prop_assert_eq!(placement, ClipPlacement::Absolute { start: original });
    }

    #[test]
    fn musical_to_absolute_preserves_resolved_sample(
        beat in 0..=20_000_000i64,
        bpm in 0.5f64..=400.0,
    ) {
        let map = TempoMap::constant(48_000, bpm).unwrap();
        let mut clip = audio_clip_at(0);
        clip.placement = ClipPlacement::Musical {
            start: BeatTick::new(beat).unwrap(),
        };
        let before = clip.placement.resolve_to_sample(&map);

        let diff = set_clip_timebase(&mut clip, TimeBase::AbsoluteSample, &map);

        prop_assert_eq!(clip.placement.resolve_to_sample(&map), before);
        prop_assert_eq!(diff.old_placement.resolve_to_sample(&map), before);
        prop_assert_eq!(diff.new_placement.resolve_to_sample(&map), before);
        prop_assert_eq!(diff.quantize_error_samples, 0);
    }

    #[test]
    fn absolute_to_musical_reports_exact_sample_residual(
        sample in 0..=20_000_000i64,
        bpm in 0.5f64..=400.0,
    ) {
        let map = TempoMap::constant(48_000, bpm).unwrap();
        let original = SampleTime::new(sample).unwrap();
        let mut clip = audio_clip_at(sample);

        let diff = set_clip_timebase(&mut clip, TimeBase::Musical, &map);
        let quantized = diff.new_placement.resolve_to_sample(&map).get();

        prop_assert_eq!(
            quantized + diff.quantize_error_samples,
            original.get()
        );
        prop_assert_eq!(diff.quantize_error_samples, original.get() - quantized);
    }

    #[test]
    fn clip_serde_roundtrip_preserves_all_model_domains(clip in arb_clip()) {
        let encoded = serde_json::to_string(&clip).unwrap();
        let decoded: Clip = serde_json::from_str(&encoded).unwrap();

        prop_assert_eq!(decoded, clip);
    }

    #[test]
    fn negative_timeline_values_cannot_be_constructed(value in i64::MIN..=-1i64) {
        prop_assert!(BeatTick::new(value).is_err());
        prop_assert!(SampleTime::new(value).is_err());
    }
}

#[test]
fn placement_serde_uses_enum_tag_without_a_timebase_field() {
    let placement = ClipPlacement::Absolute {
        start: SampleTime::new(42).unwrap(),
    };
    let value = serde_json::to_value(placement).unwrap();

    assert_eq!(value["type"], "absolute");
    assert_eq!(value["start"], 42);
    assert!(value.get("timebase").is_none());
}

#[test]
fn absolute_to_musical_can_report_a_nonzero_quantization_residual() {
    let map = TempoMap::constant(48_000, 1.5).unwrap();
    let mut clip = audio_clip_at(1);

    let diff = set_clip_timebase(&mut clip, TimeBase::Musical, &map);

    assert_eq!(diff.new_placement.resolve_to_sample(&map).get(), 2);
    assert_eq!(diff.quantize_error_samples, -1);
    assert_eq!(
        diff.new_placement.resolve_to_sample(&map).get() + diff.quantize_error_samples,
        1
    );
}

#[test]
fn timeline_and_source_durations_are_independent() {
    let content = AudioClipContent::new(
        media_id(9),
        SampleTime::new(17).unwrap(),
        96_000,
        StretchMode::None,
    )
    .unwrap();
    let clip = Clip::new(
        clip_id(10),
        ClipPlacement::Absolute {
            start: SampleTime::new(23).unwrap(),
        },
        ClipExtent::samples(48_000).unwrap(),
        ClipContent::Audio(content),
        ClipFades {
            fade_in: Some(Fade::new(DurationValue::Samples(1), FadeCurve::Linear).unwrap()),
            fade_out: None,
        },
        Db::UNITY,
    )
    .unwrap();

    assert_eq!(clip.extent, ClipExtent::Samples { len: 48_000 });
    let ClipContent::Audio(audio) = clip.content else {
        panic!("expected audio content");
    };
    assert_eq!(audio.source_start.get(), 17);
    assert_eq!(audio.source_len, 96_000);
}
