//! Track output group command and persistence contracts.
use float_core::*;
use float_persist::{SCHEMA_VERSION, deserialize_project_json, serialize_project_json};
use uuid::Uuid;

fn id(n: u128) -> TrackId {
    TrackId::from_uuid(Uuid::from_u128(n))
}
fn project() -> Project {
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
    .unwrap()
}
fn context() -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(1),
        CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 32),
    )
}
#[test]
fn groups_are_atomic_undoable_and_persisted() {
    let initial = project();
    let mut bus = CommandBus::new(initial.clone());
    let create = Command::CreateTrackGroup(CreateTrackGroup {
        bus: id(3),
        name: "Group".into(),
        members: vec![id(1), id(2)],
    });
    let bad = Command::CreateTrackGroup(CreateTrackGroup {
        bus: id(4),
        name: "Bad".into(),
        members: vec![id(1), id(2)],
    });
    assert!(
        bus.apply_batch(Batch::new("atomic", vec![create.clone(), bad]), context())
            .is_err()
    );
    assert_eq!(bus.project(), &initial);
    bus.apply_batch(Batch::new("create", vec![create]), context())
        .unwrap();
    assert_eq!(bus.project().track(id(3)).unwrap().kind(), TrackKind::Bus);
    bus.apply_batch(
        Batch::new(
            "collapse",
            vec![Command::SetTrackGroupCollapsed(SetTrackGroupCollapsed {
                bus: id(3),
                collapsed: true,
            })],
        ),
        context(),
    )
    .unwrap();
    let collapsed = bus.project().clone();
    let bytes = serialize_project_json(&collapsed, bus.revision(), "test").unwrap();
    let loaded = deserialize_project_json(&bytes).unwrap();
    assert_eq!(loaded.project().track_groups(), collapsed.track_groups());
    assert_eq!(loaded.project().meta().schema_version(), SCHEMA_VERSION);
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 32);
    bus.undo(&policy, true).unwrap();
    assert!(!bus.project().track_groups()[0].collapsed);
    bus.redo(&policy, true).unwrap();
    assert_eq!(bus.project(), &collapsed);
    bus.apply_batch(
        Batch::new(
            "ungroup",
            vec![Command::UngroupTracks(UngroupTracks { bus: id(3) })],
        ),
        context().with_confirmation(true),
    )
    .unwrap();
    assert!(bus.project().track_groups().is_empty());
    assert!(bus.project().track(id(3)).is_none());
    bus.undo(&policy, true).unwrap();
    assert_eq!(bus.project(), &collapsed);
    bus.undo(&policy, true).unwrap();
    bus.undo(&policy, true).unwrap();
    assert_eq!(bus.project(), &initial);
    bus.redo(&policy, true).unwrap();
    assert_eq!(bus.project().track_groups().len(), 1);
}
#[test]
fn version_ten_without_groups_migrates_and_invalid_groups_are_rejected() {
    let bytes = serialize_project_json(&project(), ProjectRevision::new(0), "test").unwrap();
    let mut json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    json["schema_version"] = 10.into();
    json.as_object_mut().unwrap().remove("track_groups");
    for track in json["tracks"].as_array_mut().unwrap() {
        track.as_object_mut().unwrap().remove("pitch_bend_range");
    }
    let loaded = deserialize_project_json(&serde_json::to_vec(&json).unwrap()).unwrap();
    assert!(loaded.project().track_groups().is_empty());
    assert!(
        loaded
            .project()
            .tracks()
            .iter()
            .all(|track| track.pitch_bend_range() == 2)
    );
    let roundtrip =
        serialize_project_json(loaded.project(), loaded.revision(), loaded.app_version()).unwrap();
    assert_eq!(
        deserialize_project_json(&roundtrip).unwrap().project(),
        loaded.project()
    );
    json["schema_version"] = 11.into();
    json["tracks"][0]["pitch_bend_range"] = 12.into();
    let eleven = deserialize_project_json(&serde_json::to_vec(&json).unwrap()).unwrap();
    assert_eq!(eleven.project().tracks()[0].pitch_bend_range(), 12);
    assert!(eleven.project().track_groups().is_empty());
    assert_eq!(loaded.project().meta().schema_version(), SCHEMA_VERSION);
    json["track_groups"] =
        serde_json::json!([{ "bus": id(3), "members": [id(1), id(2)], "collapsed": false }]);
    assert!(deserialize_project_json(&serde_json::to_vec(&json).unwrap()).is_err());
}
