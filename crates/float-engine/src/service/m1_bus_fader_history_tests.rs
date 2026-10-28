use super::*;
use float_core::{
    AudioClipContent, AutomationLane, AutomationPoint, Clip, ClipContent, ClipExtent, ClipFades,
    ClipId, ClipPlacement, CurveShape, Db, EffectInstance, MediaAsset, MediaId, MediaStorageMode,
    MixerState, PluginBackendKind, PluginId, ProjectId, ProjectMeta, SampleTime, SendRoute,
    StretchMode, TempoMap, TimeSignature, Track, TrackKind, TrackMixState,
};
use float_media::MediaBuffer;

const FRAMES: usize = 8192;
const LATENCY: usize = 96;
const BUS: u128 = 0xf003;

fn lane(id: u128, target: serde_json::Value, points: &[(usize, f64)]) -> AutomationLane {
    let points: Vec<_> = points
        .iter()
        .map(|(at, value)| {
            serde_json::json!({
                "at": {"type": "absolute", "start": at}, "value": value, "curve": {"curve": "hold"}
            })
        })
        .collect();
    serde_json::from_value(serde_json::json!({
        "id": uuid::Uuid::from_u128(id), "target": target, "timebase": "absolute_sample",
        "state": {"state": "active"}, "points": points
    }))
    .unwrap()
}

fn effect(id: u128, slot: &str, plugin: &str) -> EffectInstance {
    let mut effect = EffectInstance::new(
        InstanceId::from_uuid(uuid::Uuid::from_u128(id)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: plugin.into(),
        },
        slot,
        0,
    );
    if plugin == "float.limiter" {
        effect.set_param("lookahead_ms".into(), 2.0);
        effect.set_param("ceiling_db".into(), 0.0);
    } else {
        effect.set_param("threshold_db".into(), 0.0);
        effect.set_param("ratio".into(), 1.0);
    }
    effect
}

fn fixture() -> (Project, PlaybackMedia, Vec<f32>, Vec<f32>) {
    let a_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xf001));
    let u_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xf002));
    let bus_id = TrackId::from_uuid(uuid::Uuid::from_u128(BUS));
    let master_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xf004));
    let a_media = MediaId::from_uuid(uuid::Uuid::from_u128(0xf005));
    let u_media = MediaId::from_uuid(uuid::Uuid::from_u128(0xf006));
    let clip = |id, media| {
        Clip::new(
            ClipId::from_uuid(uuid::Uuid::from_u128(id)),
            ClipPlacement::Absolute {
                start: SampleTime::ZERO,
            },
            ClipExtent::samples(FRAMES as i64).unwrap(),
            ClipContent::Audio(
                AudioClipContent::new(media, SampleTime::ZERO, FRAMES as i64, StretchMode::None)
                    .unwrap(),
            ),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap()
    };
    let a = Track::from_parts(
        a_id,
        TrackKind::Audio,
        "A",
        vec![clip(0xf010, a_media)],
        vec![
            effect(0xf020, "limiter", "float.limiter"),
            effect(0xf021, "compressor", "float.comp"),
        ],
        vec![lane(
            0xf030,
            serde_json::json!({"kind": "plugin", "instance_id": uuid::Uuid::from_u128(0xf021),
            "stable_slot_id": "compressor", "plugin_id": {"backend": "built_in", "id": "float.comp"},
            "param_id": "makeup_gain_db"}),
            &[(0, 0.1), (200, 6.0)],
        )],
        TrackMixState::default(),
    );
    let u = Track::from_parts(
        u_id,
        TrackKind::Audio,
        "U",
        vec![clip(0xf011, u_media)],
        vec![],
        vec![],
        TrackMixState::default(),
    );
    let bus = Track::from_parts(
        bus_id,
        TrackKind::Bus,
        "Bus",
        vec![],
        vec![],
        vec![lane(
            0xf031,
            serde_json::json!({"kind": "track_fader", "track": uuid::Uuid::from_u128(BUS)}),
            &[(0, -3.0), (200, -1.0)],
        )],
        TrackMixState::default(),
    );
    let master = Track::from_parts(
        master_id,
        TrackKind::Master,
        "Master",
        vec![],
        vec![],
        vec![],
        TrackMixState::default(),
    );
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(uuid::Uuid::from_u128(0xf007)),
        48_000,
        TempoMap::constant(48_000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let asset = |id, path| {
        MediaAsset::new(
            id,
            None,
            path,
            "history",
            MediaStorageMode::ProxyOnlyRecovered,
        )
    };
    let project = Project::new(
        meta,
        vec![a, u, bus, master],
        MixerState::with_sends(
            Some(master_id),
            vec![SendRoute {
                source: a_id,
                destination: bus_id,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            }],
        ),
        vec![
            asset(a_media, "media/proxy/a.wav"),
            asset(u_media, "media/proxy/u.wav"),
        ],
    )
    .unwrap();
    let a_source: Vec<f32> = (0..FRAMES)
        .flat_map(|n| {
            [
                ((n * 17 % 71) as f32 - 35.0) * 0.0002,
                ((n * 29 % 83) as f32 - 41.0) * 0.00015,
            ]
        })
        .collect();
    let u_source: Vec<f32> = (0..FRAMES)
        .flat_map(|n| {
            [
                ((n * 13 % 67) as f32 - 33.0) * 0.00013,
                ((n * 31 % 79) as f32 - 39.0) * 0.00011,
            ]
        })
        .collect();
    let media = PlaybackMedia::from([
        (
            a_media,
            MediaBuffer::new(Arc::<[f32]>::from(a_source.clone()), 2, 48_000).unwrap(),
        ),
        (
            u_media,
            MediaBuffer::new(Arc::<[f32]>::from(u_source.clone()), 2, 48_000).unwrap(),
        ),
    ]);
    (project, media, a_source, u_source)
}

fn model(
    a: &[f32],
    u: &[f32],
    start: usize,
    frames: usize,
    edited: bool,
    render_time: bool,
) -> Vec<f32> {
    let mut out = vec![0.0; frames * 2];
    for local in 0..frames {
        let n = start + local;
        if n < LATENCY || n - LATENCY >= FRAMES {
            continue;
        }
        let content = n - LATENCY;
        let time = if render_time { n } else { content };
        let makeup = if time < 200 { 0.1 } else { 6.0 };
        let bus = if time < 200 {
            -3.0
        } else if edited {
            -8.0
        } else {
            -1.0
        };
        let a_gain = 10.0_f64.powf(makeup / 20.0) as f32;
        let bus_gain = 10.0_f64.powf(bus / 20.0) as f32;
        for ch in 0..2 {
            let source = a[content * 2 + ch] * a_gain;
            out[local * 2 + ch] = source + u[content * 2 + ch] + source * bus_gain;
        }
    }
    out
}

fn check(actual: &[f32], expected: &[f32], frames: usize) {
    assert_eq!(actual.len(), frames * 2);
    assert_eq!(expected.len(), frames * 2);
    for (i, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert!(
            (actual - expected).abs() <= 1.0e-6,
            "sample {i}: {actual} != {expected}"
        );
    }
}

fn process(rt: &mut RtProcessor, frames: usize) -> Vec<f32> {
    let mut output = vec![0.0; frames * 2];
    let mut at = 0;
    let chunks = [1, 37, 128, 19, 63];
    let mut i = 0;
    while at < frames {
        let count = chunks[i % chunks.len()].min(frames - at);
        rt.process(&mut output[at * 2..(at + count) * 2]);
        at += count;
        i += 1;
    }
    output
}

fn point(value: f64) -> AutomationPoint {
    AutomationPoint {
        at: ClipPlacement::Absolute {
            start: SampleTime::new(200).unwrap(),
        },
        value,
        curve: CurveShape::Hold,
    }
}

fn bus_points(service: &EngineService) -> &[AutomationPoint] {
    service
        .project()
        .tracks()
        .iter()
        .find(|track| track.id() == TrackId::from_uuid(uuid::Uuid::from_u128(BUS)))
        .unwrap()
        .automation()[0]
        .points()
}

fn json(service: &EngineService) -> Vec<u8> {
    float_persist::serialize_project_json(
        service.project(),
        float_core::ProjectRevision::ZERO,
        "test",
    )
    .unwrap()
}

fn check_transition(
    rt: &mut RtProcessor,
    a: &[f32],
    u: &[f32],
    start: usize,
    old: bool,
    new: bool,
) {
    let previous = model(a, u, start - 1, 1, old, false);
    let mut expected = model(a, u, start, 720, new, false);
    for (frame, pair) in expected.chunks_exact_mut(2).enumerate() {
        let mix = frame as f32 / 720.0;
        for ch in 0..2 {
            pair[ch] = previous[ch] + (pair[ch] - previous[ch]) * mix;
        }
    }
    check(&process(rt, 720), &expected, 720);
    check(
        &process(rt, 512),
        &model(a, u, start + 720, 512, new, false),
        512,
    );
}

#[test]
fn bus_fader_edit_undo_redo_adopt_during_continuous_playback() {
    let (project, media, a, u) = fixture();
    let mut service =
        EngineService::new_with_semantic_bus_fader_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    let original = json(&service);
    let revision0 = service.bus.revision();
    let history0 = service.bus.history().to_vec();
    let cursor0 = service.bus.history_cursor();
    assert_eq!(bus_points(&service).len(), 2);
    assert_eq!(bus_points(&service)[1], point(-1.0));
    assert_ne!(
        model(&a, &u, 1920, 512, false, false),
        model(&a, &u, 1920, 512, true, false)
    );
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let expected = model(&a, &u, 0, 1200, false, false);
    let wrong_time = model(&a, &u, 0, 1200, false, true);
    assert!(
        expected[400..592]
            .iter()
            .zip(&wrong_time[400..592])
            .any(|(a, b)| (a - b).abs() > 1.0e-6)
    );
    check(&process(&mut rt, 1200), &expected, 1200);
    let graph0 = service.runtime.published_graph_for_test();
    assert!(graph0.semantic_contract_for_test());
    assert_eq!(graph0.render_audit().endpoint_lag_frames, Some(96));
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph0));
    let target = format!("track:{}:fader", uuid::Uuid::from_u128(BUS));
    service
        .apply_batch_at_revision(
            Batch::new(
                "bus fader edit",
                vec![Command::UpdateAutomationPoint(
                    float_core::UpdateAutomationPoint {
                        target,
                        point_index: 1,
                        expected: point(-1.0),
                        at: point(-8.0).at,
                        value: -8.0,
                    },
                )],
            ),
            revision0,
            service_user_context(1, policy.clone()).with_confirmation(true),
        )
        .unwrap();
    let edited = json(&service);
    let revision1 = service.bus.revision();
    let history1 = service.bus.history().to_vec();
    let cursor1 = service.bus.history_cursor();
    assert_ne!(original, edited);
    assert!(revision1 > revision0);
    assert_eq!(cursor1, cursor0 + 1);
    assert_eq!(history1.len(), history0.len() + 1);
    assert_eq!(bus_points(&service)[1], point(-8.0));
    let graph1 = service.runtime.published_graph_for_test();
    assert!(graph1.semantic_contract_for_test());
    assert!(graph1.generation() > graph0.generation());
    assert!(!std::ptr::eq(&*graph1, &*graph0));
    assert!(!graph1.semantic_model_eq_for_test(&graph0));
    assert_eq!(
        graph1.latency_plan_bytes_for_test(),
        graph0.latency_plan_bytes_for_test()
    );
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph0));
    check_transition(&mut rt, &a, &u, 1200, false, true);
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph1));
    service.undo(&policy, true).unwrap();
    assert_eq!(json(&service), original);
    assert_eq!(bus_points(&service)[1], point(-1.0));
    let revision2 = service.bus.revision();
    assert!(revision2 > revision1);
    assert_eq!(service.bus.history(), history1);
    assert_eq!(service.bus.history_cursor(), cursor0);
    let graph2 = service.runtime.published_graph_for_test();
    assert!(graph2.semantic_contract_for_test());
    assert!(graph2.generation() > graph1.generation());
    assert!(!std::ptr::eq(&*graph2, &*graph1));
    assert!(graph2.semantic_model_eq_for_test(&graph0));
    assert_eq!(
        graph2.latency_plan_bytes_for_test(),
        graph0.latency_plan_bytes_for_test()
    );
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph1));
    check_transition(&mut rt, &a, &u, 2432, true, false);
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph2));
    service.redo(&policy, true).unwrap();
    assert_eq!(json(&service), edited);
    assert_eq!(bus_points(&service)[1], point(-8.0));
    assert!(service.bus.revision() > revision2);
    assert_eq!(service.bus.history(), history1);
    assert_eq!(service.bus.history_cursor(), cursor1);
    let graph3 = service.runtime.published_graph_for_test();
    assert!(graph3.semantic_contract_for_test());
    assert!(graph3.generation() > graph2.generation());
    assert!(!std::ptr::eq(&*graph3, &*graph2));
    assert!(graph3.semantic_model_eq_for_test(&graph1));
    assert_eq!(
        graph3.latency_plan_bytes_for_test(),
        graph1.latency_plan_bytes_for_test()
    );
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph2));
    check_transition(&mut rt, &a, &u, 3664, false, true);
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph3));
}

fn output_pdc_fixture() -> (Project, PlaybackMedia, Vec<f32>, Vec<f32>) {
    let a_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xf001));
    let u_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xf002));
    let bus_id = TrackId::from_uuid(uuid::Uuid::from_u128(BUS));
    let master_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xf004));
    let a_media = MediaId::from_uuid(uuid::Uuid::from_u128(0xf005));
    let u_media = MediaId::from_uuid(uuid::Uuid::from_u128(0xf006));
    let clip = |id, media| {
        Clip::new(
            ClipId::from_uuid(uuid::Uuid::from_u128(id)),
            ClipPlacement::Absolute {
                start: SampleTime::ZERO,
            },
            ClipExtent::samples(FRAMES as i64).unwrap(),
            ClipContent::Audio(
                AudioClipContent::new(media, SampleTime::ZERO, FRAMES as i64, StretchMode::None)
                    .unwrap(),
            ),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap()
    };
    let a = Track::from_parts(
        a_id,
        TrackKind::Audio,
        "A",
        vec![clip(0xf010, a_media)],
        vec![],
        vec![],
        TrackMixState::default(),
    );
    let u = Track::from_parts(
        u_id,
        TrackKind::Audio,
        "U",
        vec![clip(0xf011, u_media)],
        vec![effect(0xf022, "limiter", "float.limiter")],
        vec![],
        TrackMixState::default(),
    );
    let bus = Track::from_parts(
        bus_id,
        TrackKind::Bus,
        "Bus",
        vec![],
        vec![],
        vec![lane(
            0xf031,
            serde_json::json!({"kind": "track_fader", "track": uuid::Uuid::from_u128(BUS)}),
            &[(0, -3.0), (200, -1.0)],
        )],
        TrackMixState::default(),
    );
    let master = Track::from_parts(
        master_id,
        TrackKind::Master,
        "Master",
        vec![],
        vec![],
        vec![],
        TrackMixState::default(),
    );
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(uuid::Uuid::from_u128(0xf007)),
        48_000,
        TempoMap::constant(48_000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let asset = |id, path| {
        MediaAsset::new(
            id,
            None,
            path,
            "history",
            MediaStorageMode::ProxyOnlyRecovered,
        )
    };
    let project = Project::new(
        meta,
        vec![a, u, bus, master],
        MixerState::with_sends(
            Some(master_id),
            vec![SendRoute {
                source: a_id,
                destination: bus_id,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            }],
        ),
        vec![
            asset(a_media, "media/proxy/a.wav"),
            asset(u_media, "media/proxy/u.wav"),
        ],
    )
    .unwrap();
    let a_source: Vec<f32> = (0..FRAMES)
        .flat_map(|n| {
            [
                ((n * 17 % 71) as f32 - 35.0) * 0.0002,
                ((n * 29 % 83) as f32 - 41.0) * 0.00015,
            ]
        })
        .collect();
    let u_source: Vec<f32> = (0..FRAMES)
        .flat_map(|n| {
            [
                ((n * 13 % 67) as f32 - 33.0) * 0.00013,
                ((n * 31 % 79) as f32 - 39.0) * 0.00011,
            ]
        })
        .collect();
    let media = PlaybackMedia::from([
        (
            a_media,
            MediaBuffer::new(Arc::<[f32]>::from(a_source.clone()), 2, 48_000).unwrap(),
        ),
        (
            u_media,
            MediaBuffer::new(Arc::<[f32]>::from(u_source.clone()), 2, 48_000).unwrap(),
        ),
    ]);
    (project, media, a_source, u_source)
}

fn output_pdc_reference(a: &[f32], u: &[f32], frame: usize, schedule: &[(usize, f64)]) -> [f32; 2] {
    if frame < LATENCY || frame - LATENCY >= FRAMES {
        return [0.0; 2];
    }
    let content = frame - LATENCY;
    let value = schedule
        .iter()
        .rev()
        .find(|(at, _)| *at <= content)
        .map_or(-1.0, |(_, value)| *value);
    let db = if content < 200 { -3.0 } else { value };
    let gain = 10.0_f64.powf(db / 20.0) as f32;
    std::array::from_fn(|ch| a[content * 2 + ch] + u[content * 2 + ch] + a[content * 2 + ch] * gain)
}

fn output_pdc_samples(
    a: &[f32],
    u: &[f32],
    start: usize,
    frames: usize,
    schedule: &[(usize, f64)],
) -> Vec<f32> {
    (start..start + frames)
        .flat_map(|n| output_pdc_reference(a, u, n, schedule))
        .collect()
}

fn output_pdc_history(operation: usize) {
    let (project, media, a, u) = output_pdc_fixture();
    let mut service =
        EngineService::new_with_semantic_bus_fader_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    let original = json(&service);
    let revision0 = service.bus.revision();
    let history0 = service.bus.history().to_vec();
    let cursor0 = service.bus.history_cursor();
    assert_eq!(bus_points(&service).len(), 2);
    assert_eq!(bus_points(&service)[1], point(-1.0));
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut frame = 1200;
    let mut schedule = Vec::new();
    check(
        &process(&mut rt, frame),
        &output_pdc_samples(&a, &u, 0, frame, &schedule),
        frame,
    );
    let bus_id = TrackId::from_uuid(uuid::Uuid::from_u128(BUS));
    let initial = service.runtime.published_graph_for_test();
    assert!(initial.semantic_contract_for_test());
    assert_eq!(initial.render_audit().endpoint_lag_frames, Some(96));
    assert_eq!(initial.main_output_delay_frames_for_test(bus_id), Some(96));
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*initial));
    let mut edited = Vec::new();
    let mut history1 = history0.clone();
    let mut cursor1 = cursor0;
    let mut revision = revision0;
    for index in 0..=operation {
        let previous = service.runtime.published_graph_for_test();
        match index {
            0 => {
                service
                    .apply_batch_at_revision(
                        Batch::new(
                            "bus fader output PDC edit",
                            vec![Command::UpdateAutomationPoint(
                                float_core::UpdateAutomationPoint {
                                    target: format!("track:{}:fader", uuid::Uuid::from_u128(BUS)),
                                    point_index: 1,
                                    expected: point(-1.0),
                                    at: point(-8.0).at,
                                    value: -8.0,
                                },
                            )],
                        ),
                        revision,
                        service_user_context(1, policy.clone()).with_confirmation(true),
                    )
                    .unwrap();
                edited = json(&service);
                history1 = service.bus.history().to_vec();
                cursor1 = service.bus.history_cursor();
                assert_ne!(original, edited);
                assert_eq!(history1.len(), history0.len() + 1);
                assert_eq!(cursor1, cursor0 + 1);
            }
            1 => {
                service.undo(&policy, true).unwrap();
            }
            2 => {
                service.redo(&policy, true).unwrap();
            }
            _ => unreachable!(),
        }
        let value = if index == 1 { -1.0 } else { -8.0 };
        assert_eq!(bus_points(&service)[1], point(value));
        assert_eq!(
            json(&service),
            if index == 1 {
                original.clone()
            } else {
                edited.clone()
            }
        );
        assert!(service.bus.revision() > revision);
        revision = service.bus.revision();
        assert_eq!(service.bus.history(), history1);
        assert_eq!(
            service.bus.history_cursor(),
            if index == 1 { cursor0 } else { cursor1 }
        );
        let candidate = service.runtime.published_graph_for_test();
        assert!(candidate.semantic_contract_for_test());
        assert_eq!(candidate.render_audit().endpoint_lag_frames, Some(96));
        assert_eq!(
            candidate.main_output_delay_frames_for_test(bus_id),
            Some(96)
        );
        assert!(candidate.generation() > previous.generation());
        assert!(!std::ptr::eq(&*candidate, &*previous));
        assert_eq!(
            candidate.latency_plan_bytes_for_test(),
            initial.latency_plan_bytes_for_test()
        );
        assert_eq!(candidate.semantic_model_eq_for_test(&initial), index == 1);
        assert!(std::ptr::eq(
            rt.active_graph_for_test().unwrap(),
            &*previous
        ));
        let prior = output_pdc_reference(&a, &u, frame - 1, &schedule);
        schedule.push((frame, value));
        if index == operation {
            let mut expected = output_pdc_samples(&a, &u, frame, 720, &schedule);
            for (i, pair) in expected.chunks_exact_mut(2).enumerate() {
                let mix = i as f32 / 720.0;
                for ch in 0..2 {
                    pair[ch] = prior[ch] + (pair[ch] - prior[ch]) * mix;
                }
            }
            check(&process(&mut rt, 720), &expected, 720);
            check(
                &process(&mut rt, 512),
                &output_pdc_samples(&a, &u, frame + 720, 512, &schedule),
                512,
            );
        } else {
            process(&mut rt, 720 + LATENCY);
            let remaining = 512 - LATENCY;
            check(
                &process(&mut rt, remaining),
                &output_pdc_samples(&a, &u, frame + 720 + LATENCY, remaining, &schedule),
                remaining,
            );
        }
        let active = rt.active_graph_for_test().unwrap();
        assert!(std::ptr::eq(active, &*candidate));
        assert!(active.semantic_contract_for_test());
        assert_eq!(active.render_audit().endpoint_lag_frames, Some(96));
        assert_eq!(active.main_output_delay_frames_for_test(bus_id), Some(96));
        frame += 720 + 512;
    }
}

#[test]
fn bus_fader_output_pdc_history_edit() {
    output_pdc_history(0);
}

#[test]
fn bus_fader_output_pdc_history_undo() {
    output_pdc_history(1);
}

#[test]
fn bus_fader_output_pdc_history_redo() {
    output_pdc_history(2);
}

// Disabled ordinary sends remain in the compiler's send vector, even though
// they do not participate in the bus input program.
fn output_pdc_with_routes(nested: bool) -> (Project, PlaybackMedia, Vec<f32>, Vec<f32>) {
    let (base, media, a, u) = output_pdc_fixture();
    let bus = TrackId::from_uuid(uuid::Uuid::from_u128(BUS));
    let mut tracks = base.tracks().to_vec();
    let mut sends = base.mixer().sends().to_vec();
    if nested {
        let bus1 = TrackId::from_uuid(uuid::Uuid::from_u128(0xf101));
        tracks.push(Track::from_parts(
            bus1,
            TrackKind::Bus,
            "Bus 1",
            vec![],
            vec![],
            vec![],
            TrackMixState::default(),
        ));
        sends.push(SendRoute {
            source: bus,
            destination: bus1,
            gain: Db::UNITY,
            enabled: true,
            pre_fader: false,
            source_output: None,
            destination_input: None,
        });
    } else {
        sends.insert(
            0,
            SendRoute {
                source: TrackId::from_uuid(uuid::Uuid::from_u128(0xf002)),
                destination: bus,
                gain: Db::UNITY,
                enabled: false,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            },
        );
    }
    let project = Project::new(
        base.meta().clone(),
        tracks,
        MixerState::with_sends(
            Some(TrackId::from_uuid(uuid::Uuid::from_u128(0xf004))),
            sends,
        ),
        base.pool().to_vec(),
    )
    .unwrap();
    (project, media, a, u)
}

fn output_pdc_unrelated_send_history(operation: usize) {
    let (project, media, a, u) = output_pdc_with_routes(false);
    let mut service =
        EngineService::new_with_semantic_bus_fader_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    let original = json(&service);
    let history0 = service.bus.history().to_vec();
    let cursor0 = service.bus.history_cursor();
    let mut revision = service.bus.revision();
    let bus = TrackId::from_uuid(uuid::Uuid::from_u128(BUS));
    let source = TrackId::from_uuid(uuid::Uuid::from_u128(0xf002));
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut frame = 1200;
    check(
        &process(&mut rt, frame),
        &output_pdc_samples(&a, &u, 0, frame, &[]),
        frame,
    );
    let initial = service.runtime.published_graph_for_test();
    assert!(initial.semantic_contract_for_test());
    assert_eq!(initial.render_audit().endpoint_lag_frames, Some(96));
    assert_eq!(initial.main_output_delay_frames_for_test(bus), Some(96));
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*initial));
    let mut removed = Vec::new();
    let mut history1 = history0.clone();
    let mut cursor1 = cursor0;
    for index in 0..=operation {
        let previous = service.runtime.published_graph_for_test();
        match index {
            0 => {
                service
                    .apply_batch_at_revision(
                        Batch::new(
                            "remove unrelated send",
                            vec![Command::RemoveSend(float_core::RemoveSend {
                                source,
                                destination: bus,
                            })],
                        ),
                        revision,
                        service_user_context(1, policy.clone()).with_confirmation(true),
                    )
                    .unwrap();
                removed = json(&service);
                history1 = service.bus.history().to_vec();
                cursor1 = service.bus.history_cursor();
                assert_ne!(original, removed);
                assert_eq!(history1.len(), history0.len() + 1);
                assert_eq!(cursor1, cursor0 + 1);
            }
            1 => {
                service.undo(&policy, true).unwrap();
            }
            2 => {
                service.redo(&policy, true).unwrap();
            }
            _ => unreachable!(),
        }
        assert_eq!(
            json(&service),
            if index == 1 {
                original.clone()
            } else {
                removed.clone()
            }
        );
        assert!(service.bus.revision() > revision);
        revision = service.bus.revision();
        assert_eq!(service.bus.history(), history1);
        assert_eq!(
            service.bus.history_cursor(),
            if index == 1 { cursor0 } else { cursor1 }
        );
        let sends = service.project().mixer().sends();
        assert_eq!(sends.len(), if index == 1 { 2 } else { 1 });
        assert_eq!(
            sends.last().unwrap().source,
            TrackId::from_uuid(uuid::Uuid::from_u128(0xf001))
        );
        assert!(sends.last().unwrap().enabled);
        if index == 1 {
            assert_eq!(sends[0].source, source);
            assert!(!sends[0].enabled);
        }
        let candidate = service.runtime.published_graph_for_test();
        assert!(candidate.semantic_contract_for_test());
        assert_eq!(candidate.render_audit().endpoint_lag_frames, Some(96));
        assert_eq!(candidate.main_output_delay_frames_for_test(bus), Some(96));
        assert!(candidate.generation() > previous.generation());
        assert!(!std::ptr::eq(&*candidate, &*previous));
        assert!(std::ptr::eq(
            rt.active_graph_for_test().unwrap(),
            &*previous
        ));
        if index == operation {
            let prior = output_pdc_reference(&a, &u, frame - 1, &[]);
            let mut expected = output_pdc_samples(&a, &u, frame, 720, &[]);
            for (i, pair) in expected.chunks_exact_mut(2).enumerate() {
                let mix = i as f32 / 720.0;
                for ch in 0..2 {
                    pair[ch] = prior[ch] + (pair[ch] - prior[ch]) * mix;
                }
            }
            let transition = process(&mut rt, 720);
            assert!(std::ptr::eq(
                rt.active_graph_for_test().unwrap(),
                &*candidate
            ));
            check(&transition, &expected, 720);
            check(
                &process(&mut rt, 512),
                &output_pdc_samples(&a, &u, frame + 720, 512, &[]),
                512,
            );
        } else {
            process(&mut rt, 720 + LATENCY);
            check(
                &process(&mut rt, 512 - LATENCY),
                &output_pdc_samples(&a, &u, frame + 720 + LATENCY, 512 - LATENCY, &[]),
                512 - LATENCY,
            );
        }
        let active = rt.active_graph_for_test().unwrap();
        assert!(std::ptr::eq(active, &*candidate));
        assert!(active.semantic_contract_for_test());
        assert_eq!(active.render_audit().endpoint_lag_frames, Some(96));
        assert_eq!(active.main_output_delay_frames_for_test(bus), Some(96));
        frame += 720 + 512;
    }
}

#[test]
fn bus_fader_output_pdc_unrelated_send_remove() {
    output_pdc_unrelated_send_history(0);
}
#[test]
fn bus_fader_output_pdc_unrelated_send_undo() {
    output_pdc_unrelated_send_history(1);
}
#[test]
fn bus_fader_output_pdc_unrelated_send_redo() {
    output_pdc_unrelated_send_history(2);
}

fn nested_output_pdc_samples(
    a: &[f32],
    u: &[f32],
    start: usize,
    frames: usize,
    schedule: &[(usize, f64)],
) -> Vec<f32> {
    (start..start + frames)
        .flat_map(|frame| {
            let single = output_pdc_reference(a, u, frame, schedule);
            if frame < LATENCY || frame - LATENCY >= FRAMES {
                return single;
            }
            let content = frame - LATENCY;
            let value = schedule
                .iter()
                .rev()
                .find(|(at, _)| *at <= content)
                .map_or(-1.0, |(_, value)| *value);
            let db = if content < 200 { -3.0 } else { value };
            let gain = 10.0_f64.powf(db / 20.0) as f32;
            std::array::from_fn(|ch| single[ch] + a[content * 2 + ch] * gain)
        })
        .collect()
}

#[test]
fn bus_fader_output_pdc_nested_bus_edit() {
    let (project, media, a, u) = output_pdc_with_routes(true);
    let mut service =
        EngineService::new_with_semantic_bus_fader_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    let bus0 = TrackId::from_uuid(uuid::Uuid::from_u128(BUS));
    let bus1 = TrackId::from_uuid(uuid::Uuid::from_u128(0xf101));
    let original = json(&service);
    let revision = service.bus.revision();
    let history = service.bus.history().len();
    let cursor = service.bus.history_cursor();
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let frame = 1200;
    check(
        &process(&mut rt, frame),
        &nested_output_pdc_samples(&a, &u, 0, frame, &[]),
        frame,
    );
    let previous = service.runtime.published_graph_for_test();
    assert!(previous.semantic_contract_for_test());
    assert_eq!(previous.render_audit().endpoint_lag_frames, Some(96));
    assert_eq!(previous.main_output_delay_frames_for_test(bus0), Some(96));
    assert_eq!(previous.main_output_delay_frames_for_test(bus1), Some(96));
    assert!(std::ptr::eq(
        rt.active_graph_for_test().unwrap(),
        &*previous
    ));
    service
        .apply_batch_at_revision(
            Batch::new(
                "nested bus fader edit",
                vec![Command::UpdateAutomationPoint(
                    float_core::UpdateAutomationPoint {
                        target: format!("track:{}:fader", uuid::Uuid::from_u128(BUS)),
                        point_index: 1,
                        expected: point(-1.0),
                        at: point(-8.0).at,
                        value: -8.0,
                    },
                )],
            ),
            revision,
            service_user_context(1, policy).with_confirmation(true),
        )
        .unwrap();
    assert_ne!(json(&service), original);
    assert_eq!(bus_points(&service)[1], point(-8.0));
    assert!(service.bus.revision() > revision);
    assert_eq!(service.bus.history().len(), history + 1);
    assert_eq!(service.bus.history_cursor(), cursor + 1);
    let candidate = service.runtime.published_graph_for_test();
    assert!(candidate.semantic_contract_for_test());
    assert_eq!(candidate.render_audit().endpoint_lag_frames, Some(96));
    assert_eq!(candidate.main_output_delay_frames_for_test(bus0), Some(96));
    assert_eq!(candidate.main_output_delay_frames_for_test(bus1), Some(96));
    assert!(candidate.generation() > previous.generation());
    assert!(!std::ptr::eq(&*candidate, &*previous));
    assert!(std::ptr::eq(
        rt.active_graph_for_test().unwrap(),
        &*previous
    ));
    let prior = nested_output_pdc_samples(&a, &u, frame - 1, 1, &[]);
    let schedule = [(frame, -8.0)];
    let mut expected = nested_output_pdc_samples(&a, &u, frame, 720, &schedule);
    for (i, pair) in expected.chunks_exact_mut(2).enumerate() {
        let mix = i as f32 / 720.0;
        for ch in 0..2 {
            pair[ch] = prior[ch] + (pair[ch] - prior[ch]) * mix;
        }
    }
    let transition = process(&mut rt, 720);
    assert!(std::ptr::eq(
        rt.active_graph_for_test().unwrap(),
        &*candidate
    ));
    check(&transition, &expected, 720);
    check(
        &process(&mut rt, 512),
        &nested_output_pdc_samples(&a, &u, frame + 720, 512, &schedule),
        512,
    );
    let active = rt.active_graph_for_test().unwrap();
    assert!(std::ptr::eq(active, &*candidate));
    assert!(active.semantic_contract_for_test());
    assert_eq!(active.render_audit().endpoint_lag_frames, Some(96));
    assert_eq!(active.main_output_delay_frames_for_test(bus0), Some(96));
    assert_eq!(active.main_output_delay_frames_for_test(bus1), Some(96));
}

#[test]
fn m1_bus_fader_skipped_makeup_edit_undo_preserves_active_dsp_history() {
    let (project, media, a, u) = fixture();
    let mut service =
        EngineService::new_with_semantic_bus_fader_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    let original = json(&service);
    let revision0 = service.bus.revision();
    let history0 = service.bus.history().to_vec();
    let cursor0 = service.bus.history_cursor();
    let track_a = TrackId::from_uuid(uuid::Uuid::from_u128(0xf001));
    let track_u = TrackId::from_uuid(uuid::Uuid::from_u128(0xf002));
    let makeup_points = |service: &EngineService| {
        service
            .project()
            .tracks()
            .iter()
            .find(|track| track.id() == track_a)
            .unwrap()
            .automation()[0]
            .points()
            .to_vec()
    };
    assert_eq!(makeup_points(&service)[1], point(6.0));
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let frame = 1200;
    check(
        &process(&mut rt, frame),
        &model(&a, &u, 0, frame, false, false),
        frame,
    );
    let graph0 = service.runtime.published_graph_for_test();
    assert!(graph0.bus_fader_contract_for_test());
    assert_eq!(graph0.render_audit().endpoint_lag_frames, Some(96));
    assert_eq!(graph0.main_output_delay_frames_for_test(track_u), Some(96));
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph0));

    service
        .apply_batch_at_revision(
            Batch::new(
                "makeup point edit",
                vec![Command::UpdateAutomationPoint(
                    float_core::UpdateAutomationPoint {
                        target: format!("{}:makeup_gain_db", uuid::Uuid::from_u128(0xf021)),
                        point_index: 1,
                        expected: point(6.0),
                        at: point(8.0).at,
                        value: 8.0,
                    },
                )],
            ),
            revision0,
            service_user_context(1, policy.clone()).with_confirmation(true),
        )
        .unwrap();
    assert_ne!(json(&service), original);
    assert_eq!(makeup_points(&service)[1], point(8.0));
    let revision1 = service.bus.revision();
    let history1 = service.bus.history().to_vec();
    assert!(revision1 > revision0);
    assert_eq!(history1.len(), history0.len() + 1);
    assert_eq!(service.bus.history_cursor(), cursor0 + 1);
    let graph1 = service.runtime.published_graph_for_test();
    assert!(graph1.bus_fader_contract_for_test());
    assert!(graph1.generation() > graph0.generation());
    assert!(!std::ptr::eq(&*graph1, &*graph0));
    assert!(!graph1.semantic_model_eq_for_test(&graph0));
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph0));

    service.undo(&policy, true).unwrap();
    assert_eq!(json(&service), original);
    assert_eq!(makeup_points(&service)[1], point(6.0));
    assert!(service.bus.revision() > revision1);
    assert_eq!(service.bus.history(), history1);
    assert_eq!(service.bus.history_cursor(), cursor0);
    let graph2 = service.runtime.published_graph_for_test();
    assert!(graph2.bus_fader_contract_for_test());
    assert!(graph2.generation() > graph1.generation());
    assert!(!std::ptr::eq(&*graph2, &*graph1));
    assert!(graph2.semantic_model_eq_for_test(&graph0));
    assert_eq!(
        graph2.latency_plan_bytes_for_test(),
        graph0.latency_plan_bytes_for_test()
    );
    assert_eq!(graph2.main_output_delay_frames_for_test(track_u), Some(96));
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph0));

    let previous = model(&a, &u, frame - 1, 1, false, false);
    let mut expected = model(&a, &u, frame, 720, false, false);
    for (i, pair) in expected.chunks_exact_mut(2).enumerate() {
        let mix = i as f32 / 720.0;
        for ch in 0..2 {
            pair[ch] = previous[ch] + (pair[ch] - previous[ch]) * mix;
        }
    }
    let transition = process(&mut rt, 720);
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph2));
    assert!(
        matches!(rt.pdc_history_copy_for_test(), crate::graph::PdcHistoryCopy::Copied { delays } if delays > 0)
    );
    assert!(graph2.pdc_history_copied_for_test(track_u));
    check(&transition, &expected, 720);
    check(
        &process(&mut rt, 512),
        &model(&a, &u, frame + 720, 512, false, false),
        512,
    );
}

#[test]
fn m1_bus_fader_skipped_makeup_with_output_pdc_undo() {
    let (base, media, a, u) = fixture();
    let track_a = TrackId::from_uuid(uuid::Uuid::from_u128(0xf001));
    let track_u = TrackId::from_uuid(uuid::Uuid::from_u128(0xf002));
    let bus = TrackId::from_uuid(uuid::Uuid::from_u128(BUS));
    let mut tracks = base.tracks().to_vec();
    tracks[0] = Track::from_parts(
        track_a,
        TrackKind::Audio,
        "A",
        base.tracks()[0].clips().to_vec(),
        vec![effect(0xf021, "compressor", "float.comp")],
        base.tracks()[0].automation().to_vec(),
        TrackMixState::default(),
    );
    tracks[1] = Track::from_parts(
        track_u,
        TrackKind::Audio,
        "U",
        base.tracks()[1].clips().to_vec(),
        vec![effect(0xf020, "limiter", "float.limiter")],
        vec![],
        TrackMixState::default(),
    );
    let project = Project::new(
        base.meta().clone(),
        tracks,
        MixerState::with_sends(
            Some(TrackId::from_uuid(uuid::Uuid::from_u128(0xf004))),
            base.mixer().sends().to_vec(),
        ),
        base.pool().to_vec(),
    )
    .unwrap();
    let mut service =
        EngineService::new_with_semantic_bus_fader_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    let original = json(&service);
    let revision0 = service.bus.revision();
    let history0 = service.bus.history().to_vec();
    let cursor0 = service.bus.history_cursor();
    let makeup_points = |service: &EngineService| {
        service
            .project()
            .tracks()
            .iter()
            .find(|track| track.id() == track_a)
            .unwrap()
            .automation()[0]
            .points()
            .to_vec()
    };
    assert_eq!(makeup_points(&service)[1], point(6.0));
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let frame = 1200;
    check(
        &process(&mut rt, frame),
        &model(&a, &u, 0, frame, false, false),
        frame,
    );
    let graph0 = service.runtime.published_graph_for_test();
    assert!(graph0.bus_fader_contract_for_test());
    assert_eq!(graph0.render_audit().endpoint_lag_frames, Some(96));
    assert_eq!(graph0.track_latency_plan(track_a), Some((0, 0)));
    assert_eq!(graph0.track_latency_plan(track_u), Some((0, 96)));
    assert_eq!(graph0.main_output_delay_frames_for_test(track_a), Some(96));
    assert_eq!(graph0.main_output_delay_frames_for_test(bus), Some(96));
    assert_eq!(graph0.main_output_delay_frames_for_test(track_u), Some(0));
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph0));

    service
        .apply_batch_at_revision(
            Batch::new(
                "makeup point edit",
                vec![Command::UpdateAutomationPoint(
                    float_core::UpdateAutomationPoint {
                        target: format!("{}:makeup_gain_db", uuid::Uuid::from_u128(0xf021)),
                        point_index: 1,
                        expected: point(6.0),
                        at: point(8.0).at,
                        value: 8.0,
                    },
                )],
            ),
            revision0,
            service_user_context(1, policy.clone()).with_confirmation(true),
        )
        .unwrap();
    assert_ne!(json(&service), original);
    assert_eq!(makeup_points(&service)[1], point(8.0));
    let revision1 = service.bus.revision();
    let history1 = service.bus.history().to_vec();
    assert!(revision1 > revision0);
    assert_eq!(history1.len(), history0.len() + 1);
    assert_eq!(service.bus.history_cursor(), cursor0 + 1);
    let graph1 = service.runtime.published_graph_for_test();
    assert!(graph1.bus_fader_contract_for_test());
    assert!(graph1.generation() > graph0.generation());
    assert!(!std::ptr::eq(&*graph1, &*graph0));
    assert!(!graph1.semantic_model_eq_for_test(&graph0));
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph0));

    service.undo(&policy, true).unwrap();
    assert_eq!(json(&service), original);
    assert_eq!(makeup_points(&service)[1], point(6.0));
    assert!(service.bus.revision() > revision1);
    assert_eq!(service.bus.history(), history1);
    assert_eq!(service.bus.history_cursor(), cursor0);
    let graph2 = service.runtime.published_graph_for_test();
    assert!(graph2.bus_fader_contract_for_test());
    assert!(graph2.generation() > graph1.generation());
    assert!(!std::ptr::eq(&*graph2, &*graph1));
    assert!(graph2.semantic_model_eq_for_test(&graph0));
    assert_eq!(
        graph2.latency_plan_bytes_for_test(),
        graph0.latency_plan_bytes_for_test()
    );
    assert_eq!(graph2.main_output_delay_frames_for_test(track_a), Some(96));
    assert_eq!(graph2.main_output_delay_frames_for_test(bus), Some(96));
    assert_eq!(graph2.main_output_delay_frames_for_test(track_u), Some(0));
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph0));

    let previous = model(&a, &u, frame - 1, 1, false, false);
    let mut expected = model(&a, &u, frame, 720, false, false);
    for (i, pair) in expected.chunks_exact_mut(2).enumerate() {
        let mix = i as f32 / 720.0;
        for ch in 0..2 {
            pair[ch] = previous[ch] + (pair[ch] - previous[ch]) * mix;
        }
    }
    let transition = process(&mut rt, 720);
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph2));
    let a_copied = graph2.pdc_history_copied_for_test(track_a);
    let bus_copied = graph2.pdc_history_copied_for_test(bus);
    eprintln!("PDC history copied: A={a_copied}, Bus={bus_copied}");
    let tail = process(&mut rt, 512);
    check(&transition, &expected, 720);
    check(&tail, &model(&a, &u, frame + 720, 512, false, false), 512);
}
