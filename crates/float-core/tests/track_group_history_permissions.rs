//! Public history permission checks for group command inverses.
use float_core::*;
use uuid::Uuid;

fn id(n: u128) -> TrackId {
    TrackId::from_uuid(Uuid::from_u128(n))
}
fn policy(kinds: Vec<CommandKind>) -> CommandPolicy {
    CommandPolicy::new(PermissionLevel::ExecuteSafe, true, true, kinds, 32)
}
fn bus() -> CommandBus {
    CommandBus::new(
        Project::new(
            ProjectMeta::new(
                10,
                ProjectId::from_uuid(Uuid::from_u128(99)),
                48_000,
                TempoMap::constant(48_000, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![
                Track::new(id(1), TrackKind::Audio, "one"),
                Track::new(id(2), TrackKind::Midi, "two"),
            ],
            MixerState::default(),
            vec![],
        )
        .unwrap(),
    )
}
fn apply(bus: &mut CommandBus, command: Command) {
    bus.apply_batch(
        Batch::new("group", vec![command]),
        ApplyContext::execute(Actor::User, Timestamp::new(1), policy(vec![]))
            .with_confirmation(true),
    )
    .unwrap();
}
fn create(bus: &mut CommandBus) {
    apply(
        bus,
        Command::CreateTrackGroup(CreateTrackGroup {
            bus: id(3),
            name: "Group".into(),
            members: vec![id(1), id(2)],
        }),
    );
}
fn ungroup(bus: &mut CommandBus) {
    apply(bus, Command::UngroupTracks(UngroupTracks { bus: id(3) }));
}
fn assert_unchanged_after_denied_undo(bus: &mut CommandBus, kind: CommandKind) {
    let before = bus.project().clone();
    let revision = bus.revision();
    let cursor = bus.history_cursor();
    let history_len = bus.history().len();
    assert!(
        matches!(bus.undo(&policy(vec![kind]), false), Err(CommandError::ConfirmationRequired { kind: Some(actual), .. }) if actual == kind)
    );
    assert_eq!(bus.project(), &before);
    assert_eq!(bus.revision(), revision);
    assert_eq!(bus.history_cursor(), cursor);
    assert_eq!(bus.history().len(), history_len);
}
#[test]
fn undo_create_does_not_require_delete_track_confirmation() {
    let mut b = bus();
    let initial = b.project().clone();
    create(&mut b);
    b.undo(&policy(vec![CommandKind::DeleteTrack]), false)
        .unwrap();
    assert_eq!(b.project(), &initial);
    b.redo(&policy(vec![CommandKind::DeleteTrack]), false)
        .unwrap();
}
#[test]
fn undo_ungroup_does_not_require_add_track_confirmation() {
    let mut b = bus();
    create(&mut b);
    let grouped = b.project().clone();
    ungroup(&mut b);
    b.undo(&policy(vec![CommandKind::AddTrack]), false).unwrap();
    assert_eq!(b.project(), &grouped);
    b.redo(&policy(vec![CommandKind::AddTrack]), false).unwrap();
}
#[test]
fn undo_create_requires_ungroup_confirmation() {
    let mut b = bus();
    create(&mut b);
    assert_unchanged_after_denied_undo(&mut b, CommandKind::UngroupTracks);
}
#[test]
fn undo_ungroup_requires_create_confirmation() {
    let mut b = bus();
    create(&mut b);
    ungroup(&mut b);
    assert_unchanged_after_denied_undo(&mut b, CommandKind::CreateTrackGroup);
}

fn assert_redo_requires(bus: &mut CommandBus, kind: CommandKind) {
    let before = bus.project().clone();
    let revision = bus.revision();
    let cursor = bus.history_cursor();
    let history_len = bus.history().len();
    assert!(
        matches!(bus.redo(&policy(vec![kind]), false), Err(CommandError::ConfirmationRequired { kind: Some(actual), .. }) if actual == kind)
    );
    assert_eq!(bus.project(), &before);
    assert_eq!(bus.revision(), revision);
    assert_eq!(bus.history_cursor(), cursor);
    assert_eq!(bus.history().len(), history_len);
    bus.redo(&policy(vec![kind]), true).unwrap();
}
#[test]
fn redo_create_requires_forward_confirmation() {
    let mut b = bus();
    create(&mut b);
    b.undo(&policy(vec![]), true).unwrap();
    assert_redo_requires(&mut b, CommandKind::CreateTrackGroup);
}
#[test]
fn redo_ungroup_requires_forward_confirmation() {
    let mut b = bus();
    create(&mut b);
    ungroup(&mut b);
    b.undo(&policy(vec![]), true).unwrap();
    assert_redo_requires(&mut b, CommandKind::UngroupTracks);
}
