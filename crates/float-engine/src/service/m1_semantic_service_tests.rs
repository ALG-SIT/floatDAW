//! Service entry points retain the explicit static semantic profile.

mod music_builtin_cycle_tests;
mod music_essential_automation_tests;
mod music_multicore_tests;
mod ordinary_automation_tests;
mod ordinary_editing_tests;
mod ordinary_flow_tests;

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

fn track_fader_fixture() -> (Project, PlaybackMedia, TrackId, Vec<f32>) {
    let (project, _, a, _, _) = production_fixture(false);
    let media_id = project.pool()[0].id();
    let source: Vec<f32> = (0..1024)
        .flat_map(|i| {
            [
                0.01 + (i % 17) as f32 * 0.0001,
                -0.02 - (i % 23) as f32 * 0.0001,
            ]
        })
        .collect();
    let media = PlaybackMedia::from([(
        media_id,
        MediaBuffer::new(Arc::<[f32]>::from(source.clone()), 2, 48_000).unwrap(),
    )]);
    let points = [(0, 0.0), (37, 0.5), (149, 1.0)];
    let lane = float_core::AutomationLane::new(
        float_core::AutomationLaneId::from_uuid(uuid::Uuid::from_u128(0xb00c)),
        float_core::AutomationTarget::TrackFader { track: a },
        float_core::AutomationTimebase::AbsoluteSample,
    );
    let mut lane_json = serde_json::to_value(lane).unwrap();
    lane_json["points"] =
        serde_json::to_value(points.map(|(frame, value)| float_core::AutomationPoint {
            at: ClipPlacement::Absolute {
                start: SampleTime::new(frame).unwrap(),
            },
            value,
            curve: float_core::CurveShape::Hold,
        }))
        .unwrap();
    let lane = serde_json::from_value(lane_json).unwrap();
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
    (project, media, a, source)
}

#[test]
fn m1_semantic_track_fader_public_waveform() {
    let (project, media, _, source) = track_fader_fixture();
    let points = [(0, 0.0), (37, 0.5), (149, 1.0)];
    let mut service =
        EngineService::new_with_semantic_track_fader_profile(CommandBus::new(project), media, 16)
            .expect("semantic TrackFader profile must accept active automation");
    let mut expected = vec![0.0; 2048];
    let mut wrong_render_time = vec![0.0; 2048];
    for frame in 448..1024 {
        let content = frame - 448;
        let db = points
            .iter()
            .rev()
            .find(|(at, _)| *at <= content as i64)
            .unwrap()
            .1;
        let gain = 10.0_f64.powf(db / 20.0) as f32;
        for channel in 0..2 {
            let sample = source[content * 2 + channel];
            // The dry route and the two post-fader routes are summed separately;
            // their floating-point addition order can differ from this expression.
            expected[frame * 2 + channel] = sample * (1.0 + 2.0 * gain);
            let wrong_db = points
                .iter()
                .rev()
                .find(|(at, _)| *at <= frame as i64)
                .unwrap()
                .1;
            let wrong_gain = 10.0_f64.powf(wrong_db / 20.0) as f32;
            wrong_render_time[frame * 2 + channel] = sample * (1.0 + 2.0 * wrong_gain);
        }
    }
    assert_eq!(expected.len(), 2048);
    assert_eq!(wrong_render_time.len(), expected.len());
    assert!(
        expected
            .iter()
            .zip(&wrong_render_time)
            .any(|(a, b)| (a - b).abs() > 1.0e-6)
    );
    let offline = service.render_current(0, 1024).unwrap().samples;
    assert!(service.set_plugin_block_frames(512).unwrap());
    let rebuilt = service.render_current(0, 1024).unwrap().samples;
    let cache = service.offline_graph.lock().unwrap();
    let graph = &cache.as_ref().unwrap().graph;
    assert!(graph.semantic_contract_for_test());
    assert_eq!(graph.render_audit().endpoint_lag_frames, Some(448));
    drop(cache);
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut actual = vec![0.0; 2048];
    for block in actual.chunks_mut(128) {
        rt.process(block);
    }
    let active = rt.active_graph_for_test().unwrap();
    assert!(active.semantic_contract_for_test());
    assert_eq!(active.render_audit().endpoint_lag_frames, Some(448));
    let published = service.runtime.published_graph_for_test();
    assert!(std::ptr::eq(active, &*published));
    for (label, samples) in [("offline", offline), ("rebuilt", rebuilt), ("rt", actual)] {
        assert_eq!(samples.len(), expected.len(), "{label} sample count");
        for (i, (actual, expected)) in samples.iter().zip(&expected).enumerate() {
            assert!(
                (actual - expected).abs() <= 1.0e-6,
                "{label} sample {i}: expected {expected}, got {actual}"
            );
        }
    }
}

fn project_with_lanes(
    project: &Project,
    index: usize,
    lanes: Vec<float_core::AutomationLane>,
) -> Result<Project, float_core::ProjectError> {
    let mut tracks = project.tracks().to_vec();
    let track = &tracks[index];
    tracks[index] = Track::from_parts(
        track.id(),
        track.kind(),
        track.name(),
        track.clips().to_vec(),
        track.chain().to_vec(),
        lanes,
        TrackMixState {
            volume: track.volume(),
            pan: track.pan(),
            mute: track.mute(),
            solo: track.solo(),
        },
    );
    Project::new(
        project.meta().clone(),
        tracks,
        project.mixer().clone(),
        project.pool().to_vec(),
    )
}

fn test_lane(id: u128, target: AutomationTarget) -> float_core::AutomationLane {
    float_core::AutomationLane::new(
        float_core::AutomationLaneId::from_uuid(uuid::Uuid::from_u128(id)),
        target,
        float_core::AutomationTimebase::Musical,
    )
}

#[test]
fn m1_semantic_track_fader_rejects_unsupported_lanes_and_loop() {
    let (base, media, a, dry, bus) = production_fixture(false);
    let master = base.mixer().master_track().unwrap();
    let processor = &base.tracks()[0].chain()[0];
    let cases = [
        (0, AutomationTarget::TrackPan { track: a }),
        (
            0,
            AutomationTarget::Plugin {
                instance_id: processor.id(),
                stable_slot_id: String::new(),
                plugin_id: processor.plugin_id().clone(),
                param_id: "ceiling_db".into(),
            },
        ),
        (2, AutomationTarget::TrackFader { track: bus }),
        (3, AutomationTarget::TrackFader { track: master }),
        (0, AutomationTarget::TrackFader { track: dry }),
    ];
    for (index, target) in cases {
        // Core validation and the profile guard are separate boundaries.
        let project = project_with_lanes(&base, index, vec![test_lane(0xc001, target)])
            .expect("fixture must pass Core validation");
        assert!(matches!(
            EngineService::new_with_semantic_track_fader_profile(
                CommandBus::new(project),
                media.clone(),
                16
            ),
            Err(EngineServiceError::Graph(
                GraphCompileError::UnsupportedProfile {
                    feature: "active automation",
                    ..
                }
            ))
        ));
    }
    let project = project_with_lanes(
        &base,
        0,
        vec![
            test_lane(0xc002, AutomationTarget::TrackFader { track: a }),
            test_lane(0xc003, AutomationTarget::TrackPan { track: a }),
        ],
    )
    .expect("two lanes pass Core validation");
    assert!(matches!(
        EngineService::new_with_semantic_track_fader_profile(
            CommandBus::new(project),
            media.clone(),
            16
        ),
        Err(EngineServiceError::Graph(
            GraphCompileError::UnsupportedProfile {
                feature: "active automation",
                ..
            }
        ))
    ));
    let two_faders = project_with_lanes(
        &base,
        0,
        vec![test_lane(0xc005, AutomationTarget::TrackFader { track: a })],
    )
    .unwrap();
    let two_faders = project_with_lanes(
        &two_faders,
        1,
        vec![test_lane(
            0xc006,
            AutomationTarget::TrackFader { track: dry },
        )],
    )
    .expect("two own Audio fader lanes pass Core validation");
    assert!(matches!(
        EngineService::new_with_semantic_track_fader_profile(
            CommandBus::new(two_faders),
            media.clone(),
            16
        ),
        Err(EngineServiceError::Graph(
            GraphCompileError::UnsupportedProfile {
                feature: "active automation",
                ..
            }
        ))
    ));
    let (project, _, _, _) = track_fader_fixture();
    let looped = Project::with_project_state(
        project.meta().clone(),
        project.tracks().to_vec(),
        project.mixer().clone(),
        project.pool().to_vec(),
        project.markers().to_vec(),
        project.creative_intents().to_vec(),
        float_core::LoopRegion::new(true, 0, 1024).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        EngineService::new_with_semantic_track_fader_profile(
            CommandBus::new(looped),
            media.clone(),
            16
        ),
        Err(EngineServiceError::Graph(
            GraphCompileError::UnsupportedProfile {
                feature: "loop",
                ..
            }
        ))
    ));
    let mut lanes = project.tracks()[0].automation().to_vec();
    lanes.push(float_core::AutomationLane::placeholder(
        float_core::AutomationLaneId::from_uuid(uuid::Uuid::from_u128(0xc004)),
    ));
    let inactive = project_with_lanes(&project, 0, lanes).unwrap();
    assert!(
        EngineService::new_with_semantic_track_fader_profile(CommandBus::new(inactive), media, 16)
            .is_ok()
    );
}

#[test]
fn m1_semantic_track_fader_rejected_edit_preserves_published_state() {
    let (project, media, track, source) = track_fader_fixture();
    let mut service =
        EngineService::new_with_semantic_track_fader_profile(CommandBus::new(project), media, 16)
            .unwrap();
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
    let before = service.render_current(0, 1024).unwrap().samples;
    let mut expected = vec![0.0; 2048];
    for frame in 448..1024 {
        let content = frame - 448;
        let db = if content >= 149 {
            1.0
        } else if content >= 37 {
            0.5
        } else {
            0.0
        };
        let gain = 10.0_f64.powf(db / 20.0) as f32;
        for channel in 0..2 {
            expected[frame * 2 + channel] = source[content * 2 + channel] * (1.0 + 2.0 * gain);
        }
    }
    assert!(expected.iter().any(|sample| *sample != 0.0));
    assert_eq!(expected.len(), 2048);
    assert_eq!(before.len(), expected.len());
    for (actual, expected) in before.iter().zip(&expected) {
        assert!((actual - expected).abs() <= 1.0e-6);
    }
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
    assert_eq!(playback_before, before);
    let published = service.runtime.published_graph_for_test();
    assert!(std::ptr::eq(
        rt.active_graph_for_test().unwrap(),
        &*published
    ));
    assert!(published.semantic_contract_for_test());
    let semantic = published.semantic_bytes_for_test();
    let plan = published.latency_plan_bytes_for_test();
    let result = service.apply_batch(
        Batch::new(
            "pan automation",
            vec![Command::AddAutomationPoint(
                float_core::AddAutomationPoint {
                    target: format!("track:{}:pan", track.as_uuid()),
                    at: ClipPlacement::Absolute {
                        start: SampleTime::ZERO,
                    },
                    value: 0.5,
                    curve: None,
                },
            )],
        ),
        service_user_context(1, policy.clone()).with_confirmation(true),
    );
    assert!(
        matches!(
            result,
            Err(EngineServiceError::Graph(
                GraphCompileError::UnsupportedProfile {
                    feature: "active automation",
                    ..
                }
            ))
        ),
        "{result:?}"
    );
    assert_eq!(
        float_persist::serialize_project_json(service.project(), service.bus.revision(), "test")
            .unwrap(),
        serialized
    );
    assert_eq!(service.bus.revision(), revision);
    assert_eq!(service.bus.history(), history);
    assert_eq!(service.bus.history_cursor(), cursor);
    let after = service.runtime.published_graph_for_test();
    assert!(std::ptr::eq(&*published, &*after));
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*after));
    assert!(after.semantic_contract_for_test());
    assert_eq!(after.semantic_bytes_for_test(), semantic);
    assert_eq!(after.latency_plan_bytes_for_test(), plan);
    let rerender = service.render_current(0, 1024).unwrap().samples;
    assert_eq!(rerender.len(), 2048);
    assert_eq!(rerender, before);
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
    // The next callback continues at render frame 1024; presentation lags by 448.
    let mut continuation = vec![0.0; 2048];
    for local_frame in 0..1024 {
        let content = 1024 + local_frame - 448;
        if content < 1024 {
            let db = if content >= 149 {
                1.0
            } else if content >= 37 {
                0.5
            } else {
                0.0
            };
            let gain = 10.0_f64.powf(db / 20.0) as f32;
            for channel in 0..2 {
                continuation[local_frame * 2 + channel] =
                    source[content * 2 + channel] * (1.0 + 2.0 * gain);
            }
        }
    }
    assert!(continuation[..448 * 2].iter().all(|sample| *sample != 0.0));
    assert!(continuation[448 * 2..].iter().all(|sample| *sample == 0.0));
    assert_eq!(continuation.len(), 2048);
    assert_eq!(playback_before.len(), continuation.len());
    assert!(
        playback_before
            .iter()
            .zip(&continuation)
            .any(|(old, expected)| (old - expected).abs() > 1.0e-6)
    );
    let mut playback_after = vec![0.0; 2048];
    rt.process(&mut playback_after);
    assert_eq!(playback_after.len(), continuation.len());
    for (i, (actual, expected)) in playback_after.iter().zip(&continuation).enumerate() {
        assert!(
            (actual - expected).abs() <= 1.0e-6,
            "continuation sample {i}: expected {expected}, got {actual}"
        );
    }
    service.redo(&policy, true).unwrap();
    assert_eq!(service.project().tracks()[0].name(), "renamed");
}

#[test]
fn m1_semantic_track_fader_preview_and_direct_events_are_fenced() {
    let (project, media, track, _) = track_fader_fixture();
    let mut service =
        EngineService::new_with_semantic_track_fader_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let before = service.render_current(0, 1024).unwrap().samples;
    assert_eq!(before.len(), 2048);
    service.capture_touched_instances = Some(std::collections::HashSet::new());
    let slots = service.event_sender().available_slots();
    assert!(!service.preview_track_param(track, &TrackParam::Volume(Db::new(-6.0).unwrap())));
    assert!(!service.preview_effect_parameter(
        InstanceId::from_uuid(uuid::Uuid::from_u128(0xb006)),
        "ceiling_db",
        -6.0
    ));
    for end in [false, true] {
        assert!(
            !service
                .preview_automation_value(AutomationTarget::TrackFader { track }, -6.0, end)
                .unwrap()
        );
    }
    for event in m1_parameter_events(track) {
        assert_eq!(
            service.event_sender().send(0, event),
            Err(crate::EventQueueError::UnsupportedProfile)
        );
        assert_eq!(service.event_sender().available_slots(), slots);
    }
    assert!(
        service
            .capture_touched_instances
            .as_ref()
            .unwrap()
            .is_empty()
    );
    assert_eq!(service.event_sender().available_slots(), slots);
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut actual = vec![0.0; 2048];
    rt.process(&mut actual);
    assert_eq!(actual.len(), 2048);
    assert_eq!(actual, before);
}

#[test]
fn m1_semantic_multi_track_fader_public_waveform() {
    let (project, mut media, _, mut source) = track_fader_fixture();
    source.extend_from_within(..);
    let a_media = project.pool()[0].id();
    media.insert(
        a_media,
        MediaBuffer::new(Arc::<[f32]>::from(source.clone()), 2, 48_000).unwrap(),
    );
    let dry = project.tracks()[1].id();
    let lane = test_lane(0xb0ff, AutomationTarget::TrackFader { track: dry });
    let mut json = serde_json::to_value(lane).unwrap();
    json["timebase"] =
        serde_json::to_value(float_core::AutomationTimebase::AbsoluteSample).unwrap();
    json["points"] =
        serde_json::to_value([(0, -3.0), (73, -1.0), (211, 0.25)].map(|(frame, value)| {
            float_core::AutomationPoint {
                at: ClipPlacement::Absolute {
                    start: SampleTime::new(frame).unwrap(),
                },
                value,
                curve: float_core::CurveShape::Hold,
            }
        }))
        .unwrap();
    let project =
        project_with_lanes(&project, 1, vec![serde_json::from_value(json).unwrap()]).unwrap();
    let dry_media = MediaId::from_uuid(uuid::Uuid::from_u128(0xb100));
    let dry_source: Vec<f32> = (0..2048)
        .flat_map(|i| {
            [
                0.006 + (i % 31) as f32 * 0.00007,
                0.009 - (i % 19) as f32 * 0.00009,
            ]
        })
        .collect();
    media.insert(
        dry_media,
        MediaBuffer::new(Arc::<[f32]>::from(dry_source.clone()), 2, 48_000).unwrap(),
    );
    let clip = Clip::new(
        ClipId::from_uuid(dry.as_uuid()),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(2048).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(dry_media, SampleTime::ZERO, 2048, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let mut tracks = project.tracks().to_vec();
    let t = &tracks[0];
    let a_clip = Clip::new(
        ClipId::from_uuid(t.id().as_uuid()),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(2048).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(a_media, SampleTime::ZERO, 2048, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    tracks[0] = Track::from_parts(
        t.id(),
        t.kind(),
        t.name(),
        vec![a_clip],
        t.chain().to_vec(),
        t.automation().to_vec(),
        TrackMixState::default(),
    );
    let t = &tracks[1];
    tracks[1] = Track::from_parts(
        t.id(),
        t.kind(),
        t.name(),
        vec![clip],
        t.chain().to_vec(),
        t.automation().to_vec(),
        TrackMixState::default(),
    );
    let mut pool = project.pool().to_vec();
    pool.push(MediaAsset::new(
        dry_media,
        None,
        "media/proxy/dry.wav",
        "dry",
        MediaStorageMode::ProxyOnlyRecovered,
    ));
    let project = Project::new(
        project.meta().clone(),
        tracks,
        project.mixer().clone(),
        pool,
    )
    .unwrap();
    assert!(
        EngineService::new_with_semantic_track_fader_profile(
            CommandBus::new(project.clone()),
            media.clone(),
            16
        )
        .is_err()
    );
    let mut service = EngineService::new_with_semantic_multi_track_fader_profile(
        CommandBus::new(project),
        media,
        16,
    )
    .expect("independent fader lanes on distinct Audio tracks are admitted");
    let mut expected = vec![0.0; 2048];
    let mut wrong_shared = expected.clone();
    let mut wrong_swapped = expected.clone();
    let mut wrong_render_time = expected.clone();
    let a_gain = |n: usize| {
        10.0_f64.powf(
            (if n < 37 {
                0.0
            } else if n < 149 {
                0.5
            } else {
                1.0
            }) / 20.0,
        ) as f32
    };
    let b_gain = |n: usize| {
        10.0_f64.powf(
            (if n < 73 {
                -3.0
            } else if n < 211 {
                -1.0
            } else {
                0.25
            }) / 20.0,
        ) as f32
    };
    for frame in 448..1024 {
        let content = frame - 448;
        for channel in 0..2 {
            let i = frame * 2 + channel;
            let a = source[content * 2 + channel];
            let b = dry_source[content * 2 + channel];
            expected[i] = 2.0 * a * a_gain(content) + b * b_gain(content);
            wrong_shared[i] = 2.0 * a * a_gain(content) + b * a_gain(content);
            wrong_swapped[i] = 2.0 * a * b_gain(content) + b * a_gain(content);
            wrong_render_time[i] = 2.0 * a * a_gain(frame) + b * b_gain(frame);
        }
    }
    for wrong in [&wrong_shared, &wrong_swapped, &wrong_render_time] {
        assert_eq!(wrong.len(), expected.len());
        assert!(
            expected
                .iter()
                .zip(wrong)
                .any(|(a, b)| (a - b).abs() > 1.0e-6)
        );
    }
    assert!(
        service
            .runtime
            .published_graph_for_test()
            .multi_track_fader_contract_for_test()
    );
    let offline = service.render_current(0, 1024).unwrap().samples;
    {
        let cache = service.offline_graph.lock().unwrap();
        let graph = &cache.as_ref().unwrap().graph;
        assert!(graph.multi_track_fader_contract_for_test());
        assert_eq!(graph.render_audit().endpoint_lag_frames, Some(448));
    }
    assert!(service.set_plugin_block_frames(512).unwrap());
    let rebuilt = service.render_current(0, 1024).unwrap().samples;
    let cache = service.offline_graph.lock().unwrap();
    let graph = &cache.as_ref().unwrap().graph;
    assert!(graph.multi_track_fader_contract_for_test());
    assert_eq!(graph.render_audit().endpoint_lag_frames, Some(448));
    drop(cache);
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut actual = vec![0.0; 2048];
    for block in actual.chunks_mut(128) {
        rt.process(block);
    }
    for (label, samples) in [("offline", offline), ("rebuilt", rebuilt), ("rt", actual)] {
        assert_eq!(samples.len(), expected.len(), "{label} sample count");
        for (i, (actual, expected)) in samples.iter().zip(&expected).enumerate() {
            assert!(
                (actual - expected).abs() <= 1.0e-6,
                "{label} sample {i}: expected {expected}, got {actual}"
            );
        }
    }
    let active = rt.active_graph_for_test().unwrap();
    assert!(active.multi_track_fader_contract_for_test());
    let published = service.runtime.published_graph_for_test();
    assert!(std::ptr::eq(active, &*published));
    let prior_generation = active.generation();
    assert!(service.set_plugin_block_frames(256).unwrap());
    let newer = service.runtime.published_graph_for_test();
    assert!(newer.generation() > prior_generation);
    assert!(newer.multi_track_fader_contract_for_test());
    assert!(!std::ptr::eq(rt.active_graph_for_test().unwrap(), &*newer));
    // Allow the fresh route delay rings to fill while retained processors continue.
    // The 15 ms graph-swap declick also finishes after 720 frames at 48 kHz.
    let mut warmup = vec![0.0; 720 * 2];
    for block in warmup.chunks_mut(128) {
        rt.process(block);
    }
    let mut continued = vec![0.0; 304 * 2];
    for frame in 0..304 {
        let content = 1296 + frame;
        for channel in 0..2 {
            let i = frame * 2 + channel;
            continued[i] = 2.0 * source[content * 2 + channel] * a_gain(content)
                + dry_source[content * 2 + channel] * b_gain(content);
        }
    }
    assert_eq!(continued.len(), 304 * 2);
    let mut adopted_output = vec![0.0; 304 * 2];
    for block in adopted_output.chunks_mut(128) {
        rt.process(block);
    }
    let adopted = rt.active_graph_for_test().unwrap();
    assert!(std::ptr::eq(adopted, &*newer));
    assert_eq!(adopted.generation(), newer.generation());
    assert!(adopted.multi_track_fader_contract_for_test());
    assert_eq!(adopted_output.len(), continued.len());
    for (i, (actual, expected)) in adopted_output.iter().zip(&continued).enumerate() {
        assert!(
            (actual - expected).abs() <= 1.0e-6,
            "adopted sample {i}: {actual} != {expected}"
        );
    }
}

#[test]
fn m1_semantic_multi_track_admission_three_and_duplicate_empty_lanes() {
    let (base, media, a, dry, _) = production_fixture(false);
    let third = TrackId::from_uuid(uuid::Uuid::from_u128(0xb110));
    let mut tracks = base.tracks().to_vec();
    tracks.push(Track::from_parts(
        third,
        TrackKind::Audio,
        "third",
        Vec::new(),
        Vec::new(),
        vec![test_lane(
            0xb111,
            AutomationTarget::TrackFader { track: third },
        )],
        TrackMixState::default(),
    ));
    let project = Project::new(
        base.meta().clone(),
        tracks,
        base.mixer().clone(),
        base.pool().to_vec(),
    )
    .unwrap();
    let project = project_with_lanes(
        &project,
        0,
        vec![test_lane(0xb112, AutomationTarget::TrackFader { track: a })],
    )
    .unwrap();
    let project = project_with_lanes(
        &project,
        1,
        vec![test_lane(
            0xb113,
            AutomationTarget::TrackFader { track: dry },
        )],
    )
    .unwrap();
    assert!(
        EngineService::new_with_semantic_multi_track_fader_profile(
            CommandBus::new(project.clone()),
            media.clone(),
            16
        )
        .is_ok()
    );
    assert!(
        EngineService::new_with_semantic_track_fader_profile(
            CommandBus::new(project.clone()),
            media.clone(),
            16
        )
        .is_err()
    );
    let duplicate = project_with_lanes(
        &project,
        0,
        vec![
            test_lane(0xb114, AutomationTarget::TrackFader { track: a }),
            test_lane(0xb115, AutomationTarget::TrackFader { track: a }),
        ],
    )
    .unwrap();
    assert!(matches!(
        EngineService::new_with_semantic_multi_track_fader_profile(
            CommandBus::new(duplicate),
            media.clone(),
            16
        ),
        Err(EngineServiceError::Graph(
            GraphCompileError::UnsupportedProfile {
                feature: "active automation",
                ..
            }
        ))
    ));
    let nonempty = |id, track, value| {
        let mut lane =
            serde_json::to_value(test_lane(id, AutomationTarget::TrackFader { track })).unwrap();
        lane["timebase"] =
            serde_json::to_value(float_core::AutomationTimebase::AbsoluteSample).unwrap();
        lane["points"] = serde_json::to_value([float_core::AutomationPoint {
            at: ClipPlacement::Absolute {
                start: SampleTime::ZERO,
            },
            value,
            curve: float_core::CurveShape::Hold,
        }])
        .unwrap();
        serde_json::from_value(lane).unwrap()
    };
    let mut populated = project.clone();
    for (index, track, id, value) in [
        (0, a, 0xb120, 0.0),
        (1, dry, 0xb121, -3.0),
        (4, third, 0xb122, -6.0),
    ] {
        populated =
            project_with_lanes(&populated, index, vec![nonempty(id, track, value)]).unwrap();
    }
    let service = EngineService::new_with_semantic_multi_track_fader_profile(
        CommandBus::new(populated.clone()),
        media.clone(),
        16,
    )
    .unwrap();
    assert!(
        service
            .runtime
            .published_graph_for_test()
            .multi_track_fader_contract_for_test()
    );
    let rendered = service.render_current(0, 1024).unwrap().samples;
    assert!(rendered.iter().any(|sample| sample.abs() > 1.0e-6));
    let duplicate_nonempty = project_with_lanes(
        &populated,
        0,
        vec![nonempty(0xb123, a, 0.0), nonempty(0xb124, a, -3.0)],
    )
    .unwrap();
    assert!(matches!(
        EngineService::new_with_semantic_multi_track_fader_profile(
            CommandBus::new(duplicate_nonempty),
            media.clone(),
            16,
        ),
        Err(EngineServiceError::Graph(
            GraphCompileError::UnsupportedProfile {
                feature: "active automation",
                ..
            }
        ))
    ));
    let unsupported = project_with_lanes(
        &project,
        0,
        vec![test_lane(0xb116, AutomationTarget::TrackPan { track: a })],
    )
    .unwrap();
    assert!(matches!(
        EngineService::new_with_semantic_multi_track_fader_profile(
            CommandBus::new(unsupported),
            media,
            16
        ),
        Err(EngineServiceError::Graph(
            GraphCompileError::UnsupportedProfile {
                feature: "active automation",
                ..
            }
        ))
    ));
}

#[test]
fn m1_semantic_multi_track_rejected_edit_preserves_published_state() {
    let (project, media, track, source) = track_fader_fixture();
    let mut service = EngineService::new_with_semantic_multi_track_fader_profile(
        CommandBus::new(project),
        media,
        16,
    )
    .unwrap();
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
    let before = service.render_current(0, 1024).unwrap().samples;
    let mut expected = vec![0.0; 2048];
    for frame in 448..1024 {
        let content = frame - 448;
        let db = if content >= 149 {
            1.0
        } else if content >= 37 {
            0.5
        } else {
            0.0
        };
        let gain = 10.0_f64.powf(db / 20.0) as f32;
        for channel in 0..2 {
            expected[frame * 2 + channel] = source[content * 2 + channel] * (1.0 + 2.0 * gain);
        }
    }
    assert!(expected.iter().any(|sample| *sample != 0.0));
    assert_eq!(expected.len(), 2048);
    assert_eq!(before.len(), expected.len());
    for (actual, expected) in before.iter().zip(&expected) {
        assert!((actual - expected).abs() <= 1.0e-6);
    }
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
    assert_eq!(playback_before, before);
    let published = service.runtime.published_graph_for_test();
    assert!(std::ptr::eq(
        rt.active_graph_for_test().unwrap(),
        &*published
    ));
    assert!(published.semantic_contract_for_test());
    let semantic = published.semantic_bytes_for_test();
    let plan = published.latency_plan_bytes_for_test();
    let result = service.apply_batch(
        Batch::new(
            "pan automation",
            vec![Command::AddAutomationPoint(
                float_core::AddAutomationPoint {
                    target: format!("track:{}:pan", track.as_uuid()),
                    at: ClipPlacement::Absolute {
                        start: SampleTime::ZERO,
                    },
                    value: 0.5,
                    curve: None,
                },
            )],
        ),
        service_user_context(1, policy.clone()).with_confirmation(true),
    );
    assert!(
        matches!(
            result,
            Err(EngineServiceError::Graph(
                GraphCompileError::UnsupportedProfile {
                    feature: "active automation",
                    ..
                }
            ))
        ),
        "{result:?}"
    );
    assert_eq!(
        float_persist::serialize_project_json(service.project(), service.bus.revision(), "test")
            .unwrap(),
        serialized
    );
    assert_eq!(service.bus.revision(), revision);
    assert_eq!(service.bus.history(), history);
    assert_eq!(service.bus.history_cursor(), cursor);
    let after = service.runtime.published_graph_for_test();
    assert!(std::ptr::eq(&*published, &*after));
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*after));
    assert!(after.semantic_contract_for_test());
    assert_eq!(after.semantic_bytes_for_test(), semantic);
    assert_eq!(after.latency_plan_bytes_for_test(), plan);
    let rerender = service.render_current(0, 1024).unwrap().samples;
    assert_eq!(rerender.len(), 2048);
    assert_eq!(rerender, before);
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
    // The next callback continues at render frame 1024; presentation lags by 448.
    let mut continuation = vec![0.0; 2048];
    for local_frame in 0..1024 {
        let content = 1024 + local_frame - 448;
        if content < 1024 {
            let db = if content >= 149 {
                1.0
            } else if content >= 37 {
                0.5
            } else {
                0.0
            };
            let gain = 10.0_f64.powf(db / 20.0) as f32;
            for channel in 0..2 {
                continuation[local_frame * 2 + channel] =
                    source[content * 2 + channel] * (1.0 + 2.0 * gain);
            }
        }
    }
    assert!(continuation[..448 * 2].iter().all(|sample| *sample != 0.0));
    assert!(continuation[448 * 2..].iter().all(|sample| *sample == 0.0));
    assert_eq!(continuation.len(), 2048);
    assert_eq!(playback_before.len(), continuation.len());
    assert!(
        playback_before
            .iter()
            .zip(&continuation)
            .any(|(old, expected)| (old - expected).abs() > 1.0e-6)
    );
    let mut playback_after = vec![0.0; 2048];
    rt.process(&mut playback_after);
    assert_eq!(playback_after.len(), continuation.len());
    for (i, (actual, expected)) in playback_after.iter().zip(&continuation).enumerate() {
        assert!(
            (actual - expected).abs() <= 1.0e-6,
            "continuation sample {i}: expected {expected}, got {actual}"
        );
    }
    service.redo(&policy, true).unwrap();
    assert_eq!(service.project().tracks()[0].name(), "renamed");
}

#[test]
fn m1_semantic_multi_track_preview_and_direct_events_are_fenced() {
    let (project, media, track, _) = track_fader_fixture();
    let mut service = EngineService::new_with_semantic_multi_track_fader_profile(
        CommandBus::new(project),
        media,
        16,
    )
    .unwrap();
    let before = service.render_current(0, 1024).unwrap().samples;
    assert_eq!(before.len(), 2048);
    service.capture_touched_instances = Some(std::collections::HashSet::new());
    let slots = service.event_sender().available_slots();
    assert!(!service.preview_track_param(track, &TrackParam::Volume(Db::new(-6.0).unwrap())));
    assert!(!service.preview_effect_parameter(
        InstanceId::from_uuid(uuid::Uuid::from_u128(0xb006)),
        "ceiling_db",
        -6.0
    ));
    for end in [false, true] {
        assert!(
            !service
                .preview_automation_value(AutomationTarget::TrackFader { track }, -6.0, end)
                .unwrap()
        );
    }
    for event in m1_parameter_events(track) {
        assert_eq!(
            service.event_sender().send(0, event),
            Err(crate::EventQueueError::UnsupportedProfile)
        );
        assert_eq!(service.event_sender().available_slots(), slots);
    }
    assert!(
        service
            .capture_touched_instances
            .as_ref()
            .unwrap()
            .is_empty()
    );
    assert_eq!(service.event_sender().available_slots(), slots);
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut actual = vec![0.0; 2048];
    rt.process(&mut actual);
    assert_eq!(actual.len(), 2048);
    assert_eq!(actual, before);
}

#[test]
fn m1_semantic_multi_track_rejects_unsupported_lanes_and_loop() {
    let (base, media, a, dry, bus) = production_fixture(false);
    let master = base.mixer().master_track().unwrap();
    let processor = &base.tracks()[0].chain()[0];
    let cases = [
        (0, AutomationTarget::TrackPan { track: a }),
        (
            0,
            AutomationTarget::Plugin {
                instance_id: processor.id(),
                stable_slot_id: String::new(),
                plugin_id: processor.plugin_id().clone(),
                param_id: "ceiling_db".into(),
            },
        ),
        (2, AutomationTarget::TrackFader { track: bus }),
        (3, AutomationTarget::TrackFader { track: master }),
        (0, AutomationTarget::TrackFader { track: dry }),
    ];
    for (index, target) in cases {
        // Core validation and the profile guard are separate boundaries.
        let project = project_with_lanes(&base, index, vec![test_lane(0xc001, target)])
            .expect("fixture must pass Core validation");
        assert!(matches!(
            EngineService::new_with_semantic_multi_track_fader_profile(
                CommandBus::new(project),
                media.clone(),
                16
            ),
            Err(EngineServiceError::Graph(
                GraphCompileError::UnsupportedProfile {
                    feature: "active automation",
                    ..
                }
            ))
        ));
    }
    let project = project_with_lanes(
        &base,
        0,
        vec![
            test_lane(0xc002, AutomationTarget::TrackFader { track: a }),
            test_lane(0xc003, AutomationTarget::TrackPan { track: a }),
        ],
    )
    .expect("two lanes pass Core validation");
    assert!(matches!(
        EngineService::new_with_semantic_multi_track_fader_profile(
            CommandBus::new(project),
            media.clone(),
            16
        ),
        Err(EngineServiceError::Graph(
            GraphCompileError::UnsupportedProfile {
                feature: "active automation",
                ..
            }
        ))
    ));
    let (project, _, _, _) = track_fader_fixture();
    let looped = Project::with_project_state(
        project.meta().clone(),
        project.tracks().to_vec(),
        project.mixer().clone(),
        project.pool().to_vec(),
        project.markers().to_vec(),
        project.creative_intents().to_vec(),
        float_core::LoopRegion::new(true, 0, 1024).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        EngineService::new_with_semantic_multi_track_fader_profile(
            CommandBus::new(looped),
            media.clone(),
            16
        ),
        Err(EngineServiceError::Graph(
            GraphCompileError::UnsupportedProfile {
                feature: "loop",
                ..
            }
        ))
    ));
    let mut lanes = project.tracks()[0].automation().to_vec();
    lanes.push(float_core::AutomationLane::placeholder(
        float_core::AutomationLaneId::from_uuid(uuid::Uuid::from_u128(0xc004)),
    ));
    let inactive = project_with_lanes(&project, 0, lanes).unwrap();
    assert!(
        EngineService::new_with_semantic_multi_track_fader_profile(
            CommandBus::new(inactive),
            media,
            16
        )
        .is_ok()
    );
}

fn m1_two_audible_lane_fixture() -> (Project, PlaybackMedia, TrackId, Vec<f32>, Vec<f32>) {
    let (project, mut media, _, source) = track_fader_fixture();
    let dry = project.tracks()[1].id();
    let lane = test_lane(0xb0ff, AutomationTarget::TrackFader { track: dry });
    let mut json = serde_json::to_value(lane).unwrap();
    json["timebase"] =
        serde_json::to_value(float_core::AutomationTimebase::AbsoluteSample).unwrap();
    json["points"] =
        serde_json::to_value([(0, -3.0), (73, -1.0), (211, 0.25)].map(|(frame, value)| {
            float_core::AutomationPoint {
                at: ClipPlacement::Absolute {
                    start: SampleTime::new(frame).unwrap(),
                },
                value,
                curve: float_core::CurveShape::Hold,
            }
        }))
        .unwrap();
    let project =
        project_with_lanes(&project, 1, vec![serde_json::from_value(json).unwrap()]).unwrap();
    let dry_media = MediaId::from_uuid(uuid::Uuid::from_u128(0xb100));
    let dry_source: Vec<f32> = (0..1024)
        .flat_map(|i| {
            [
                0.006 + (i % 31) as f32 * 0.00007,
                0.009 - (i % 19) as f32 * 0.00009,
            ]
        })
        .collect();
    media.insert(
        dry_media,
        MediaBuffer::new(Arc::<[f32]>::from(dry_source.clone()), 2, 48_000).unwrap(),
    );
    let clip = Clip::new(
        ClipId::from_uuid(dry.as_uuid()),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(1024).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(dry_media, SampleTime::ZERO, 1024, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let mut tracks = project.tracks().to_vec();
    let t = &tracks[1];
    tracks[1] = Track::from_parts(
        t.id(),
        t.kind(),
        t.name(),
        vec![clip],
        t.chain().to_vec(),
        t.automation().to_vec(),
        TrackMixState::default(),
    );
    let mut pool = project.pool().to_vec();
    pool.push(MediaAsset::new(
        dry_media,
        None,
        "media/proxy/dry.wav",
        "dry",
        MediaStorageMode::ProxyOnlyRecovered,
    ));
    let project = Project::new(
        project.meta().clone(),
        tracks,
        project.mixer().clone(),
        pool,
    )
    .unwrap();
    (project, media, dry, source, dry_source)
}

#[test]
fn m1_semantic_multi_track_public_budget_refusal_continues_callback() {
    let (base, media, track, source, dry_source) = m1_two_audible_lane_fixture();
    let default_frames = GraphCompiler::new().max_block_frames();
    let max_frames = float_plugin_sandbox::MAX_SANDBOX_BLOCK_FRAMES;
    assert!(max_frames > default_frames);
    let mut count = base.tracks().len();
    while crate::graph::buffer_plan_minimum_for_test(count, max_frames).0
        <= crate::graph::buffer_plan_minimum_for_test(count, max_frames).1
    {
        count += 1;
    }
    let (required, budget) = crate::graph::buffer_plan_minimum_for_test(count, max_frames);
    let (default_required, _) = crate::graph::buffer_plan_minimum_for_test(count, default_frames);
    assert!(required > budget && default_required < budget);
    let mut tracks = base.tracks().to_vec();
    for index in tracks.len()..count {
        tracks.push(Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0xc000_0000 + index as u128)),
            TrackKind::Audio,
            "silent filler",
            Vec::new(),
            Vec::new(),
            Vec::new(),
            TrackMixState::default(),
        ));
    }
    let project = Project::new(
        base.meta().clone(),
        tracks,
        base.mixer().clone(),
        base.pool().to_vec(),
    )
    .unwrap();
    let mut service = EngineService::new_with_semantic_multi_track_fader_profile(
        CommandBus::new(project),
        media,
        16,
    )
    .expect("default-frame graph must fit the real buffer budget");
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
    let next_generation = service.next_generation;
    let compiler_frames = service.compiler.max_block_frames();
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut first = vec![0.0; 2048];
    rt.process(&mut first);
    for frame in 0..1024 {
        for channel in 0..2 {
            let expected = if frame < 448 {
                0.0
            } else {
                let content = frame - 448;
                let a_db = if content < 37 {
                    0.0
                } else if content < 149 {
                    0.5
                } else {
                    1.0
                };
                let b_db = if content < 73 {
                    -3.0
                } else if content < 211 {
                    -1.0
                } else {
                    0.25
                };
                2.0 * source[content * 2 + channel] * 10.0_f64.powf(a_db / 20.0) as f32
                    + dry_source[content * 2 + channel] * 10.0_f64.powf(b_db / 20.0) as f32
            };
            assert!((first[frame * 2 + channel] - expected).abs() <= 1.0e-6);
        }
    }
    let published = service.runtime.published_graph_for_test();
    assert!(std::ptr::eq(
        rt.active_graph_for_test().unwrap(),
        &*published
    ));
    assert!(published.multi_track_fader_contract_for_test());
    let graph_generation = published.generation();
    let semantic = published.semantic_bytes_for_test();
    let plan = published.latency_plan_bytes_for_test();
    service.capture_touched_instances =
        Some(std::collections::HashSet::from([InstanceId::from_uuid(
            uuid::Uuid::from_u128(0xb006),
        )]));
    let capture = service.capture_touched_instances.clone();
    let slots = service.event_sender().available_slots();
    let result = service.set_plugin_block_frames(max_frames);
    assert!(
        matches!(result, Err(EngineServiceError::Graph(GraphCompileError::BufferBudgetExceeded {
        required_bytes, budget_bytes
    })) if required_bytes == required && budget_bytes == budget),
        "{result:?}"
    );
    assert_eq!(service.compiler.max_block_frames(), compiler_frames);
    assert_eq!(service.next_generation, next_generation);
    assert_eq!(service.event_sender().available_slots(), slots);
    assert_eq!(service.capture_touched_instances, capture);
    assert_eq!(service.runtime.graph_generation(), generation);
    assert_eq!(service.bus.revision(), revision);
    assert_eq!(service.bus.history(), history);
    assert_eq!(service.bus.history_cursor(), cursor);
    assert_eq!(
        float_persist::serialize_project_json(service.project(), service.bus.revision(), "test")
            .unwrap(),
        serialized
    );
    let after = service.runtime.published_graph_for_test();
    assert!(std::ptr::eq(&*published, &*after));
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*after));
    assert_eq!(after.generation(), graph_generation);
    assert!(after.multi_track_fader_contract_for_test());
    assert_eq!(after.semantic_bytes_for_test(), semantic);
    assert_eq!(after.latency_plan_bytes_for_test(), plan);
    let mut expected = vec![0.0; 2048];
    for local in 0..448 {
        let content = 1024 + local - 448;
        let a_gain = 10.0_f64.powf(1.0 / 20.0) as f32;
        let b_gain = 10.0_f64.powf(0.25 / 20.0) as f32;
        for channel in 0..2 {
            expected[local * 2 + channel] = 2.0 * source[content * 2 + channel] * a_gain
                + dry_source[content * 2 + channel] * b_gain;
        }
    }
    assert!(expected[..896].iter().all(|sample| *sample != 0.0));
    assert!(expected[896..].iter().all(|sample| *sample == 0.0));
    let mut continuation = vec![0.0; 2048];
    rt.process(&mut continuation);
    for (i, (actual, expected)) in continuation.iter().zip(&expected).enumerate() {
        assert!(
            (actual - expected).abs() <= 1.0e-6,
            "continuation {i}: {actual} != {expected}"
        );
    }
    service.redo(&policy, true).unwrap();
    assert_eq!(service.project().tracks()[1].name(), "renamed");
}

#[test]
fn m1_semantic_two_lane_control_refusals_preserve_continuous_playback() {
    let (project, media, dry, source, dry_source) = m1_two_audible_lane_fixture();
    let track = project.tracks()[0].id();
    let mut service = EngineService::new_with_semantic_multi_track_fader_profile(
        CommandBus::new(project),
        media,
        16,
    )
    .unwrap();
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
    let next_generation = service.next_generation;
    service.capture_touched_instances = Some(std::collections::HashSet::new());
    let capture = service.capture_touched_instances.clone();
    let slots = service.event_sender().available_slots();
    let _ = service.render_current(0, 1).unwrap();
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
    let reference = |start: usize| {
        let mut expected = vec![0.0; 2048];
        for local in 0..1024 {
            let frame = start + local;
            if (448..1472).contains(&frame) {
                let content = frame - 448;
                let a_db = if content < 37 {
                    0.0
                } else if content < 149 {
                    0.5
                } else {
                    1.0
                };
                let b_db = if content < 73 {
                    -3.0
                } else if content < 211 {
                    -1.0
                } else {
                    0.25
                };
                for channel in 0..2 {
                    expected[local * 2 + channel] =
                        2.0 * source[content * 2 + channel] * 10.0_f64.powf(a_db / 20.0) as f32
                            + dry_source[content * 2 + channel] * 10.0_f64.powf(b_db / 20.0) as f32;
                }
            }
        }
        expected
    };
    let first_expected = reference(0);
    assert!(first_expected[896..].iter().all(|x| *x != 0.0));
    let mut first = vec![0.0; 2048];
    rt.process(&mut first);
    assert_eq!(first.len(), first_expected.len());
    for (actual, expected) in first.iter().zip(&first_expected) {
        assert!((actual - expected).abs() <= 1.0e-6);
    }
    let published = service.runtime.published_graph_for_test();
    let graph_generation = published.generation();
    let semantic = published.semantic_bytes_for_test();
    let plan = published.latency_plan_bytes_for_test();
    assert!(published.multi_track_fader_contract_for_test());
    macro_rules! unchanged {
        () => {{
            assert_eq!(service.event_sender().available_slots(), slots);
            assert_eq!(service.capture_touched_instances, capture);
            assert_eq!(service.bus.revision(), revision);
            assert_eq!(service.bus.history(), history);
            assert_eq!(service.bus.history_cursor(), cursor);
            assert_eq!(
                float_persist::serialize_project_json(
                    service.project(),
                    service.bus.revision(),
                    "test"
                )
                .unwrap(),
                serialized
            );
            assert_eq!(service.runtime.graph_generation(), generation);
            assert_eq!(service.next_generation, next_generation);
            let after = service.runtime.published_graph_for_test();
            assert!(std::ptr::eq(&*published, &*after));
            assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*after));
            assert_eq!(after.generation(), graph_generation);
            assert!(after.multi_track_fader_contract_for_test());
            assert_eq!(after.semantic_bytes_for_test(), semantic);
            assert_eq!(after.latency_plan_bytes_for_test(), plan);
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
        }};
    }
    unchanged!();
    for target in [track, dry] {
        assert!(!service.preview_track_param(target, &TrackParam::Volume(Db::new(-6.0).unwrap())));
        unchanged!();
        for end in [false, true] {
            assert!(
                !service
                    .preview_automation_value(
                        AutomationTarget::TrackFader { track: target },
                        -6.0,
                        end
                    )
                    .unwrap()
            );
            unchanged!();
        }
        for event in m1_parameter_events(target) {
            assert_eq!(
                service.event_sender().send(0, event),
                Err(crate::EventQueueError::UnsupportedProfile)
            );
            unchanged!();
        }
        let result = service.apply_batch(
            Batch::new(
                "pan automation",
                vec![Command::AddAutomationPoint(
                    float_core::AddAutomationPoint {
                        target: format!("track:{}:pan", target.as_uuid()),
                        at: ClipPlacement::Absolute {
                            start: SampleTime::ZERO,
                        },
                        value: 0.5,
                        curve: None,
                    },
                )],
            ),
            service_user_context(1, policy.clone()).with_confirmation(true),
        );
        assert!(
            matches!(
                result,
                Err(EngineServiceError::Graph(
                    GraphCompileError::UnsupportedProfile {
                        feature: "active automation",
                        ..
                    }
                ))
            ),
            "{result:?}"
        );
        unchanged!();
    }
    assert!(!service.preview_effect_parameter(
        InstanceId::from_uuid(uuid::Uuid::from_u128(0xb006)),
        "ceiling_db",
        -6.0
    ));
    unchanged!();
    let expected = reference(1024);
    assert!(expected[..896].iter().all(|x| *x != 0.0));
    assert!(expected[896..].iter().all(|x| *x == 0.0));
    let mut continuation = vec![0.0; 2048];
    rt.process(&mut continuation);
    assert_eq!(continuation.len(), expected.len());
    for (i, (actual, expected)) in continuation.iter().zip(&expected).enumerate() {
        assert!(
            (actual - expected).abs() <= 1.0e-6,
            "continuation {i}: {actual} != {expected}"
        );
    }
    unchanged!();
    service.redo(&policy, true).unwrap();
    assert_eq!(service.project().tracks()[0].name(), "renamed");
}

#[test]
fn music_making_synth_midi_reaches_semantic_rt_and_offline() {
    use float_core::{BeatTick, MidiClipContent, Note};
    let ticks = BeatTick::new(960_000).unwrap();
    let midi = Track::from_parts(
        TrackId::from_uuid(uuid::Uuid::from_u128(0xce01)),
        TrackKind::Midi,
        "Synth",
        vec![
            Clip::new(
                ClipId::from_uuid(uuid::Uuid::from_u128(0xce02)),
                ClipPlacement::Musical {
                    start: BeatTick::ZERO,
                },
                ClipExtent::Musical { len: ticks },
                ClipContent::Midi(MidiClipContent {
                    notes: vec![Note {
                        channel: 0,
                        start: BeatTick::ZERO,
                        len: ticks,
                        key: 60,
                        velocity: 110,
                    }],
                    events: vec![],
                    local_start: BeatTick::ZERO,
                    local_len: ticks,
                }),
                ClipFades::default(),
                Db::UNITY,
            )
            .unwrap(),
        ],
        vec![EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(0xce03)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.synth".into(),
            },
            "synth",
            0,
        )],
        vec![],
        TrackMixState::default(),
    );
    let audio = Track::new(
        TrackId::from_uuid(uuid::Uuid::from_u128(0xce04)),
        TrackKind::Audio,
        "Audio",
    );
    let master_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xce05));
    let master = Track::new(master_id, TrackKind::Master, "Master");
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xce06)),
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![midi, audio, master],
        MixerState::with_sends(Some(master_id), vec![]),
        vec![],
    )
    .unwrap();
    assert!(
        EngineService::new_with_strict_supported_profile(
            CommandBus::new(project.clone()),
            PlaybackMedia::new(),
            16
        )
        .is_err()
    );
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        PlaybackMedia::new(),
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    let offline = service.render_current(0, 4096).unwrap().samples;
    assert!(
        offline.iter().any(|sample| sample.abs() > 1e-6),
        "offline synth is silent"
    );
    let cache = service.offline_graph.lock().unwrap();
    let offline_graph = &cache.as_ref().unwrap().graph;
    assert!(offline_graph.semantic_contract_for_test());
    assert!(
        String::from_utf8(offline_graph.semantic_bytes_for_test())
            .unwrap()
            .contains("SemanticMusicMaking")
    );
    drop(cache);
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut samples = vec![0.0; 8192];
    rt.process(&mut samples);
    let active = rt.active_graph_for_test().expect("callback graph");
    assert!(active.semantic_contract_for_test());
    assert!(
        String::from_utf8(active.semantic_bytes_for_test())
            .unwrap()
            .contains("SemanticMusicMaking")
    );
    assert!(std::ptr::eq(
        active,
        &*service.runtime.published_graph_for_test()
    ));
    assert!(
        samples.iter().any(|sample| sample.abs() > 1e-6),
        "RT synth is silent"
    );
}

// Append inside service::m1_semantic_service_tests; uses that module's imports/helpers.
fn music_flow_project(
    audio_on: bool,
    midi_on: bool,
    eq_on: bool,
    send_on: bool,
    automation_on: bool,
) -> (Project, PlaybackMedia) {
    use float_core::{BeatTick, MidiClipContent, Note};
    let (base, media, audio_id, _) = track_fader_fixture();
    let bus_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xdf01));
    let master_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xdf02));
    let midi_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xdf03));
    let original = &base.tracks()[0];
    let mut eq = EffectInstance::new(
        InstanceId::from_uuid(uuid::Uuid::from_u128(0xdf04)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.eq".into(),
        },
        "EQ",
        0,
    );
    eq.set_param("low_gain_db".into(), 12.0);
    let audio = Track::from_parts(
        audio_id,
        TrackKind::Audio,
        "Audio",
        if audio_on {
            original.clips().to_vec()
        } else {
            vec![]
        },
        if eq_on { vec![eq] } else { vec![] },
        if automation_on {
            original.automation().to_vec()
        } else {
            vec![]
        },
        TrackMixState::default(),
    );
    let ticks = BeatTick::new(960_000).unwrap();
    let note_clip = Clip::new(
        ClipId::from_uuid(uuid::Uuid::from_u128(0xdf05)),
        ClipPlacement::Musical {
            start: BeatTick::ZERO,
        },
        ClipExtent::Musical { len: ticks },
        ClipContent::Midi(MidiClipContent {
            notes: vec![Note {
                channel: 0,
                start: BeatTick::ZERO,
                len: ticks,
                key: 60,
                velocity: 110,
            }],
            events: vec![],
            local_start: BeatTick::ZERO,
            local_len: ticks,
        }),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let midi = Track::from_parts(
        midi_id,
        TrackKind::Midi,
        "Synth",
        if midi_on { vec![note_clip] } else { vec![] },
        vec![EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(0xdf06)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.synth".into(),
            },
            "synth",
            0,
        )],
        vec![],
        TrackMixState::default(),
    );
    let route = |source, destination| SendRoute {
        source,
        destination,
        gain: Db::UNITY,
        enabled: true,
        pre_fader: false,
        source_output: None,
        destination_input: None,
    };
    let mut sends = vec![route(bus_id, master_id), route(midi_id, master_id)];
    if send_on {
        sends.push(route(audio_id, bus_id));
    }
    let project = Project::new(
        base.meta().clone(),
        vec![
            audio,
            midi,
            Track::new(bus_id, TrackKind::Bus, "Bus"),
            Track::new(master_id, TrackKind::Master, "Master"),
        ],
        MixerState::with_sends(Some(master_id), sends),
        base.pool().to_vec(),
    )
    .unwrap();
    (project, media)
}

fn music_flow_render(project: Project, media: PlaybackMedia, dir: &std::path::Path) -> Vec<f32> {
    let service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        media,
        16,
        dir,
        vec![],
    )
    .unwrap();
    service.render_current(0, 4096).unwrap().samples
}

#[test]
fn music_making_audio_midi_fx_send_automation_save_reload() {
    let dir = tempfile::tempdir().unwrap();
    let (project, media) = music_flow_project(true, true, true, true, true);
    let mut service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project.clone()),
        media.clone(),
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    let full = service.render_current(0, 4096).unwrap().samples;
    assert!(full.iter().any(|s| s.abs() > 1e-6), "full mix is silent");
    for (name, flags) in [
        ("audio", (false, true, true, true, true)),
        ("midi", (true, false, true, true, true)),
        ("EQ", (true, true, false, true, true)),
        ("send/bus", (true, true, true, false, true)),
        ("automation", (true, true, true, true, false)),
    ] {
        let (control, control_media) =
            music_flow_project(flags.0, flags.1, flags.2, flags.3, flags.4);
        let rendered = music_flow_render(control, control_media, dir.path());
        assert_eq!(full.len(), rendered.len());
        assert!(
            full.iter()
                .zip(&rendered)
                .any(|(a, b)| (a - b).abs() > 1e-6),
            "{name} made no audible difference"
        );
    }
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut initial_rt = vec![0.0; 256];
    rt.process(&mut initial_rt);
    let before_generation = rt.active_graph_for_test().unwrap().generation();
    let before_revision = service.bus.revision();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    service
        .apply_batch(
            Batch::new(
                "synth gain",
                vec![Command::SetTrackParam(float_core::SetTrackParam {
                    track: TrackId::from_uuid(uuid::Uuid::from_u128(0xdf03)),
                    value: float_core::TrackParam::Volume(Db::new(-6.0).unwrap()),
                })],
            ),
            service_user_context(1, policy).with_confirmation(true),
        )
        .unwrap();
    assert_ne!(service.bus.revision(), before_revision);
    let published = service.runtime.published_graph_for_test();
    assert!(published.generation() > before_generation);
    assert!(published.semantic_contract_for_test());
    assert!(
        String::from_utf8(published.semantic_bytes_for_test())
            .unwrap()
            .contains("SemanticMusicMaking")
    );
    let mut adopted_output = vec![0.0; 4096];
    for block in adopted_output.chunks_mut(128) {
        rt.process(block);
    }
    let active = rt.active_graph_for_test().unwrap();
    assert!(std::ptr::eq(active, &*published));
    assert!(active.semantic_contract_for_test());
    assert!(
        String::from_utf8(active.semantic_bytes_for_test())
            .unwrap()
            .contains("SemanticMusicMaking")
    );
    assert!(
        adopted_output.iter().any(|s| s.abs() > 1e-6),
        "adopted graph is silent"
    );
    let edited = service.render_current(0, 4096).unwrap().samples;
    assert!(
        full.iter().zip(&edited).any(|(a, b)| (a - b).abs() > 1e-6),
        "gain edit made no audible difference"
    );
    let project = service.project().clone();
    service.transport().stop();
    service.save_project(dir.path(), "music-flow-test").unwrap();
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    let reloaded = loaded.project().clone();
    assert_eq!(
        serde_json::to_value(project.tracks()).unwrap(),
        serde_json::to_value(reloaded.tracks()).unwrap(),
        "clips, notes, effects, automation and track mix must survive"
    );
    assert_eq!(
        project.mixer(),
        reloaded.mixer(),
        "sends and master must survive"
    );
    assert_eq!(
        serde_json::to_value(project.pool()).unwrap(),
        serde_json::to_value(reloaded.pool()).unwrap(),
        "audio media references must survive"
    );
    // Media is the real in-memory PlaybackMedia; this does not test disk media rehydration.
    let rerender = music_flow_render(reloaded, media, dir.path());
    assert!(
        rerender.iter().any(|s| s.abs() > 1e-6),
        "reloaded mix is silent"
    );
    assert_eq!(full.len(), rerender.len());
    assert!(
        edited
            .iter()
            .zip(&rerender)
            .all(|(a, b)| (a - b).abs() < 1e-5),
        "save/reload changed rendered mix"
    );
}

fn music_rt_admission_fixture() -> (Project, PlaybackMedia, tempfile::TempDir) {
    let (project, media) = music_flow_project(true, true, true, true, true);
    (project, media, tempfile::tempdir().unwrap())
}

fn music_rt_parameter_event(plugin: bool) -> crate::BlockEvent {
    let event = if plugin {
        crate::RtEvent::SetPluginParam {
            instance: InstanceId::from_uuid(uuid::Uuid::from_u128(0xdf04)),
            parameter: crate::RtPluginParameter::from_builtin_id("low_gain_db").unwrap(),
            value: -6.0,
            write: crate::AutomationWrite::Touch,
        }
    } else {
        crate::RtEvent::SetParam {
            track: TrackId::from_uuid(uuid::Uuid::from_u128(0xb002)),
            parameter: crate::RtTrackParameter::GainDb,
            value: -6.0,
            write: Some(crate::AutomationWrite::Touch),
        }
    };
    crate::BlockEvent {
        sample_offset: 0,
        event,
    }
}

fn music_rt_direct_rejection(plugin: bool) {
    let (project, media, dir) = music_rt_admission_fixture();
    let mut service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        media,
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    assert_eq!(
        service
            .event_sender()
            .send(1024, music_rt_parameter_event(plugin)),
        Err(crate::EventQueueError::UnsupportedProfile)
    );
}

fn music_rt_thread_rejection(plugin: bool) {
    let (project, media, dir) = music_rt_admission_fixture();
    let service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        media,
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    let (thread, rt) = EngineServiceThread::spawn(service).unwrap();
    let result = thread.send_event(1024, music_rt_parameter_event(plugin));
    drop(rt);
    thread.shutdown_shared().unwrap();
    assert!(
        matches!(
            result,
            Err(EngineServiceThreadError::Service(
                EngineServiceError::Event(crate::EventQueueError::UnsupportedProfile)
            ))
        ),
        "actual: {result:?}"
    );
}

#[test]
fn music_bypass_preserves_track_bus_master_latency() {
    let dir = tempfile::tempdir().unwrap();
    for instance in [0xb006, 0xb007, 0xb008] {
        let (project, media, _, _, _) = production_fixture(false);
        let source = media.values().next().unwrap().samples().to_vec();
        let tracks = project
            .tracks()
            .iter()
            .map(|track| {
                let chain = track
                    .chain()
                    .iter()
                    .map(|effect| {
                        let mut value = serde_json::to_value(effect).unwrap();
                        if effect.id() == InstanceId::from_uuid(uuid::Uuid::from_u128(instance)) {
                            value["enabled"] = false.into();
                        }
                        serde_json::from_value(value).unwrap()
                    })
                    .collect();
                Track::from_parts(
                    track.id(),
                    track.kind(),
                    track.name(),
                    track.clips().to_vec(),
                    chain,
                    track.automation().to_vec(),
                    TrackMixState::default(),
                )
            })
            .collect();
        let project = Project::new(
            project.meta().clone(),
            tracks,
            project.mixer().clone(),
            project.pool().to_vec(),
        )
        .unwrap();
        let mut service = EngineService::new_music_making_with_plugin_exclusions(
            CommandBus::new(project),
            media,
            16,
            dir.path(),
            vec![],
        )
        .expect("Music must prepare bypassed built-ins");
        let mut expected = vec![0.0; 2048];
        for frame in 448..1024 {
            for channel in 0..2 {
                expected[frame * 2 + channel] = source[(frame - 448) * 2 + channel] * 3.0;
            }
        }
        assert_eq!(
            service.render_current(0, 1024).unwrap().samples,
            expected,
            "instance {instance:x}"
        );
        service.transport().play();
        let mut rt = service.take_rt_processor().unwrap();
        let mut actual = vec![0.0; 2048];
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut actual));
        assert_eq!(actual, expected, "callback instance {instance:x}");
        assert_eq!(
            rt.active_graph_for_test()
                .unwrap()
                .render_audit()
                .endpoint_lag_frames,
            Some(448)
        );
    }
}

fn music_bypass_edit(service: &mut EngineService, instance: InstanceId, enabled: bool) {
    service
        .apply_batch(
            Batch::new(
                "toggle processor",
                vec![Command::SetEffectEnabled(float_core::SetEffectEnabled {
                    instance,
                    enabled,
                })],
            ),
            service_user_context(
                1,
                CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64),
            )
            .with_confirmation(true),
        )
        .unwrap();
}

#[test]
fn music_bypass_keeps_fader_content_time() {
    let dir = tempfile::tempdir().unwrap();
    for instance in [0xb006, 0xb007, 0xb008] {
        let (project, media, _, _) = track_fader_fixture();
        let mut service = EngineService::new_music_making_with_plugin_exclusions(
            CommandBus::new(project),
            media,
            16,
            dir.path(),
            vec![],
        )
        .unwrap();
        let active_reference = service.render_current(0, 1024).unwrap().samples;
        music_bypass_edit(
            &mut service,
            InstanceId::from_uuid(uuid::Uuid::from_u128(instance)),
            false,
        );
        assert_eq!(
            service.render_current(0, 1024).unwrap().samples,
            active_reference,
            "dry delay must precede downstream fader automation ({instance:x})"
        );
        service.transport().play();
        let mut rt = service.take_rt_processor().unwrap();
        let mut actual = vec![0.0; 2048];
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut actual));
        assert_eq!(
            actual, active_reference,
            "callback content time ({instance:x})"
        );
    }
}

#[test]
fn music_bypass_freezes_eq_state_and_reenable_resumes_it() {
    let dir = tempfile::tempdir().unwrap();
    let (base, media, audio_id, _, _) = production_fixture(false);
    let original = &base.tracks()[0];
    let master = base.mixer().master_track().unwrap();
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xbe01));
    let mut eq = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.eq".into(),
        },
        "EQ",
        0,
    );
    eq.set_param("low_gain_db".into(), 12.0);
    let project = Project::new(
        base.meta().clone(),
        vec![
            Track::with_clips(
                audio_id,
                TrackKind::Audio,
                "Audio",
                original.clips().to_vec(),
                TrackMixState::default(),
            ),
            Track::from_parts(
                master,
                TrackKind::Master,
                "Master",
                vec![],
                vec![eq],
                vec![],
                TrackMixState::default(),
            ),
        ],
        MixerState::with_sends(Some(master), vec![]),
        base.pool().to_vec(),
    )
    .unwrap();
    let input = media.values().next().unwrap().samples().to_vec();
    let mut service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        media.clone(),
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    let reference = float_plugin::RtPluginProcessor::builtin_with_media(
        "float.eq",
        48_000,
        &BTreeMap::new(),
        0,
        &[],
    )
    .unwrap();
    assert!(reference.set_parameter_rt("low_gain_db", 12.0));
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut all = Vec::new();
    for (step, enabled) in [true, false, true].into_iter().enumerate() {
        if step != 0 {
            music_bypass_edit(&mut service, instance, enabled);
        }
        let mut output = [0.0; 128];
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        let mut expected = input[step * 128..(step + 1) * 128].to_vec();
        if enabled {
            for frame in expected.chunks_exact_mut(2) {
                let (mut left, mut right) = (frame[0], frame[1]);
                reference.process_frame(&mut left, &mut right);
                frame.copy_from_slice(&[left, right]);
            }
        }
        if step != 0 {
            let from = &all[all.len() - 2..];
            let ramp = rt.active_graph_for_test().unwrap().declick_ramp_samples() as f32;
            for (offset, frame) in expected.chunks_exact_mut(2).enumerate() {
                let mix = (offset as f32 / ramp).min(1.0);
                frame[0] = from[0] + (frame[0] - from[0]) * mix;
                frame[1] = from[1] + (frame[1] - from[1]) * mix;
            }
        }
        assert_eq!(
            output.as_slice(),
            expected,
            "step {step}: bypass must freeze, not recreate or feed EQ state (with graph-adoption de-click)"
        );
        all.extend_from_slice(&output);
        assert!(std::ptr::eq(
            rt.active_graph_for_test().unwrap(),
            &*service.runtime.published_graph_for_test()
        ));
    }
    assert!(
        all[..128]
            .iter()
            .zip(&input[..128])
            .any(|(a, b)| (a - b).abs() > 1e-6)
    );
    assert!(
        all[256..].iter().any(|s: &f32| s.abs() > 1e-6),
        "retained EQ tail must survive bypass"
    );
    music_bypass_edit(&mut service, instance, false);
    service.transport().stop();
    rt.process(&mut [0.0; 128]);
    let bypassed = service.render_current(0, 1024).unwrap().samples;
    assert_eq!(bypassed, input);
    let saved = service
        .save_project(dir.path(), "bypass-roundtrip")
        .unwrap();
    assert!(!saved.plugin_state_capture_deferred);
    assert!(!saved.plugin_state_capture_incomplete);
    assert!(saved.plugin_state_capture_failed_instances.is_empty());
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert!(!loaded.project().tracks()[1].chain()[0].enabled());
    let mut reopened = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(loaded.project().clone()),
        media,
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    assert_eq!(reopened.render_current(0, 1024).unwrap().samples, bypassed);
    music_bypass_edit(&mut reopened, instance, true);
    let active = reopened.render_current(0, 1024).unwrap().samples;
    assert!(
        active
            .iter()
            .zip(&bypassed)
            .any(|(a, b)| (a - b).abs() > 1e-6)
    );
}

#[test]
fn music_bypass_batch_with_foreign_processor_matches_legacy() {
    // A bypassed CLAP descriptor is never instantiated by Legacy (an exact
    // passthrough), and a self-EQ inserted into a mixed built-in chain degrades
    // with a warning. Music must admit the same batch and render the same PCM.
    let mut renders = Vec::new();
    for music in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (project, media, track, _, _) = production_fixture(false);
        let builtin = project.tracks()[0].chain()[0].id();
        let foreign = InstanceId::from_uuid(uuid::Uuid::from_u128(0xbe02));
        let mut service = if music {
            EngineService::new_music_making_with_plugin_exclusions(
                CommandBus::new(project),
                media,
                16,
                dir.path(),
                vec![],
            )
        } else {
            EngineService::new_with_plugin_exclusions(
                CommandBus::new(project),
                media,
                16,
                dir.path(),
                vec![],
            )
        }
        .unwrap();
        service
            .apply_batch(
                Batch::new(
                    "bypass with foreign",
                    vec![
                        Command::SetEffectEnabled(float_core::SetEffectEnabled {
                            instance: builtin,
                            enabled: false,
                        }),
                        Command::InsertEffect(float_core::InsertEffect {
                            track,
                            instance: foreign,
                            plugin_id: "clap:dev.floatdaw.self-eq".into(),
                            at: 1,
                        }),
                        Command::SetEffectEnabled(float_core::SetEffectEnabled {
                            instance: foreign,
                            enabled: false,
                        }),
                    ],
                ),
                service_user_context(
                    1,
                    CommandPolicy::for_level(
                        PermissionLevel::ExecuteDestructiveRequiresConfirm,
                        64,
                    ),
                )
                .with_confirmation(true),
            )
            .unwrap_or_else(|error| panic!("music={music}: {error:?}"));
        renders.push(service.render_current(0, 1024).unwrap().samples);
    }
    assert!(renders[0].iter().any(|sample| *sample != 0.0));
    assert_eq!(
        renders[1].iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
        renders[0].iter().map(|v| v.to_bits()).collect::<Vec<_>>()
    );
}

#[test]
fn music_rt_direct_track_parameter_rejected() {
    music_rt_direct_rejection(false);
}
#[test]
fn music_rt_direct_plugin_parameter_rejected() {
    music_rt_direct_rejection(true);
}
#[test]
fn music_rt_thread_track_parameter_rejected() {
    music_rt_thread_rejection(false);
}
#[test]
fn music_rt_thread_plugin_parameter_rejected() {
    music_rt_thread_rejection(true);
}

#[test]
fn music_rt_midi_and_legacy_parameter_admission() {
    let (project, media, dir) = music_rt_admission_fixture();
    let mut legacy =
        EngineService::new(CommandBus::new(project.clone()), media.clone(), 16).unwrap();
    for plugin in [false, true] {
        assert_eq!(
            legacy
                .event_sender()
                .send(1024, music_rt_parameter_event(plugin)),
            Ok(())
        );
    }
    let mut music = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        media,
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    let note = crate::BlockEvent {
        sample_offset: 0,
        event: crate::RtEvent::NoteOn {
            track: TrackId::from_uuid(uuid::Uuid::from_u128(0xdf03)),
            key: 60,
            velocity: 100,
        },
    };
    assert_eq!(music.event_sender().send(1024, note), Ok(()));
}

#[test]
fn music_loop_publication_is_adopted_semantic_music_graph() {
    let (base, media, audio_id, _) = track_fader_fixture();
    let original = &base.tracks()[0];
    let audio = Track::with_clips(
        audio_id,
        TrackKind::Audio,
        "Audio",
        original.clips().to_vec(),
        TrackMixState::default(),
    );
    let master_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xee01));
    let project = Project::new(
        base.meta().clone(),
        vec![audio, Track::new(master_id, TrackKind::Master, "Master")],
        MixerState::with_sends(Some(master_id), vec![]),
        base.pool().to_vec(),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        media,
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    service
        .apply_batch(
            Batch::new(
                "Set project cycle",
                vec![Command::SetLoopRegion(float_core::SetLoopRegion {
                    enabled: true,
                    start_sample: 20,
                    end_sample: 60,
                })],
            ),
            service_user_context(1, CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8)),
        )
        .unwrap();
    assert_eq!(
        service.project().loop_region(),
        float_core::LoopRegion::new(true, 20, 60).unwrap()
    );
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    rt.process(&mut [0.0_f32; 32]);
    let active = rt.active_graph_for_test().expect("callback graph");
    assert!(active.semantic_contract_for_test());
    assert!(
        String::from_utf8(active.semantic_bytes_for_test())
            .unwrap()
            .contains("SemanticMusicMaking")
    );
    assert!(std::ptr::eq(
        active,
        &*service.runtime.published_graph_for_test()
    ));
}

#[test]
fn music_loop_wraps_mixed_graph_after_public_command() {
    let dir = tempfile::tempdir().unwrap();
    let render = |flags: (bool, bool, bool, bool, bool), bypass: bool| {
        let (project, media) = music_flow_project(flags.0, flags.1, flags.2, flags.3, flags.4);
        let mut service = EngineService::new_music_making_with_plugin_exclusions(
            CommandBus::new(project),
            media,
            16,
            dir.path(),
            vec![],
        )
        .unwrap();
        let transport = service.transport();
        if bypass {
            music_bypass_edit(
                &mut service,
                InstanceId::from_uuid(uuid::Uuid::from_u128(0xdf04)),
                false,
            );
        }
        let mut rt = service.take_rt_processor().unwrap();
        rt.process(&mut [0.0_f32; 128]);
        let revision = service.snapshot().revision();
        service
            .apply_batch(
                Batch::new(
                    "synth gain",
                    vec![Command::SetTrackParam(float_core::SetTrackParam {
                        track: TrackId::from_uuid(uuid::Uuid::from_u128(0xdf03)),
                        value: float_core::TrackParam::Volume(Db::new(-6.0).unwrap()),
                    })],
                ),
                service_user_context(
                    1,
                    CommandPolicy::for_level(
                        PermissionLevel::ExecuteDestructiveRequiresConfirm,
                        64,
                    ),
                )
                .with_confirmation(true),
            )
            .unwrap();
        assert!(service.snapshot().revision() > revision);
        assert_eq!(
            service.project().tracks()[1].volume(),
            Db::new(-6.0).unwrap()
        );
        let revision = service.snapshot().revision();
        service
            .apply_batch(
                Batch::new(
                    "Set project cycle",
                    vec![Command::SetLoopRegion(float_core::SetLoopRegion {
                        enabled: true,
                        start_sample: 460,
                        end_sample: 640,
                    })],
                ),
                service_user_context(1, CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8)),
            )
            .expect("Music loop must accept the supported mixed graph");
        assert!(service.snapshot().revision() > revision);
        assert_eq!(
            service.project().loop_region(),
            float_core::LoopRegion::new(true, 460, 640).unwrap()
        );
        transport.seek(620);
        transport.play();
        let mut output = vec![0.0_f32; 512];
        for (block, expected_position) in output.chunks_mut(128).zip([504, 568, 632, 516]) {
            rt.process(block);
            assert_eq!(transport.position(), expected_position);
        }
        let active = rt.active_graph_for_test().expect("callback graph");
        assert!(std::ptr::eq(
            active,
            &*service.runtime.published_graph_for_test()
        ));
        assert!(active.semantic_contract_for_test());
        // 20 frames reach the end, then 236 frames wrap through a 180-frame loop.
        assert_eq!(transport.position(), 516);
        assert!(transport.loop_enabled());
        assert_eq!((transport.loop_start(), transport.loop_end()), (460, 640));
        // The first sample at each wrap is muted by the de-click ramp.
        assert_eq!(&output[40..42], &[0.0, 0.0]);
        assert_eq!(&output[400..402], &[0.0, 0.0]);
        drop(rt);
        service.shutdown().unwrap();
        output
    };

    // With EQ removed, subtracting the otherwise identical MIDI-only mix isolates
    // the stereo clip. Its unity direct and post-fader bus paths each reach master.
    let mixed_without_eq = render((true, true, false, true, true), false);
    let mixed_bypassed_eq = render((true, true, true, true, true), true);
    assert_eq!(
        mixed_bypassed_eq, mixed_without_eq,
        "bypassed EQ must be dry across loop wraps with MIDI, sends and own-fader automation"
    );
    let midi_only = render((false, true, false, true, true), false);
    let fader_gain = 10.0_f64.powf(1.0 / 20.0) as f32;
    let ramp = 720.0_f32; // 15 ms at 48 kHz
    for frame in 0..256 {
        let (position, fade) = if frame < 20 {
            (620 + frame, (20 - frame) as f32 / ramp)
        } else {
            let offset = (frame - 20) % 180;
            (
                460 + offset,
                (offset as f32 / ramp).min((180 - offset) as f32 / ramp),
            )
        };
        let source = [
            0.01 + (position % 17) as f32 * 0.0001,
            -0.02 - (position % 23) as f32 * 0.0001,
        ];
        for channel in 0..2 {
            let expected = source[channel] * fader_gain * 2.0 * fade;
            let actual = mixed_without_eq[frame * 2 + channel] - midi_only[frame * 2 + channel];
            assert!(
                (actual - expected).abs() < 1.0e-6,
                "frame {frame}, channel {channel}: expected {expected}, got {actual}"
            );
        }
    }

    let full = render((true, true, true, true, true), false);
    assert!(full[40..].iter().any(|sample| sample.abs() > 1e-6));
    for (name, flags) in [
        ("audio", (false, true, true, true, true)),
        ("MIDI synth", (true, false, true, true, true)),
        ("EQ", (true, true, false, true, true)),
        ("send and bus", (true, true, true, false, true)),
        ("gain automation", (true, true, true, true, false)),
    ] {
        let control = render(flags, false);
        assert!(
            full[40..]
                .iter()
                .zip(&control[40..])
                .any(|(a, b)| (a - b).abs() > 1e-6),
            "{name} must affect output after the loop boundary"
        );
    }
}

fn assert_fader_loop_rejected_atomically(mut service: EngineService, track: TrackId) {
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    service
        .apply_batch(
            Batch::new(
                "rename",
                vec![Command::RenameTrack(float_core::RenameTrack {
                    track,
                    name: "before".into(),
                })],
            ),
            service_user_context(1, policy.clone()).with_confirmation(true),
        )
        .unwrap();
    service.undo(&policy, true).unwrap();
    let revision = service.bus.revision();
    let project =
        float_persist::serialize_project_json(service.project(), revision, "test").unwrap();
    let history = service.bus.history().to_vec();
    let cursor = service.bus.history_cursor();
    let published = service.runtime.published_graph_for_test();
    let generation = service.runtime.graph_generation();
    let transport = service.transport();
    transport.play();
    let before_transport = (
        transport.is_playing(),
        transport.position(),
        transport.loop_enabled(),
        transport.loop_start(),
        transport.loop_end(),
    );
    let result = service.apply_batch(
        Batch::new(
            "loop",
            vec![Command::SetLoopRegion(float_core::SetLoopRegion {
                enabled: true,
                start_sample: 0,
                end_sample: 1024,
            })],
        ),
        service_user_context(2, policy.clone()).with_confirmation(true),
    );
    assert!(
        matches!(
            result,
            Err(EngineServiceError::Graph(
                GraphCompileError::UnsupportedProfile {
                    feature: "loop",
                    ..
                }
            ))
        ),
        "unexpected result: {result:?}"
    );
    assert_eq!(
        float_persist::serialize_project_json(service.project(), service.bus.revision(), "test")
            .unwrap(),
        project
    );
    assert_eq!(service.bus.revision(), revision);
    assert_eq!(service.bus.history(), history);
    assert_eq!(service.bus.history_cursor(), cursor);
    assert_eq!(service.runtime.graph_generation(), generation);
    assert!(std::ptr::eq(
        &*published,
        &*service.runtime.published_graph_for_test()
    ));
    assert_eq!(
        (
            transport.is_playing(),
            transport.position(),
            transport.loop_enabled(),
            transport.loop_start(),
            transport.loop_end()
        ),
        before_transport
    );
    service.redo(&policy, true).unwrap();
    service
        .apply_batch(
            Batch::new(
                "rename after rejection",
                vec![Command::RenameTrack(float_core::RenameTrack {
                    track,
                    name: "after".into(),
                })],
            ),
            service_user_context(3, policy).with_confirmation(true),
        )
        .unwrap();
}

#[test]
fn track_fader_loop_only_rejected_atomically() {
    let (project, media, track, _) = track_fader_fixture();
    let service =
        EngineService::new_with_semantic_track_fader_profile(CommandBus::new(project), media, 16)
            .unwrap();
    assert_fader_loop_rejected_atomically(service, track);
}

#[test]
fn multi_track_fader_loop_only_rejected_atomically() {
    let (project, media, track, _) = track_fader_fixture();
    let service = EngineService::new_with_semantic_multi_track_fader_profile(
        CommandBus::new(project),
        media,
        16,
    )
    .unwrap();
    assert_fader_loop_rejected_atomically(service, track);
}
