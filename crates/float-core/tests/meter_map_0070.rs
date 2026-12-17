//! Meter-map model and command-history acceptance gates for task 0070.

use float_core::{
    Actor, AddMeterChange, ApplyContext, Batch, BeatTick, Command, CommandBus, CommandPolicy,
    DeleteMeterChange, MeterChangeId, MeterMap, MixerState, MoveMeterChange, PermissionLevel,
    Project, ProjectId, ProjectMeta, SampleTime, SetMeterChangeValue, SetTimeSignature, TempoMap,
    TimeSignature, Timestamp,
};
use uuid::Uuid;

const QUARTER: i64 = float_core::TICKS_PER_QUARTER;

fn meter_id(value: u128) -> MeterChangeId {
    MeterChangeId::from_uuid(Uuid::from_u128(value))
}

#[test]
fn grouped_meter_command_is_validated_and_restored_by_undo() {
    let mut bus = CommandBus::new(project());
    let command = |groups: &[u8]| -> Command {
        serde_json::from_value(serde_json::json!({
            "kind": "set_meter_change_value",
            "payload": { "id": meter_id(0), "numerator": 7, "denominator": 8, "beat_groups": groups }
        }))
        .unwrap()
    };
    let before = bus.project().clone();
    for invalid in [&[2, 2][..], &[0, 7], &[255, 255, 9]] {
        let context = ApplyContext::execute(Actor::User, Timestamp::new(1), policy());
        assert!(
            bus.apply_batch(Batch::new("invalid", vec![command(invalid)]), context)
                .is_err()
        );
        assert_eq!(bus.project(), &before);
    }
    apply(&mut bus, command(&[2, 2, 3]), 2, false);
    let value = serde_json::to_value(bus.project().meta().time_signature()).unwrap();
    assert_eq!(value["beat_groups"], serde_json::json!([2, 2, 3]));
    let after = bus.project().clone();
    let map = after.meta().meter_map();
    let at_group = BeatTick::new(QUARTER).unwrap();
    assert_eq!(map.bar_beat_tick_at(at_group), (1, 3, 0));
    assert!(map.grid_line_at_or_after(at_group).is_group());
    assert!(!map.grid_line_at_or_after(at_group).is_bar());
    bus.undo(&policy(), false).unwrap();
    assert_eq!(bus.project(), &before);
    bus.redo(&policy(), false).unwrap();
    assert_eq!(bus.project(), &after);
}

fn project() -> Project {
    Project::new(
        ProjectMeta::new(
            7,
            ProjectId::from_uuid(Uuid::from_u128(70)),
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
    bus.apply_batch(Batch::new("meter-map acceptance", vec![command]), context)
        .unwrap();
}

#[test]
fn four_four_to_three_four_switches_bar_length_at_change() {
    let boundary = BeatTick::new(4 * QUARTER).unwrap();
    let map = MeterMap::constant(TimeSignature::new(4, 4).unwrap())
        .unwrap()
        .add_change(meter_id(700), boundary, TimeSignature::new(3, 4).unwrap())
        .unwrap();
    let tempo = TempoMap::constant(48_000, 120.0).unwrap();

    let first_bar = map.grid_line_at_or_after(BeatTick::ZERO);
    let change_bar = map.grid_line_at_or_after(boundary);
    let next_bar = map.grid_line_at_or_after(BeatTick::new(7 * QUARTER).unwrap());
    assert!(first_bar.is_bar());
    assert!(change_bar.is_bar());
    assert!(next_bar.is_bar());
    assert_eq!(
        tempo.beat_to_sample(change_bar.position()),
        SampleTime::new(96_000).unwrap()
    );
    assert_eq!(
        tempo.beat_to_sample(next_bar.position()),
        SampleTime::new(168_000).unwrap()
    );
    assert_eq!(
        tempo.beat_to_sample(next_bar.position()).get()
            - tempo.beat_to_sample(change_bar.position()).get(),
        72_000
    );
}

#[test]
fn denominator_switches_beat_grid_and_change_always_starts_a_bar() {
    let boundary = BeatTick::new(4 * QUARTER).unwrap();
    let map = MeterMap::constant(TimeSignature::new(4, 4).unwrap())
        .unwrap()
        .add_change(meter_id(701), boundary, TimeSignature::new(3, 8).unwrap())
        .unwrap();

    let at_change = map.grid_line_at_or_after(boundary);
    let next_eighth = map.grid_line_at_or_after(BeatTick::new(4 * QUARTER + 1).unwrap());
    let next_bar = map.grid_line_at_or_after(BeatTick::new(11 * QUARTER / 2).unwrap());
    assert!(at_change.is_bar());
    assert_eq!(next_eighth.position().get(), 9 * QUARTER / 2);
    assert!(!next_eighth.is_bar());
    assert_eq!(next_bar.position().get(), 11 * QUARTER / 2);
    assert!(next_bar.is_bar());
}

#[test]
fn checked_in_ui_projection_fixture_matches_core_meter_grid() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../apps/desktop/src/fixtures/time_projection_contract.json"
    ))
    .unwrap();
    let map = MeterMap::constant(TimeSignature::new(3, 4).unwrap())
        .unwrap()
        .add_change(
            meter_id(743),
            BeatTick::new(5_760_000).unwrap(),
            TimeSignature::new(6, 8).unwrap(),
        )
        .unwrap();
    for case in fixture["meter_cases"].as_array().unwrap() {
        let tick = BeatTick::new(case["tick"].as_i64().unwrap()).unwrap();
        let line = map.grid_line_at_or_after(tick);
        assert_eq!(line.position(), tick);
        assert_eq!(line.is_bar(), case["is_bar"].as_bool().unwrap());
    }
}

#[test]
fn every_meter_command_undoes_and_redoes_exactly() {
    let id = meter_id(702);
    let commands = [
        Command::AddMeterChange(AddMeterChange {
            id,
            position: BeatTick::new(4 * QUARTER).unwrap(),
            numerator: 3,
            denominator: 4,
        }),
        Command::MoveMeterChange(MoveMeterChange {
            id,
            position: BeatTick::new(8 * QUARTER).unwrap(),
        }),
        Command::SetMeterChangeValue(SetMeterChangeValue {
            id,
            numerator: 7,
            denominator: 8,
            beat_groups: vec![2, 2, 3],
        }),
        Command::DeleteMeterChange(DeleteMeterChange { id }),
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
        Command::SetTimeSignature(SetTimeSignature {
            numerator: 6,
            denominator: 8,
        }),
        10,
        false,
    );
    assert_eq!(
        bus.project().meta().time_signature(),
        TimeSignature::new(6, 8).unwrap()
    );
    bus.undo(&policy(), false).unwrap();
    assert_eq!(bus.project(), &before);
}

#[test]
fn invalid_denominator_is_rejected_without_mutation() {
    let mut bus = CommandBus::new(project());
    let before = bus.project().clone();
    let context = ApplyContext::execute(Actor::User, Timestamp::new(1), policy());
    let result = bus.apply_batch(
        Batch::new(
            "invalid meter",
            vec![Command::SetTimeSignature(SetTimeSignature {
                numerator: 3,
                denominator: 6,
            })],
        ),
        context,
    );
    assert!(result.is_err());
    assert_eq!(bus.project(), &before);
}

#[test]
fn set_time_signature_only_updates_origin_and_preserves_later_changes() {
    let id = meter_id(703);
    let mut bus = CommandBus::new(project());
    apply(
        &mut bus,
        Command::AddMeterChange(AddMeterChange {
            id,
            position: BeatTick::new(4 * QUARTER).unwrap(),
            numerator: 3,
            denominator: 4,
        }),
        1,
        false,
    );
    apply(
        &mut bus,
        Command::SetTimeSignature(SetTimeSignature {
            numerator: 6,
            denominator: 8,
        }),
        2,
        false,
    );

    let segments = bus.project().meta().meter_map().segments();
    assert_eq!(segments.len(), 2);
    assert_eq!(
        segments[0].time_signature(),
        TimeSignature::new(6, 8).unwrap()
    );
    assert_eq!(segments[1].id(), id);
    assert_eq!(
        segments[1].time_signature(),
        TimeSignature::new(3, 4).unwrap()
    );
}
