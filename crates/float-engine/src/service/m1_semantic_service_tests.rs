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

#[test]
fn m1_service_rejects_bypass_without_changing_default_constructor() {
    let (project, media, _, _, _) = production_fixture(true);
    assert!(EngineService::new(CommandBus::new(project.clone()), media.clone(), 16).is_ok());
    assert!(matches!(
        EngineService::new_with_strict_supported_profile(CommandBus::new(project), media, 16),
        Err(EngineServiceError::Graph(
            GraphCompileError::UnsupportedProfile {
                feature: "bypassed processor",
                ..
            }
        ))
    ));
}

#[test]
fn m1_service_branched_stereo_offline_and_serial_callback() {
    let (project, media, _, _, _) = production_fixture(false);
    let source = media.values().next().unwrap().samples().to_vec();
    let mut service =
        EngineService::new_with_strict_supported_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let mut expected = vec![0.0; 2048];
    let latency = [128_u32, 64, 256]
        .into_iter()
        .map(|frames| {
            let limiter = float_dsp::Limiter::new(48_000);
            assert!(limiter.set_parameter("lookahead_ms", f64::from(frames) * 1000.0 / 48_000.0));
            limiter.latency_samples() as usize
        })
        .sum::<usize>();
    for frame in latency..1024 {
        for channel in 0..2 {
            expected[frame * 2 + channel] = source[(frame - latency) * 2 + channel] * 3.0;
        }
    }
    assert_eq!(service.render_current(0, 1024).unwrap().samples, expected);
    let cache = service.offline_graph.lock().unwrap();
    let graph = &cache.as_ref().unwrap().graph;
    assert!(graph.semantic_contract_for_test());
    assert_eq!(graph.render_audit().endpoint_lag_frames, Some(448));
    assert_eq!(latency, 448);
    drop(cache);
    assert!(service.set_plugin_block_frames(512).unwrap());
    assert_eq!(service.render_current(0, 1024).unwrap().samples, expected);
    let (unsupported, _, _, _, _) = production_fixture(true);
    assert!(matches!(
        service.render_project(&unsupported, 0, 1024),
        Err(EngineServiceError::Graph(
            GraphCompileError::UnsupportedProfile {
                feature: "bypassed processor",
                ..
            }
        ))
    ));
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut actual = vec![0.0; 2048];
    rt.process(&mut actual);
    let active = rt
        .active_graph_for_test()
        .expect("callback installed a graph");
    assert!(active.semantic_contract_for_test());
    let published = service.runtime.published_graph_for_test();
    assert!(std::ptr::eq(active, &*published));
    assert_eq!(actual, expected);
}

#[test]
fn m1_service_rejects_active_automation() {
    let (project, media, a, _, _) = production_fixture(false);
    let lane = float_core::AutomationLane::new(
        float_core::AutomationLaneId::from_uuid(uuid::Uuid::from_u128(0xb00b)),
        float_core::AutomationTarget::TrackFader { track: a },
        float_core::AutomationTimebase::Musical,
    );
    let mut tracks = project.tracks().to_vec();
    let track = &tracks[0];
    tracks[0] = Track::from_parts(
        track.id(),
        track.kind(),
        track.name(),
        track.clips().to_vec(),
        track.chain().to_vec(),
        vec![lane],
        TrackMixState {
            volume: track.volume(),
            pan: track.pan(),
            mute: track.mute(),
            solo: track.solo(),
        },
    );
    let project = Project::new(
        project.meta().clone(),
        tracks,
        project.mixer().clone(),
        project.pool().to_vec(),
    )
    .unwrap();
    assert!(EngineService::new(CommandBus::new(project.clone()), media.clone(), 16).is_ok());
    assert!(matches!(
        EngineService::new_with_strict_supported_profile(CommandBus::new(project), media, 16),
        Err(EngineServiceError::Graph(
            GraphCompileError::UnsupportedProfile {
                feature: "active automation",
                ..
            }
        ))
    ));
}

#[test]
fn m1_service_rejects_plugin_port_routes() {
    let (project, media, _, _, _) = production_fixture(false);
    let mut sends = project.mixer().sends().to_vec();
    sends[0].source_output = Some(float_core::PluginBusPort {
        instance: InstanceId::from_uuid(uuid::Uuid::from_u128(0xb006)),
        bus: 0,
    });
    let mixer = MixerState::with_sends(project.mixer().master_track(), sends);
    let project = Project::new(
        project.meta().clone(),
        project.tracks().to_vec(),
        mixer,
        project.pool().to_vec(),
    )
    .unwrap();
    assert!(matches!(
        EngineService::new_with_strict_supported_profile(CommandBus::new(project), media, 16),
        Err(EngineServiceError::Graph(
            GraphCompileError::UnsupportedProfile {
                feature: "plugin port route",
                ..
            }
        ))
    ));
}

#[test]
fn m1_service_muted_pre_fader_send_preserves_legacy_behavior() {
    let (project, media, _, _, _) = production_fixture(false);
    let mut tracks = project.tracks().to_vec();
    let track = &tracks[0];
    tracks[0] = Track::from_parts(
        track.id(),
        track.kind(),
        track.name(),
        track.clips().to_vec(),
        track.chain().to_vec(),
        track.automation().to_vec(),
        TrackMixState {
            volume: track.volume(),
            pan: track.pan(),
            mute: true,
            solo: track.solo(),
        },
    );
    let mut sends = project.mixer().sends().to_vec();
    sends[0].pre_fader = true;
    let mixer = MixerState::with_sends(project.mixer().master_track(), sends);
    let project = Project::new(
        project.meta().clone(),
        tracks,
        mixer,
        project.pool().to_vec(),
    )
    .unwrap();
    let source = media.values().next().unwrap().samples().to_vec();
    let service =
        EngineService::new_with_strict_supported_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let latency = [128_u32, 64, 256]
        .into_iter()
        .map(|frames| {
            let limiter = float_dsp::Limiter::new(48_000);
            assert!(limiter.set_parameter("lookahead_ms", f64::from(frames) * 1000.0 / 48_000.0));
            limiter.latency_samples() as usize
        })
        .sum::<usize>();
    let mut expected = vec![0.0; 2048];
    for frame in latency..1024 {
        for channel in 0..2 {
            expected[frame * 2 + channel] = source[(frame - latency) * 2 + channel] * 2.0;
        }
    }
    assert_eq!(service.render_current(0, 1024).unwrap().samples, expected);
}

#[test]
fn m1_service_rebuild_rejects_bypass_and_foreign_processor() {
    let (project, media, track, _, _) = production_fixture(false);
    let source = media.values().next().unwrap().samples().to_vec();
    let latency = [128_u32, 64, 256]
        .into_iter()
        .map(|frames| {
            let limiter = float_dsp::Limiter::new(48_000);
            assert!(limiter.set_parameter("lookahead_ms", f64::from(frames) * 1000.0 / 48_000.0));
            limiter.latency_samples() as usize
        })
        .sum::<usize>();
    assert_eq!(latency, 448);
    let mut expected = vec![0.0; 2048];
    for frame in latency..1024 {
        for channel in 0..2 {
            expected[frame * 2 + channel] = source[(frame - latency) * 2 + channel] * 3.0;
        }
    }
    let mut service = EngineService::new_with_strict_supported_profile(
        CommandBus::new(project.clone()),
        media.clone(),
        16,
    )
    .unwrap();
    assert!(service.set_plugin_block_frames(512).unwrap());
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
    assert_eq!(service.project().tracks()[0].name(), "renamed");
    service.undo(&policy, true).unwrap();
    assert_eq!(service.project().tracks()[0].name(), "A");
    assert!(service.bus.history_cursor() < service.bus.history().len());
    let revision = service.bus.revision();
    let serialized =
        float_persist::serialize_project_json(service.project(), revision, "test").unwrap();
    let history = service.bus.history().to_vec();
    let cursor = service.bus.history_cursor();
    let generation = service.runtime.graph_generation();
    let parameters = service.runtime.plugin_parameters();
    let buses = service.runtime.plugin_bus_descriptors();
    let before = service.render_current(0, 1024).unwrap().samples;
    assert!(before.iter().any(|sample| *sample != 0.0));
    assert_eq!(before, expected);
    let offline_plan = service
        .offline_graph
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .graph
        .render_audit()
        .latency_plan_bytes;
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut playback_before = vec![0.0; 2048];
    rt.process(&mut playback_before);
    assert_eq!(playback_before, expected);
    assert!(
        playback_before
            .chunks_exact(2)
            .any(|frame| frame[0] != 0.0 && frame[1] != 0.0)
    );
    let published_before = service.runtime.published_graph_for_test();
    assert!(std::ptr::eq(
        rt.active_graph_for_test().unwrap(),
        &*published_before
    ));
    assert!(published_before.semantic_contract_for_test());
    let published_generation = published_before.generation();
    let published_semantic = published_before.semantic_bytes_for_test();
    let published_plan = published_before.latency_plan_bytes_for_test();
    let result = service.apply_batch(
        Batch::new(
            "bypass",
            vec![Command::SetEffectEnabled(float_core::SetEffectEnabled {
                instance: InstanceId::from_uuid(uuid::Uuid::from_u128(0xb006)),
                enabled: false,
            })],
        ),
        service_user_context(1, policy.clone()).with_confirmation(true),
    );
    assert!(
        matches!(
            result,
            Err(EngineServiceError::Graph(
                GraphCompileError::UnsupportedProfile {
                    feature: "bypassed processor",
                    ..
                }
            ))
        ),
        "unexpected bypass result: {result:?}"
    );
    assert_eq!(
        float_persist::serialize_project_json(service.project(), service.bus.revision(), "test")
            .unwrap(),
        serialized
    );
    let published_after = service.runtime.published_graph_for_test();
    assert!(std::ptr::eq(&*published_before, &*published_after));
    assert!(std::ptr::eq(
        rt.active_graph_for_test().unwrap(),
        &*published_after
    ));
    assert_eq!(published_after.generation(), published_generation);
    assert!(published_after.semantic_contract_for_test());
    assert_eq!(
        published_after.semantic_bytes_for_test(),
        published_semantic
    );
    assert_eq!(
        published_after.latency_plan_bytes_for_test(),
        published_plan
    );
    assert!(service.transport().seek(0));
    let mut playback_after = vec![0.0; 2048];
    rt.process(&mut playback_after);
    assert_eq!(playback_after, expected);
    assert_eq!(playback_after, playback_before);
    assert_eq!(service.bus.revision(), revision);
    assert_eq!(service.bus.history(), history);
    assert_eq!(service.bus.history_cursor(), cursor);
    assert_eq!(service.runtime.graph_generation(), generation);
    assert!(Arc::ptr_eq(
        &service.runtime.plugin_parameters(),
        &parameters
    ));
    assert_eq!(service.runtime.plugin_bus_descriptors(), buses);
    assert_eq!(service.render_current(0, 1024).unwrap().samples, before);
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
    service.undo(&policy, true).unwrap();
    assert_eq!(service.project().tracks()[0].name(), "A");
    let mut tracks = project.tracks().to_vec();
    let track = &tracks[0];
    let foreign = EffectInstance::new(
        InstanceId::from_uuid(uuid::Uuid::from_u128(0xb00c)),
        PluginId {
            backend: PluginBackendKind::Clap,
            id: "dev.floatdaw.self-eq".into(),
        },
        "foreign",
        0,
    );
    tracks[0] = Track::from_parts(
        track.id(),
        track.kind(),
        track.name(),
        track.clips().to_vec(),
        vec![foreign],
        track.automation().to_vec(),
        TrackMixState {
            volume: track.volume(),
            pan: track.pan(),
            mute: track.mute(),
            solo: track.solo(),
        },
    );
    let foreign_project = Project::new(
        project.meta().clone(),
        tracks,
        project.mixer().clone(),
        project.pool().to_vec(),
    )
    .unwrap();
    assert!(matches!(
        service.render_project(&foreign_project, 0, 1024),
        Err(EngineServiceError::Graph(
            GraphCompileError::UnsupportedProfile {
                feature: "foreign processor",
                ..
            }
        ))
    ));
    assert!(matches!(
        EngineService::new_with_strict_supported_profile(
            CommandBus::new(foreign_project),
            media,
            16
        ),
        Err(EngineServiceError::Graph(
            GraphCompileError::UnsupportedProfile {
                feature: "foreign processor",
                ..
            }
        ))
    ));
}

#[test]
fn m1_strict_effect_preview_rejected_before_mutation() {
    let (project, media, _, _, _) = production_fixture(false);
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xb006));
    let legacy = EngineService::new(CommandBus::new(project.clone()), media.clone(), 16).unwrap();
    assert!(legacy.preview_effect_parameter(instance, "ceiling_db", -6.0));
    let mut strict =
        EngineService::new_with_strict_supported_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let before = strict.render_current(0, 1024).unwrap().samples;
    let accepted = strict.preview_effect_parameter(instance, "ceiling_db", -6.0);
    strict.transport().play();
    let mut rt = strict.take_rt_processor().unwrap();
    let mut actual = vec![0.0; 2048];
    rt.process(&mut actual);
    assert!(!accepted);
    assert_eq!(actual, before);
}

#[test]
fn m1_strict_track_preview_rejected_before_mutation() {
    let (project, media, track, _, _) = production_fixture(false);
    let value = TrackParam::Volume(Db::new(-6.0).unwrap());
    let legacy = EngineService::new(CommandBus::new(project.clone()), media.clone(), 16).unwrap();
    assert!(legacy.preview_track_param(track, &value));
    let mut strict =
        EngineService::new_with_strict_supported_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let before = strict.render_current(0, 1024).unwrap().samples;
    let accepted = strict.preview_track_param(track, &value);
    strict.transport().play();
    let mut rt = strict.take_rt_processor().unwrap();
    let mut actual = vec![0.0; 2048];
    rt.process(&mut actual);
    assert!(!accepted);
    assert_eq!(actual, before);
}

fn m1_parameter_events(track: TrackId) -> [crate::BlockEvent; 2] {
    [
        crate::BlockEvent {
            sample_offset: 0,
            event: crate::RtEvent::SetParam {
                track,
                parameter: crate::RtTrackParameter::GainDb,
                value: -6.0,
                write: Some(crate::AutomationWrite::Touch),
            },
        },
        crate::BlockEvent {
            sample_offset: 0,
            event: crate::RtEvent::SetPluginParam {
                instance: InstanceId::from_uuid(uuid::Uuid::from_u128(0xb006)),
                parameter: crate::RtPluginParameter::from_builtin_id("ceiling_db").unwrap(),
                value: -6.0,
                write: crate::AutomationWrite::Touch,
            },
        },
    ]
}

#[test]
fn m1_strict_direct_sender_rejects_parameter_events() {
    let (project, media, track, _, _) = production_fixture(false);
    let mut legacy =
        EngineService::new(CommandBus::new(project.clone()), media.clone(), 16).unwrap();
    for event in m1_parameter_events(track) {
        assert_eq!(legacy.event_sender().send(1024, event), Ok(()));
    }
    let mut strict =
        EngineService::new_with_strict_supported_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let before = strict.render_current(0, 1024).unwrap().samples;
    let slots = strict.event_sender().available_slots();
    for event in m1_parameter_events(track) {
        assert_eq!(
            strict.event_sender().send(0, event),
            Err(crate::EventQueueError::UnsupportedProfile)
        );
        assert_eq!(strict.event_sender().available_slots(), slots);
    }
    strict.transport().play();
    let mut rt = strict.take_rt_processor().unwrap();
    let mut actual = vec![0.0; 2048];
    rt.process(&mut actual);
    assert_eq!(actual, before);
}

#[test]
fn m1_strict_thread_sender_rejects_parameter_events() {
    let (project, media, track, _, _) = production_fixture(false);
    let legacy = EngineService::new(CommandBus::new(project.clone()), media.clone(), 16).unwrap();
    let (legacy, legacy_rt) = EngineServiceThread::spawn(legacy).unwrap();
    for event in m1_parameter_events(track) {
        assert!(legacy.send_event(1024, event).is_ok());
    }
    drop(legacy_rt);
    legacy.shutdown_shared().unwrap();
    let strict =
        EngineService::new_with_strict_supported_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let before = strict.render_current(0, 1024).unwrap().samples;
    let (service, mut rt) = EngineServiceThread::spawn(strict).unwrap();
    for event in m1_parameter_events(track) {
        assert!(matches!(
            service.send_event(1024, event),
            Err(EngineServiceThreadError::Service(
                EngineServiceError::Event(crate::EventQueueError::UnsupportedProfile)
            ))
        ));
    }
    service.transport().play();
    let mut actual = vec![0.0; 2048];
    rt.process(&mut actual);
    drop(rt);
    service.shutdown_shared().unwrap();
    assert_eq!(actual, before);
}

#[test]
fn m1_strict_automation_preview_rejected_without_queue_mutation() {
    let (project, media, track, _, _) = production_fixture(false);
    let mut strict =
        EngineService::new_with_strict_supported_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let slots = strict.event_sender().available_slots();
    for end in [false, true] {
        assert!(
            !strict
                .preview_automation_value(AutomationTarget::TrackFader { track }, -6.0, end)
                .unwrap()
        );
        assert_eq!(strict.event_sender().available_slots(), slots);
    }
}
