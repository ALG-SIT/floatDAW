//! Copies share immutable assets while persisted editable identities remain independent.
use float_core::*;
use uuid::Uuid;

#[test]
fn duplicated_tracks_roundtrip_media_state_routing_and_automation() {
    for include_clips in [false, true] {
        roundtrip_duplicate_tracks(include_clips);
    }
}

fn roundtrip_duplicate_tracks(include_clips: bool) {
    let dir = tempfile::tempdir().unwrap();
    let track_id = TrackId::from_uuid(Uuid::new_v4());
    let bus_id = TrackId::from_uuid(Uuid::new_v4());
    let instance = InstanceId::from_uuid(Uuid::new_v4());
    let media = MediaId::from_uuid(Uuid::new_v4());
    let state = float_persist::store_plugin_state(dir.path(), b"opaque-live-fixture").unwrap();
    let plugin = PluginId {
        backend: PluginBackendKind::Vst3,
        id: "not-installed-fixture".into(),
    };
    let effect:EffectInstance=serde_json::from_value(serde_json::json!({"id":instance,"plugin_id":plugin,"stable_slot_id":"source-slot","params":{"vst3:0":0.25},"enabled":false,"state_ref":state,"media_slots":[media]})).unwrap();
    let lane = AutomationLane::new(
        AutomationLaneId::from_uuid(Uuid::new_v4()),
        AutomationTarget::Plugin {
            instance_id: instance,
            stable_slot_id: "source-slot".into(),
            plugin_id: plugin,
            param_id: "vst3:0".into(),
        },
        AutomationTimebase::Musical,
    );
    let clip_len = BeatTick::new(960).unwrap();
    let source_clip = Clip::new(
        ClipId::from_uuid(Uuid::new_v4()),
        ClipPlacement::Musical {
            start: BeatTick::ZERO,
        },
        ClipExtent::Musical { len: clip_len },
        ClipContent::Midi(MidiClipContent {
            notes: vec![Note::new(BeatTick::ZERO, clip_len, 60, 90)],
            events: vec![],
            local_start: BeatTick::ZERO,
            local_len: clip_len,
        }),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let source = Track::from_parts(
        track_id,
        TrackKind::Midi,
        "Source",
        vec![source_clip],
        vec![effect],
        vec![lane],
        TrackMixState {
            volume: Db::new(12.0).unwrap(),
            ..TrackMixState::default()
        },
    );
    let project = Project::new(
        ProjectMeta::new(
            float_persist::SCHEMA_VERSION,
            ProjectId::from_uuid(Uuid::new_v4()),
            48000,
            TempoMap::constant(48000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![source, Track::new(bus_id, TrackKind::Bus, "Bus")],
        MixerState::with_sends(
            None,
            vec![SendRoute {
                source: track_id,
                destination: bus_id,
                gain: Db::new(-4.0).unwrap(),
                enabled: true,
                pre_fader: true,
                source_output: None,
                destination_input: None,
            }],
        ),
        vec![MediaAsset::new(
            media,
            None,
            "media/proxy/fixture.wav",
            "immutable-media",
            MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap();
    let mut bus = CommandBus::new(project.clone());
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    bus.apply_batch(
        Batch::new(
            "Duplicate",
            vec![Command::DuplicateTracks(DuplicateTracks {
                tracks: vec![track_id, bus_id],
                include_clips,
                seed: Uuid::new_v4(),
            })],
        ),
        ApplyContext::execute(Actor::User, Timestamp::new(1), policy.clone()),
    )
    .unwrap();
    let after = bus.project().clone();
    float_persist::save_project(dir.path(), bus.project(), bus.revision(), "test").unwrap();
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert_eq!(loaded.project(), &after);
    let original = &loaded.project().tracks()[0];
    let copied = &loaded.project().tracks()[1];
    assert_eq!(copied.clips().len(), usize::from(include_clips));
    if include_clips {
        assert_ne!(original.clips()[0].id, copied.clips()[0].id);
        assert_eq!(original.clips()[0].content, copied.clips()[0].content);
    }
    assert_eq!(original.clips().len(), 1);
    assert_eq!(original.volume().get(), 12.0);
    assert_eq!(copied.volume().get(), 12.0);
    assert_ne!(original.chain()[0].id(), copied.chain()[0].id());
    assert_eq!(
        original.chain()[0].media_slots(),
        copied.chain()[0].media_slots()
    );
    assert_eq!(
        original.chain()[0].state_ref(),
        copied.chain()[0].state_ref()
    );
    assert_eq!(
        float_persist::load_plugin_state(dir.path(), copied.chain()[0].state_ref().unwrap())
            .unwrap(),
        b"opaque-live-fixture"
    );
    bus.undo(&policy, true).unwrap();
    assert_eq!(bus.project(), &project);
    bus.redo(&policy, true).unwrap();
    assert_eq!(bus.project(), &after);
}
