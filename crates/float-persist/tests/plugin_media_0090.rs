//! ADR-0090 coverage: plug-in media slots survive a save/load round trip, and a
//! project written before the slots existed still loads.

use float_core::{
    EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode, MixerState,
    PluginBackendKind, PluginId, Project, ProjectId, ProjectMeta, ProjectRevision, TempoMap,
    TimeSignature, Track, TrackKind, TrackMixState,
};
use float_persist::{
    LoadDecision, SCHEMA_VERSION, deserialize_project_json, load_project, save_project,
    serialize_project_json,
};
use serde_json::Value;
use uuid::Uuid;

fn uuid(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn instance() -> InstanceId {
    InstanceId::from_uuid(uuid(90_001))
}

fn media_id(value: u128) -> MediaId {
    MediaId::from_uuid(uuid(value))
}

fn asset(value: u128) -> MediaAsset {
    MediaAsset::new(
        media_id(value),
        None,
        format!("media/proxy/{value}.wav"),
        format!("hash-{value}"),
        MediaStorageMode::ProxyOnlyRecovered,
    )
}

/// A drum instance with a sample on pad 0 and pad 3, leaving pad 1 and 2 empty.
fn project_with_pad_samples() -> Project {
    let mut effect = EffectInstance::new(
        instance(),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.drums".to_owned(),
        },
        "drums-slot",
        0,
    );
    effect.set_param("kick_gain_db".to_owned(), -2.0);
    let track = Track::from_parts(
        float_core::TrackId::from_uuid(uuid(90_100)),
        TrackKind::Midi,
        "Drums".to_owned(),
        Vec::new(),
        vec![effect],
        Vec::new(),
        TrackMixState::default(),
    );
    let meta = ProjectMeta::new(
        SCHEMA_VERSION,
        ProjectId::from_uuid(uuid(1)),
        48_000,
        TempoMap::constant(48_000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let project = Project::new(
        meta,
        vec![track],
        MixerState::default(),
        vec![asset(30), asset(31)],
    )
    .unwrap();
    let mut bus = float_core::CommandBus::new(project);
    bus.apply_batch(
        float_core::Batch::new(
            "Assign pads",
            vec![
                float_core::Command::SetPluginMedia(float_core::SetPluginMedia {
                    instance: instance(),
                    slot: 0,
                    media: Some(media_id(30)),
                }),
                float_core::Command::SetPluginMedia(float_core::SetPluginMedia {
                    instance: instance(),
                    slot: 3,
                    media: Some(media_id(31)),
                }),
            ],
        ),
        float_core::ApplyContext::execute(
            float_core::Actor::User,
            float_core::Timestamp::new(1),
            float_core::CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16),
        ),
    )
    .expect("assignment commits");
    bus.project().clone()
}

fn effect_of(project: &Project) -> &EffectInstance {
    project
        .tracks()
        .iter()
        .flat_map(|track| track.chain())
        .find(|effect| effect.id() == instance())
        .expect("the drum instance")
}

#[test]
fn pad_samples_survive_a_save_and_load_round_trip() {
    let project = project_with_pad_samples();
    let directory = tempfile::tempdir().unwrap();
    save_project(
        directory.path(),
        &project,
        ProjectRevision::new(2),
        "0.1.0-test",
    )
    .unwrap();

    let outcome = load_project(directory.path());
    assert_eq!(outcome.decision(), &LoadDecision::UseCurrent);
    let loaded = outcome.loaded().expect("the project loads");
    assert_eq!(loaded.project().meta().schema_version(), SCHEMA_VERSION);
    let effect = effect_of(loaded.project());
    assert_eq!(effect.media_slot(0), Some(media_id(30)));
    assert_eq!(effect.media_slot(1), None);
    assert_eq!(effect.media_slot(3), Some(media_id(31)));
    assert_eq!(effect.params().get("kick_gain_db"), Some(&-2.0));
    assert_eq!(loaded.project(), &project);
}

#[test]
fn the_slots_are_written_at_the_json_root_of_the_instance() {
    let bytes = serialize_project_json(
        &project_with_pad_samples(),
        ProjectRevision::new(2),
        "0.1.0-test",
    )
    .unwrap();
    let document: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(document["schema_version"], Value::from(SCHEMA_VERSION));
    let slots = &document["tracks"][0]["chain"][0]["media_slots"];
    assert_eq!(slots.as_array().map(Vec::len), Some(4));
    assert!(slots[0].is_string(), "pad 0 must name its media");
    assert!(slots[1].is_null(), "pad 1 is empty");
}

#[test]
fn a_project_written_before_plugin_media_still_loads() {
    let bytes = serialize_project_json(
        &project_with_pad_samples(),
        ProjectRevision::new(2),
        "0.1.0-test",
    )
    .unwrap();
    let mut document: Value = serde_json::from_slice(&bytes).unwrap();
    // Exactly what schema 8 wrote: the instance has no media_slots key at all.
    document["schema_version"] = Value::from(8_u32);
    document["tracks"][0]["chain"][0]
        .as_object_mut()
        .unwrap()
        .remove("media_slots");
    let legacy = serde_json::to_vec(&document).unwrap();

    let loaded = deserialize_project_json(&legacy).expect("an older project still loads");
    assert_eq!(loaded.project().meta().schema_version(), SCHEMA_VERSION);
    assert!(effect_of(loaded.project()).media_slots().is_empty());
    assert_eq!(
        effect_of(loaded.project()).params().get("kick_gain_db"),
        Some(&-2.0)
    );
}
