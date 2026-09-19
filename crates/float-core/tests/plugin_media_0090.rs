//! ADR-0090 coverage: a plug-in's media reference lives in the project model.

use float_core::{
    Actor, AddMediaAsset, ApplyContext, Batch, Command, CommandBus, CommandError, CommandPolicy,
    EffectInstance, InstanceId, MAX_PLUGIN_MEDIA_SLOTS, MediaAsset, MediaId, MediaStorageMode,
    MixerState, PermissionLevel, PluginBackendKind, PluginId, Project, ProjectError, ProjectId,
    ProjectMeta, SetPluginMedia, TimeSignature, Timestamp, Track, TrackKind, TrackMixState,
};
use uuid::Uuid;

fn uuid(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn media_id(value: u128) -> MediaId {
    MediaId::from_uuid(uuid(value))
}

fn instance() -> InstanceId {
    InstanceId::from_uuid(uuid(90_001))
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

fn drum_track() -> Track {
    Track::from_parts(
        float_core::TrackId::from_uuid(uuid(90_100)),
        TrackKind::Midi,
        "Drums".to_owned(),
        Vec::new(),
        vec![EffectInstance::new(
            instance(),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.drums".to_owned(),
            },
            "drums-slot",
            0,
        )],
        Vec::new(),
        TrackMixState::default(),
    )
}

fn fixture() -> Project {
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(uuid(1)),
        48_000,
        float_core::TempoMap::constant(48_000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    Project::new(
        meta,
        vec![drum_track()],
        MixerState::default(),
        vec![asset(30), asset(31)],
    )
    .unwrap()
}

fn context() -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(1),
        CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
    )
}

fn effect(project: &Project) -> &EffectInstance {
    project
        .tracks()
        .iter()
        .flat_map(|track| track.chain())
        .find(|effect| effect.id() == instance())
        .expect("the drum instance")
}

#[test]
fn assigning_and_clearing_a_slot_round_trips_through_the_command_bus() {
    let mut bus = CommandBus::new(fixture());
    bus.apply_batch(
        Batch::new(
            "Assign pads",
            vec![
                Command::SetPluginMedia(SetPluginMedia {
                    instance: instance(),
                    slot: 0,
                    media: Some(media_id(30)),
                }),
                Command::SetPluginMedia(SetPluginMedia {
                    instance: instance(),
                    slot: 3,
                    media: Some(media_id(31)),
                }),
            ],
        ),
        context(),
    )
    .expect("assignment commits");
    let assigned = effect(bus.project());
    assert_eq!(assigned.media_slot(0), Some(media_id(30)));
    assert_eq!(assigned.media_slot(1), None);
    assert_eq!(assigned.media_slot(3), Some(media_id(31)));
    assert_eq!(assigned.media_slots().len(), 4);

    bus.apply_batch(
        Batch::new(
            "Clear pad",
            vec![Command::SetPluginMedia(SetPluginMedia {
                instance: instance(),
                slot: 3,
                media: None,
            })],
        ),
        context(),
    )
    .expect("clearing commits");
    let cleared = effect(bus.project());
    assert_eq!(cleared.media_slot(3), None);
    // Clearing the last filled slot trims the trailing empties, so two projects
    // that play the same samples compare equal however they got there.
    assert_eq!(cleared.media_slots().len(), 1);

    bus.undo(context().policy(), true).expect("undo restores");
    assert_eq!(effect(bus.project()).media_slot(3), Some(media_id(31)));
}

#[test]
fn a_dangling_reference_is_rejected_before_it_is_applied() {
    let mut bus = CommandBus::new(fixture());
    let error = bus
        .apply_batch(
            Batch::new(
                "Assign a missing sample",
                vec![Command::SetPluginMedia(SetPluginMedia {
                    instance: instance(),
                    slot: 0,
                    media: Some(media_id(99)),
                })],
            ),
            context(),
        )
        .expect_err("a missing asset must be refused");
    assert!(matches!(error, CommandError::MediaNotFound(_)), "{error:?}");
    assert!(effect(bus.project()).media_slots().is_empty());

    let slot_error = bus
        .apply_batch(
            Batch::new(
                "Assign past the last slot",
                vec![Command::SetPluginMedia(SetPluginMedia {
                    instance: instance(),
                    slot: MAX_PLUGIN_MEDIA_SLOTS as u32,
                    media: Some(media_id(30)),
                })],
            ),
            context(),
        )
        .expect_err("an out-of-range slot must be refused");
    assert!(
        matches!(slot_error, CommandError::InvalidPluginMediaSlot(_)),
        "{slot_error:?}"
    );
}

#[test]
fn a_batch_that_imports_and_assigns_is_all_or_nothing() {
    let mut bus = CommandBus::new(fixture());
    // The asset this batch adds is the one it assigns: intra-batch dependencies
    // are what let a sample load and its pad assignment be one undo step.
    bus.apply_batch(
        Batch::new(
            "Load sample",
            vec![
                Command::AddMediaAsset(AddMediaAsset { asset: asset(40) }),
                Command::SetPluginMedia(SetPluginMedia {
                    instance: instance(),
                    slot: 1,
                    media: Some(media_id(40)),
                }),
            ],
        ),
        context(),
    )
    .expect("import and assignment commit together");
    assert_eq!(effect(bus.project()).media_slot(1), Some(media_id(40)));

    let before = bus.project().clone();
    bus.apply_batch(
        Batch::new(
            "Load sample onto a missing instance",
            vec![
                Command::AddMediaAsset(AddMediaAsset { asset: asset(41) }),
                Command::SetPluginMedia(SetPluginMedia {
                    instance: InstanceId::from_uuid(uuid(90_999)),
                    slot: 0,
                    media: Some(media_id(41)),
                }),
            ],
        ),
        context(),
    )
    .expect_err("an unknown instance must fail the batch");
    // All-or-nothing: the asset the first command would have added is not there.
    assert_eq!(bus.project().pool().len(), before.pool().len());
}

#[test]
fn a_project_carrying_a_dangling_plugin_reference_does_not_validate() {
    let mut bus = CommandBus::new(fixture());
    bus.apply_batch(
        Batch::new(
            "Assign pad",
            vec![Command::SetPluginMedia(SetPluginMedia {
                instance: instance(),
                slot: 0,
                media: Some(media_id(30)),
            })],
        ),
        context(),
    )
    .expect("assignment commits");

    // Rebuilding the same tracks without the pool entry is exactly what loading a
    // damaged project would produce, and validation has to catch it.
    let project = bus.project();
    let rebuilt = Project::new(
        project.meta().clone(),
        project.tracks().to_vec(),
        project.mixer().clone(),
        Vec::new(),
    );
    assert!(matches!(
        rebuilt,
        Err(ProjectError::MissingPluginMedia { slot: 0, .. })
    ));
}
