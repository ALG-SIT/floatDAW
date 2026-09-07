//! Tempo-map conversion and command-history acceptance gates for task 0053.

use float_core::{
    Actor, AddTempoChange, ApplyContext, AudioClipContent, Batch, BeatTick, Clip, ClipContent,
    ClipExtent, ClipFades, ClipId, ClipPlacement, Command, CommandBus, CommandPolicy, Db,
    DeleteTempoChange, MediaAsset, MediaId, MediaStorageMode, MixerState, MoveTempoChange,
    PermissionLevel, Project, ProjectId, ProjectMeta, SampleTime, SetClipStretch, SetTempo,
    SetTempoChangeBpm, StretchMode, TempoChangeId, TempoMap, TimeSignature, Timestamp, Track,
    TrackId, TrackKind, TrackMixState,
};
use proptest::prelude::*;
use uuid::Uuid;

const QUARTER: i64 = float_core::TICKS_PER_QUARTER;

fn change_id(value: u128) -> TempoChangeId {
    TempoChangeId::from_uuid(Uuid::from_u128(value))
}

fn mapped(sample_rate: u32, first: f64, second: f64, boundary: i64) -> TempoMap {
    TempoMap::constant(sample_rate, first)
        .unwrap()
        .add_change(change_id(53), BeatTick::new(boundary).unwrap(), second)
        .unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn piecewise_conversion_is_monotonic_and_sample_roundtrips(
        first in 20.0_f64..400.0,
        second in 20.0_f64..400.0,
        boundary_beats in 1_i64..64,
        a in 0_i64..2_000_000,
        delta in 0_i64..2_000_000,
    ) {
        let map = mapped(48_000, first, second, boundary_beats * QUARTER);
        let left = SampleTime::new(a).unwrap();
        let right = SampleTime::new(a + delta).unwrap();
        let left_beat = map.sample_to_beat(left);
        let right_beat = map.sample_to_beat(right);
        prop_assert!(left_beat <= right_beat);
        prop_assert_eq!(map.beat_to_sample(left_beat), left);
        prop_assert_eq!(map.beat_to_sample(right_beat), right);
    }

    #[test]
    fn musical_roundtrip_is_within_one_sample_quantization(
        first in 20.0_f64..400.0,
        second in 20.0_f64..400.0,
        boundary_beats in 1_i64..64,
        tick in 0_i64..100_000_000,
    ) {
        let map = mapped(48_000, first, second, boundary_beats * QUARTER);
        let beat = BeatTick::new(tick).unwrap();
        let sample = map.beat_to_sample(beat);
        let recovered = map.sample_to_beat(sample);
        let neighbor_sample = map.beat_to_sample(recovered);
        prop_assert_eq!(neighbor_sample, sample);
    }
}

#[test]
fn tempo_change_boundary_is_sample_exact() {
    let map = mapped(48_000, 120.0, 60.0, 4 * QUARTER);
    let boundary = BeatTick::new(4 * QUARTER).unwrap();
    assert_eq!(
        map.beat_to_sample(boundary),
        SampleTime::new(96_000).unwrap()
    );
    assert_eq!(
        map.sample_to_beat(SampleTime::new(96_000).unwrap()),
        boundary
    );
    assert_eq!(
        map.beat_to_sample(BeatTick::new(5 * QUARTER).unwrap()),
        SampleTime::new(144_000).unwrap()
    );
}

#[test]
fn checked_in_ui_projection_fixture_matches_core_tempo_conversions() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../apps/desktop/src/fixtures/time_projection_contract.json"
    ))
    .unwrap();
    assert_eq!(fixture["ticks_per_quarter"].as_i64().unwrap(), QUARTER);
    let map = mapped(48_000, 120.0, 60.0, 4 * QUARTER);
    for case in fixture["tempo_cases"].as_array().unwrap() {
        let tick = BeatTick::new(case["tick"].as_i64().unwrap()).unwrap();
        let sample = SampleTime::new(case["sample"].as_i64().unwrap()).unwrap();
        assert_eq!(map.beat_to_sample(tick), sample);
        assert_eq!(map.sample_to_beat(sample), tick);
    }
}

fn project() -> Project {
    Project::new(
        ProjectMeta::new(
            2,
            ProjectId::from_uuid(Uuid::from_u128(1)),
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        Vec::new(),
        MixerState::default(),
        Vec::new(),
    )
    .unwrap()
}

fn policy() -> CommandPolicy {
    CommandPolicy::new(
        PermissionLevel::ExecuteDestructiveRequiresConfirm,
        true,
        true,
        Vec::new(),
        16,
    )
}

fn apply(bus: &mut CommandBus, command: Command, timestamp: i64, confirmed: bool) {
    let context = ApplyContext::execute(Actor::User, Timestamp::new(timestamp), policy())
        .with_confirmation(confirmed);
    bus.apply_batch(Batch::new("tempo-map acceptance", vec![command]), context)
        .unwrap();
}

#[test]
fn every_tempo_command_undoes_and_redoes_exactly() {
    let id = change_id(500);
    let commands = [
        Command::AddTempoChange(AddTempoChange {
            id,
            position: BeatTick::new(4 * QUARTER).unwrap(),
            bpm: 90.0,
        }),
        Command::MoveTempoChange(MoveTempoChange {
            id,
            position: BeatTick::new(8 * QUARTER).unwrap(),
        }),
        Command::SetTempoChangeBpm(SetTempoChangeBpm { id, bpm: 72.0 }),
        Command::DeleteTempoChange(DeleteTempoChange { id }),
    ];
    let mut bus = CommandBus::new(project());
    for (index, command) in commands.into_iter().enumerate() {
        let before = bus.project().clone();
        apply(&mut bus, command, index as i64 + 1, true);
        let after = bus.project().clone();
        bus.undo(&policy(), true).unwrap();
        assert_eq!(bus.project(), &before);
        bus.redo(&policy(), true).unwrap();
        assert_eq!(bus.project(), &after);
    }

    let before = bus.project().clone();
    apply(
        &mut bus,
        Command::SetTempo(SetTempo {
            bpm: 100.0,
            at: None,
        }),
        10,
        false,
    );
    assert_eq!(bus.project().meta().tempo_map().segments().len(), 1);
    bus.undo(&policy(), false).unwrap();
    assert_eq!(bus.project(), &before);
}

#[test]
fn legacy_set_tempo_only_updates_origin_and_reanchors_later_changes() {
    let id = change_id(600);
    let mut bus = CommandBus::new(project());
    apply(
        &mut bus,
        Command::AddTempoChange(AddTempoChange {
            id,
            position: BeatTick::new(4 * QUARTER).unwrap(),
            bpm: 90.0,
        }),
        1,
        false,
    );
    apply(
        &mut bus,
        Command::SetTempo(SetTempo {
            bpm: 60.0,
            at: None,
        }),
        2,
        false,
    );
    let segments = bus.project().meta().tempo_map().segments();
    assert_eq!(segments.len(), 2);
    assert_eq!(segments[1].id(), id);
    assert_eq!(
        segments[1].start_sample(),
        SampleTime::new(192_000).unwrap()
    );
}

#[test]
fn set_clip_stretch_undoes_and_redoes_clip_and_extent_exactly() {
    let media = MediaId::from_uuid(Uuid::from_u128(700));
    let clip_id = ClipId::from_uuid(Uuid::from_u128(701));
    let clip = Clip::new(
        clip_id,
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(48_000).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media, SampleTime::ZERO, 48_000, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let meta = project().meta().clone();
    let audio_project = Project::new(
        meta,
        vec![Track::with_clips(
            TrackId::from_uuid(Uuid::from_u128(702)),
            TrackKind::Audio,
            "stretch",
            vec![clip],
            TrackMixState::default(),
        )],
        MixerState::default(),
        vec![MediaAsset::new(
            media,
            None,
            "media/proxy/stretch.wav",
            "stretch-hash",
            MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap();
    let mut bus = CommandBus::new(audio_project);
    let before = bus.project().clone();
    apply(
        &mut bus,
        Command::SetClipStretch(SetClipStretch {
            clip_id,
            mode: StretchMode::rate(2.0).unwrap(),
            factor: 2.0,
        }),
        20,
        false,
    );
    let after = bus.project().clone();
    assert_eq!(
        after.clip(clip_id).unwrap().1.extent,
        ClipExtent::samples(96_000).unwrap()
    );
    bus.undo(&policy(), false).unwrap();
    assert_eq!(bus.project(), &before);
    bus.redo(&policy(), false).unwrap();
    assert_eq!(bus.project(), &after);
}
