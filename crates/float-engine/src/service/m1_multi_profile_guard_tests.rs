//! Service entry points retain the explicit static semantic profile.

use super::*;
use float_core::{
    AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Db,
    EffectInstance, MediaAsset, MediaId, MediaStorageMode, MixerState, PluginBackendKind, PluginId,
    ProjectId, ProjectMeta, SampleTime, SendRoute, StretchMode, TempoMap, TimeSignature, Track,
    TrackKind, TrackMixState,
};
use float_media::MediaBuffer;

fn limiter(instance: u128, lookahead_frames: u32) -> EffectInstance {
    let mut effect = EffectInstance::new(
        InstanceId::from_uuid(uuid::Uuid::from_u128(instance)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.limiter".into(),
        },
        format!("limiter-{instance}"),
        0,
    );
    effect.set_param(
        "lookahead_ms".into(),
        f64::from(lookahead_frames) * 1000.0 / 48_000.0,
    );
    effect.set_param("ceiling_db".into(), 0.0);
    effect
}

fn production_fixture(bypass: bool) -> (Project, PlaybackMedia, TrackId, TrackId, TrackId) {
    let sample_rate = 48_000;
    let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xb001));
    let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xb002));
    let dry_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xb003));
    let bus_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xb004));
    let master_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xb005));
    let clip = |id: TrackId| {
        Clip::new(
            ClipId::from_uuid(id.as_uuid()),
            ClipPlacement::Absolute {
                start: SampleTime::ZERO,
            },
            ClipExtent::samples(1024).unwrap(),
            ClipContent::Audio(
                AudioClipContent::new(media_id, SampleTime::ZERO, 1024, StretchMode::None).unwrap(),
            ),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap()
    };
    let mut a_limiter = limiter(0xb006, 128);
    if bypass {
        let mut value = serde_json::to_value(a_limiter).unwrap();
        value["enabled"] = serde_json::Value::Bool(false);
        a_limiter = serde_json::from_value(value).unwrap();
    }
    let a = Track::from_parts(
        track_id,
        TrackKind::Audio,
        "A",
        vec![clip(track_id)],
        vec![a_limiter],
        Vec::new(),
        TrackMixState::default(),
    );
    let dry = Track::with_clips(
        dry_id,
        TrackKind::Audio,
        "dry B",
        vec![clip(dry_id)],
        TrackMixState::default(),
    );
    let bus = Track::from_parts(
        bus_id,
        TrackKind::Bus,
        "Bus",
        Vec::new(),
        vec![limiter(0xb007, 64)],
        Vec::new(),
        TrackMixState::default(),
    );
    let master = Track::from_parts(
        master_id,
        TrackKind::Master,
        "Master",
        Vec::new(),
        vec![limiter(0xb008, 256)],
        Vec::new(),
        TrackMixState::default(),
    );
    let sends = vec![(track_id, bus_id), (bus_id, master_id), (dry_id, master_id)]
        .into_iter()
        .map(|(source, destination)| SendRoute {
            source,
            destination,
            gain: Db::UNITY,
            enabled: true,
            pre_fader: false,
            source_output: None,
            destination_input: None,
        })
        .collect();
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(uuid::Uuid::from_u128(0xb009)),
        sample_rate,
        TempoMap::constant(sample_rate, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let project = Project::new(
        meta,
        vec![a, dry, bus, master],
        MixerState::with_sends(Some(master_id), sends),
        vec![MediaAsset::new(
            media_id,
            None,
            "media/proxy/semantic-production.wav",
            "semantic-production",
            MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap();
    let mut samples = vec![0.0; 2048];
    samples[0] = 0.25;
    samples[1] = -0.125;
    samples[20] = -0.0625;
    samples[21] = 0.03125;
    samples[200] = 0.015625;
    samples[201] = -0.03125;
    let media = PlaybackMedia::from([(
        media_id,
        MediaBuffer::new(Arc::<[f32]>::from(samples), 2, sample_rate).unwrap(),
    )]);
    (project, media, track_id, dry_id, bus_id)
}

fn two_lane_fixture() -> (Project, PlaybackMedia, TrackId) {
    let (base, media, a, b, _) = production_fixture(false);
    let mut tracks = base.tracks().to_vec();
    for (index, id) in [a, b].into_iter().enumerate() {
        let lane = float_core::AutomationLane::new(
            float_core::AutomationLaneId::from_uuid(uuid::Uuid::from_u128(0xd010 + index as u128)),
            float_core::AutomationTarget::TrackFader { track: id },
            float_core::AutomationTimebase::AbsoluteSample,
        );
        let mut json = serde_json::to_value(lane).unwrap();
        json["points"] = serde_json::to_value([float_core::AutomationPoint {
            at: ClipPlacement::Absolute {
                start: SampleTime::ZERO,
            },
            value: 0.0,
            curve: float_core::CurveShape::Hold,
        }])
        .unwrap();
        let t = &tracks[index];
        tracks[index] = Track::from_parts(
            t.id(),
            t.kind(),
            t.name(),
            t.clips().to_vec(),
            t.chain().to_vec(),
            vec![serde_json::from_value(json).unwrap()],
            TrackMixState::default(),
        );
    }
    (
        Project::new(
            base.meta().clone(),
            tracks,
            base.mixer().clone(),
            base.pool().to_vec(),
        )
        .unwrap(),
        media,
        a,
    )
}

fn foreign_id() -> PluginId {
    PluginId {
        backend: PluginBackendKind::Clap,
        id: "dev.floatdaw.self-eq".into(),
    }
}

fn with_effect(base: &Project, effect: EffectInstance) -> Project {
    let mut tracks = base.tracks().to_vec();
    let t = &tracks[0];
    tracks[0] = Track::from_parts(
        t.id(),
        t.kind(),
        t.name(),
        t.clips().to_vec(),
        vec![effect],
        t.automation().to_vec(),
        TrackMixState::default(),
    );
    Project::new(
        base.meta().clone(),
        tracks,
        base.mixer().clone(),
        base.pool().to_vec(),
    )
    .unwrap()
}

fn assert_constructor_rejection(project: Project, media: PlaybackMedia, feature: &'static str) {
    let result = EngineService::new_with_semantic_multi_track_fader_profile(
        CommandBus::new(project),
        media,
        16,
    );
    assert!(
        matches!(result, Err(EngineServiceError::Graph(GraphCompileError::UnsupportedProfile { feature: actual, .. })) if actual == feature),
        "unexpected constructor result for {feature}"
    );
}

#[test]
fn multi_profile_constructor_rejects_foreign_processor() {
    let (base, media, _) = two_lane_fixture();
    let effect = EffectInstance::new(
        InstanceId::from_uuid(uuid::Uuid::from_u128(0xd020)),
        foreign_id(),
        "foreign",
        0,
    );
    assert_constructor_rejection(with_effect(&base, effect), media, "foreign processor");
}

#[test]
fn multi_profile_constructor_rejects_bypassed_builtin() {
    let (base, media, _) = two_lane_fixture();
    let mut json = serde_json::to_value(limiter(0xb006, 128)).unwrap();
    json["enabled"] = serde_json::Value::Bool(false);
    assert_constructor_rejection(
        with_effect(&base, serde_json::from_value(json).unwrap()),
        media,
        "bypassed processor",
    );
}

#[test]
fn multi_profile_constructor_rejects_midi_track() {
    let (base, media, _) = two_lane_fixture();
    let mut tracks = base.tracks().to_vec();
    tracks.push(Track::with_clips(
        TrackId::from_uuid(uuid::Uuid::from_u128(0xd030)),
        TrackKind::Midi,
        "MIDI",
        vec![],
        TrackMixState::default(),
    ));
    let project = Project::new(
        base.meta().clone(),
        tracks,
        base.mixer().clone(),
        base.pool().to_vec(),
    )
    .unwrap();
    assert_constructor_rejection(project, media, "MIDI track");
}

#[test]
fn multi_profile_constructor_rejects_plugin_port_route() {
    let (base, media, _) = two_lane_fixture();
    let mut sends = base.mixer().sends().to_vec();
    sends[0].source_output = Some(float_core::PluginBusPort {
        instance: InstanceId::from_uuid(uuid::Uuid::from_u128(0xb006)),
        bus: 0,
    });
    let project = Project::new(
        base.meta().clone(),
        base.tracks().to_vec(),
        MixerState::with_sends(base.mixer().master_track(), sends),
        base.pool().to_vec(),
    )
    .unwrap();
    assert_constructor_rejection(project, media, "plugin port route");
}

fn rejected_edit_preserves_state(command: Command, feature: &'static str) {
    let (project, media, track) = two_lane_fixture();
    let source = media.values().next().unwrap().samples().to_vec();
    let mut bus = CommandBus::new(project);
    bus.register_effects([foreign_id()]);
    let mut service =
        EngineService::new_with_semantic_multi_track_fader_profile(bus, media, 16).unwrap();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    service
        .apply_batch(
            Batch::new(
                "rename",
                vec![Command::RenameTrack(float_core::RenameTrack {
                    track,
                    name: "renamed".into(),
                })],
            ),
            service_user_context(1, policy.clone()).with_confirmation(true),
        )
        .unwrap();
    service.undo(&policy, true).unwrap();
    let revision = service.bus.revision();
    let serialized =
        float_persist::serialize_project_json(service.project(), revision, "test").unwrap();
    let history = service.bus.history().to_vec();
    let cursor = service.bus.history_cursor();
    assert!(cursor < history.len());
    let generation = service.runtime.graph_generation();
    let offline = service.render_current(0, 1024).unwrap().samples;
    let offline_plan = service
        .offline_graph
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .graph
        .render_audit()
        .latency_plan_bytes;
    let mut expected = vec![0.0; 2048];
    for frame in 448..1024 {
        for channel in 0..2 {
            expected[frame * 2 + channel] = source[(frame - 448) * 2 + channel] * 3.0;
        }
    }
    assert_eq!(offline, expected);
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut first = vec![0.0; 1024];
    rt.process(&mut first);
    assert_eq!(first, expected[..1024]);
    let published = service.runtime.published_graph_for_test();
    assert!(std::ptr::eq(
        rt.active_graph_for_test().unwrap(),
        &*published
    ));
    assert!(published.multi_track_fader_contract_for_test());
    let semantic = published.semantic_bytes_for_test();
    let plan = published.latency_plan_bytes_for_test();
    let published_generation = published.generation();
    service.capture_touched_instances =
        Some(std::collections::HashSet::from([InstanceId::from_uuid(
            uuid::Uuid::from_u128(0xb006),
        )]));
    let capture = service.capture_touched_instances.clone();
    let slots = service.event_sender().available_slots();
    let next_generation = service.next_generation;
    let result = service.apply_batch(
        Batch::new("rejected", vec![command]),
        service_user_context(2, policy.clone()).with_confirmation(true),
    );
    assert!(
        matches!(result, Err(EngineServiceError::Graph(GraphCompileError::UnsupportedProfile { feature: actual, .. })) if actual == feature),
        "unexpected edit result for {feature}: {result:?}"
    );
    assert_eq!(
        float_persist::serialize_project_json(service.project(), service.bus.revision(), "test")
            .unwrap(),
        serialized
    );
    assert_eq!(service.bus.revision(), revision);
    assert_eq!(service.bus.history(), history);
    assert_eq!(service.bus.history_cursor(), cursor);
    assert_eq!(service.event_sender().available_slots(), slots);
    assert_eq!(service.capture_touched_instances, capture);
    assert_eq!(service.next_generation, next_generation);
    assert_eq!(service.runtime.graph_generation(), generation);
    let after = service.runtime.published_graph_for_test();
    assert!(std::ptr::eq(&*published, &*after));
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*after));
    assert!(after.multi_track_fader_contract_for_test());
    assert_eq!(after.generation(), published_generation);
    assert_eq!(after.semantic_bytes_for_test(), semantic);
    assert_eq!(after.latency_plan_bytes_for_test(), plan);
    let mut second = vec![0.0; 1024];
    rt.process(&mut second);
    assert_eq!(second, expected[1024..]);
    assert_eq!(service.render_current(0, 1024).unwrap().samples, offline);
    assert_eq!(
        service
            .offline_graph
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .graph
            .render_audit()
            .latency_plan_bytes,
        offline_plan
    );
    service.redo(&policy, true).unwrap();
    assert_eq!(service.project().tracks()[0].name(), "renamed");
}

#[test]
fn multi_profile_rejected_bypass_edit_preserves_state_and_continuous_audio() {
    rejected_edit_preserves_state(
        Command::SetEffectEnabled(float_core::SetEffectEnabled {
            instance: InstanceId::from_uuid(uuid::Uuid::from_u128(0xb006)),
            enabled: false,
        }),
        "bypassed processor",
    );
}

#[test]
fn multi_profile_rejected_foreign_edit_preserves_state_and_continuous_audio() {
    rejected_edit_preserves_state(
        Command::InsertEffect(float_core::InsertEffect {
            track: TrackId::from_uuid(uuid::Uuid::from_u128(0xb002)),
            instance: InstanceId::from_uuid(uuid::Uuid::from_u128(0xd020)),
            plugin_id: "clap:dev.floatdaw.self-eq".into(),
            at: 1,
        }),
        "foreign processor",
    );
}
