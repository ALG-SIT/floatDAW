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
        vec![
            lane(
                0xf031,
                serde_json::json!({"kind": "track_fader", "track": uuid::Uuid::from_u128(BUS)}),
                &[(0, -3.0), (200, -1.0)],
            ),
            lane(
                0xf032,
                serde_json::json!({"kind": "track_pan", "track": uuid::Uuid::from_u128(BUS)}),
                &[(0, -0.2), (200, 0.25)],
            ),
        ],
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
        .automation()[1]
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

fn output_pdc_reference(a: &[f32], u: &[f32], frame: usize, schedule: &[(usize, f64)]) -> [f32; 2] {
    if frame < LATENCY || frame - LATENCY >= FRAMES {
        return [0.0; 2];
    }
    let content = frame - LATENCY;
    let pan = if content < 200 {
        -0.2
    } else {
        schedule
            .iter()
            .rev()
            .find(|(at, _)| *at <= content)
            .map_or(0.25, |(_, value)| *value)
    };
    let gain = 10.0_f64.powf(if content < 200 {
        -3.0 / 20.0
    } else {
        -1.0 / 20.0
    }) as f32;
    let balance = [
        if pan > 0.0 { 1.0 - pan } else { 1.0 },
        if pan < 0.0 { 1.0 + pan } else { 1.0 },
    ];
    std::array::from_fn(|ch| {
        a[content * 2 + ch] + u[content * 2 + ch] + a[content * 2 + ch] * gain * balance[ch] as f32
    })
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
        EngineService::new_with_semantic_bus_pan_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    let original = json(&service);
    let revision0 = service.bus.revision();
    let history0 = service.bus.history().to_vec();
    let cursor0 = service.bus.history_cursor();
    assert_eq!(bus_points(&service).len(), 2);
    assert_eq!(bus_points(&service)[1], point(0.25));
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
    assert!(initial.bus_pan_contract_for_test());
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
                            "bus pan output PDC edit",
                            vec![Command::UpdateAutomationPoint(
                                float_core::UpdateAutomationPoint {
                                    target: format!("track:{}:pan", uuid::Uuid::from_u128(BUS)),
                                    point_index: 1,
                                    expected: point(0.25),
                                    at: point(-0.75).at,
                                    value: -0.75,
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
        let value = if index == 1 { 0.25 } else { -0.75 };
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
        assert!(candidate.bus_pan_contract_for_test());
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
        assert!(active.bus_pan_contract_for_test());
        assert_eq!(active.render_audit().endpoint_lag_frames, Some(96));
        assert_eq!(active.main_output_delay_frames_for_test(bus_id), Some(96));
        frame += 720 + 512;
    }
}

#[test]
fn bus_pan_output_pdc_history_edit() {
    output_pdc_history(0);
}

#[test]
fn bus_pan_output_pdc_history_undo() {
    output_pdc_history(1);
}

#[test]
fn bus_pan_output_pdc_history_redo() {
    output_pdc_history(2);
}

#[test]
fn bus_pan_metadata_rename_undo_redo_preserves_history_and_waveform() {
    let (project, media, a, u) = output_pdc_fixture();
    let mut service =
        EngineService::new_with_semantic_bus_pan_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    let original = json(&service);
    let cursor0 = service.bus.history_cursor();
    let revision0 = service.bus.revision();
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    check(
        &process(&mut rt, 1200),
        &output_pdc_samples(&a, &u, 0, 1200, &[]),
        1200,
    );
    let mut frame = 1200;
    let initial = service.runtime.published_graph_for_test();
    let mut revision = revision0;
    let mut edited = Vec::new();
    let mut history = Vec::new();
    for operation in 0..3 {
        match operation {
            0 => {
                service
                    .apply_batch_at_revision(
                        Batch::new(
                            "rename bus",
                            vec![Command::RenameTrack(float_core::RenameTrack {
                                track: TrackId::from_uuid(uuid::Uuid::from_u128(BUS)),
                                name: "Renamed Bus".into(),
                            })],
                        ),
                        revision,
                        service_user_context(1, policy.clone()).with_confirmation(true),
                    )
                    .unwrap();
                edited = json(&service);
                history = service.bus.history().to_vec();
                assert_ne!(edited, original);
            }
            1 => {
                service.undo(&policy, true).unwrap();
            }
            2 => {
                service.redo(&policy, true).unwrap();
            }
            _ => unreachable!(),
        }
        assert!(service.bus.revision() > revision);
        revision = service.bus.revision();
        assert_eq!(service.bus.history(), history);
        assert_eq!(
            service.bus.history_cursor(),
            if operation == 1 { cursor0 } else { cursor0 + 1 }
        );
        assert_eq!(
            json(&service),
            if operation == 1 {
                original.clone()
            } else {
                edited.clone()
            }
        );
        let graph = service.runtime.published_graph_for_test();
        assert!(graph.bus_pan_contract_for_test());
        assert!(graph.semantic_model_eq_for_test(&initial));
        assert_eq!(
            graph.latency_plan_bytes_for_test(),
            initial.latency_plan_bytes_for_test()
        );
        let prior = output_pdc_reference(&a, &u, frame - 1, &[]);
        let mut expected = output_pdc_samples(&a, &u, frame, 720, &[]);
        for (i, pair) in expected.chunks_exact_mut(2).enumerate() {
            let mix = i as f32 / 720.0;
            for ch in 0..2 {
                pair[ch] = prior[ch] + (pair[ch] - prior[ch]) * mix;
            }
        }
        check(&process(&mut rt, 720), &expected, 720);
        check(
            &process(&mut rt, 512),
            &output_pdc_samples(&a, &u, frame + 720, 512, &[]),
            512,
        );
        frame += 1232;
    }
}

#[test]
fn bus_pan_unadopted_edit_then_undo_retains_active_delay_history() {
    let (base, media, a, u) = output_pdc_fixture();
    let track_a = TrackId::from_uuid(uuid::Uuid::from_u128(0xf001));
    let bus = TrackId::from_uuid(uuid::Uuid::from_u128(BUS));
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xf021));
    let mut tracks = base.tracks().to_vec();
    tracks[0] = Track::from_parts(
        track_a,
        TrackKind::Audio,
        "A",
        base.tracks()[0].clips().to_vec(),
        vec![effect(0xf021, "compressor", "float.comp")],
        vec![lane(
            0xf033,
            serde_json::json!({"kind": "plugin", "instance_id": uuid::Uuid::from_u128(0xf021),
            "stable_slot_id": "compressor", "plugin_id": {"backend": "built_in", "id": "float.comp"},
            "param_id": "makeup_gain_db"}),
            &[(0, 0.1), (200, 6.0)],
        )],
        TrackMixState::default(),
    );
    let project = Project::new(
        base.meta().clone(),
        tracks,
        base.mixer().clone(),
        base.pool().to_vec(),
    )
    .unwrap();
    let scaled: Vec<f32> = a
        .iter()
        .enumerate()
        .map(|(i, sample)| {
            *sample * 10.0_f64.powf(if i / 2 < 200 { 0.1 / 20.0 } else { 6.0 / 20.0 }) as f32
        })
        .collect();
    let mut service =
        EngineService::new_with_semantic_bus_pan_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    let original = json(&service);
    let revision = service.bus.revision();
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    check(
        &process(&mut rt, 1200),
        &output_pdc_samples(&scaled, &u, 0, 1200, &[]),
        1200,
    );
    let graph_a = service.runtime.published_graph_for_test();
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph_a));
    assert_eq!(graph_a.main_output_delay_frames_for_test(track_a), Some(96));
    assert_eq!(graph_a.main_output_delay_frames_for_test(bus), Some(96));
    #[cfg(feature = "test-builtin-state-observation")]
    let state_a = graph_a
        .builtin_compressor_state_words_for_test(instance)
        .unwrap();
    service
        .apply_batch_at_revision(
            Batch::new(
                "pan and makeup",
                vec![
                    Command::UpdateAutomationPoint(float_core::UpdateAutomationPoint {
                        target: format!("track:{}:pan", uuid::Uuid::from_u128(BUS)),
                        point_index: 1,
                        expected: point(0.25),
                        at: point(-0.75).at,
                        value: -0.75,
                    }),
                    Command::UpdateAutomationPoint(float_core::UpdateAutomationPoint {
                        target: format!("{}:makeup_gain_db", uuid::Uuid::from_u128(0xf021)),
                        point_index: 1,
                        expected: point(6.0),
                        at: point(8.0).at,
                        value: 8.0,
                    }),
                ],
            ),
            revision,
            service_user_context(1, policy.clone()).with_confirmation(true),
        )
        .unwrap();
    let graph_b = service.runtime.published_graph_for_test();
    assert!(!graph_b.semantic_model_eq_for_test(&graph_a));
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph_a));
    service.undo(&policy, true).unwrap();
    assert_eq!(json(&service), original);
    let graph_c = service.runtime.published_graph_for_test();
    assert!(graph_c.bus_pan_contract_for_test());
    assert!(graph_c.semantic_model_eq_for_test(&graph_a));
    assert_eq!(
        graph_c.latency_plan_bytes_for_test(),
        graph_a.latency_plan_bytes_for_test()
    );
    assert_eq!(graph_c.main_output_delay_frames_for_test(track_a), Some(96));
    assert_eq!(graph_c.main_output_delay_frames_for_test(bus), Some(96));
    assert!(graph_c.generation() > graph_b.generation());
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph_a));
    #[cfg(feature = "test-builtin-state-observation")]
    assert_eq!(
        graph_c
            .builtin_compressor_state_words_for_test(instance)
            .unwrap(),
        state_a
    );
    #[cfg(not(feature = "test-builtin-state-observation"))]
    let _ = instance;
    let prior = output_pdc_reference(&scaled, &u, 1199, &[]);
    let mut expected = output_pdc_samples(&scaled, &u, 1200, 720, &[]);
    for (i, pair) in expected.chunks_exact_mut(2).enumerate() {
        let mix = i as f32 / 720.0;
        for ch in 0..2 {
            pair[ch] = prior[ch] + (pair[ch] - prior[ch]) * mix;
        }
    }
    check(&process(&mut rt, 720), &expected, 720);
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph_c));
    assert!(graph_c.pdc_history_copied_for_test(track_a));
    assert!(graph_c.pdc_history_copied_for_test(bus));
    check(
        &process(&mut rt, 512),
        &output_pdc_samples(&scaled, &u, 1920, 512, &[]),
        512,
    );
}

fn nested_pan_fixture() -> (Project, PlaybackMedia, Vec<f32>, Vec<f32>) {
    let (base, media, a, u) = output_pdc_fixture();
    let source = TrackId::from_uuid(uuid::Uuid::from_u128(0xf001));
    let bus = TrackId::from_uuid(uuid::Uuid::from_u128(BUS));
    let nested = TrackId::from_uuid(uuid::Uuid::from_u128(0xf101));
    let mut tracks = base.tracks().to_vec();
    tracks[0] = Track::from_parts(
        source,
        TrackKind::Audio,
        "A",
        base.tracks()[0].clips().to_vec(),
        vec![],
        vec![
            lane(
                0xf110,
                serde_json::json!({"kind": "track_fader", "track": uuid::Uuid::from_u128(0xf001)}),
                &[(0, -6.0)],
            ),
            lane(
                0xf111,
                serde_json::json!({"kind": "track_pan", "track": uuid::Uuid::from_u128(0xf001)}),
                &[(0, 0.4)],
            ),
        ],
        TrackMixState::default(),
    );
    tracks.push(Track::from_parts(
        nested,
        TrackKind::Bus,
        "Nested",
        vec![],
        vec![],
        vec![],
        TrackMixState::default(),
    ));
    let route = |source, destination, pre_fader| SendRoute {
        source,
        destination,
        gain: Db::UNITY,
        enabled: true,
        pre_fader,
        source_output: None,
        destination_input: None,
    };
    let project = Project::new(
        base.meta().clone(),
        tracks,
        MixerState::with_sends(
            Some(TrackId::from_uuid(uuid::Uuid::from_u128(0xf004))),
            vec![
                route(source, bus, true),
                route(source, bus, false),
                route(bus, nested, true),
                route(bus, nested, false),
            ],
        ),
        base.pool().to_vec(),
    )
    .unwrap();
    (project, media, a, u)
}

fn nested_pan_samples(
    a: &[f32],
    u: &[f32],
    start: usize,
    frames: usize,
    schedule: &[(usize, f64)],
) -> Vec<f32> {
    (start..start + frames)
        .flat_map(|frame| {
            if frame < LATENCY || frame - LATENCY >= FRAMES {
                return [0.0; 2];
            }
            let content = frame - LATENCY;
            let pan = if content < 200 {
                -0.2
            } else {
                schedule
                    .iter()
                    .rev()
                    .find(|(at, _)| *at <= content)
                    .map_or(0.25, |(_, value)| *value)
            };
            let bus_gain = 10.0_f64.powf(if content < 200 {
                -3.0 / 20.0
            } else {
                -1.0 / 20.0
            }) as f32;
            let source_gain = 10.0_f64.powf(-6.0 / 20.0) as f32;
            let source_balance = [0.6_f32, 1.0];
            let bus_balance = [
                if pan > 0.0 { 1.0 - pan } else { 1.0 },
                if pan < 0.0 { 1.0 + pan } else { 1.0 },
            ];
            std::array::from_fn(|ch| {
                let raw = a[content * 2 + ch];
                let source_post = raw * source_gain * source_balance[ch];
                let bus_pre = raw + source_post;
                let bus_post = bus_pre * bus_gain * bus_balance[ch] as f32;
                // Direct A, direct Bus, and the nested Bus (pre and post sends) all reach Master.
                source_post + u[content * 2 + ch] + bus_post + bus_pre + bus_post
            })
        })
        .collect()
}

fn nested_pan_history(operation: usize) {
    let (project, media, a, u) = nested_pan_fixture();
    let mut service =
        EngineService::new_with_semantic_bus_pan_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    let original = json(&service);
    let initial_revision = service.bus.revision();
    let initial_cursor = service.bus.history_cursor();
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut frame = 1200;
    let mut schedule = Vec::new();
    check(
        &process(&mut rt, frame),
        &nested_pan_samples(&a, &u, 0, frame, &schedule),
        frame,
    );
    let initial = service.runtime.published_graph_for_test();
    let bus = TrackId::from_uuid(uuid::Uuid::from_u128(BUS));
    let nested = TrackId::from_uuid(uuid::Uuid::from_u128(0xf101));
    assert!(initial.bus_pan_contract_for_test());
    assert_eq!(initial.main_output_delay_frames_for_test(bus), Some(96));
    assert_eq!(initial.main_output_delay_frames_for_test(nested), Some(96));
    let mut revision = initial_revision;
    let mut edited = Vec::new();
    let mut history = Vec::new();
    for index in 0..=operation {
        let previous = service.runtime.published_graph_for_test();
        match index {
            0 => {
                service
                    .apply_batch_at_revision(
                        Batch::new(
                            "nested bus pan edit",
                            vec![Command::UpdateAutomationPoint(
                                float_core::UpdateAutomationPoint {
                                    target: format!("track:{}:pan", uuid::Uuid::from_u128(BUS)),
                                    point_index: 1,
                                    expected: point(0.25),
                                    at: point(-0.75).at,
                                    value: -0.75,
                                },
                            )],
                        ),
                        revision,
                        service_user_context(1, policy.clone()).with_confirmation(true),
                    )
                    .unwrap();
                edited = json(&service);
                history = service.bus.history().to_vec();
                assert_ne!(edited, original);
                assert_eq!(history.len(), initial_cursor + 1);
            }
            1 => {
                service.undo(&policy, true).unwrap();
            }
            2 => {
                service.redo(&policy, true).unwrap();
            }
            _ => unreachable!(),
        }
        let value = if index == 1 { 0.25 } else { -0.75 };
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
        assert_eq!(service.bus.history(), history);
        assert_eq!(
            service.bus.history_cursor(),
            if index == 1 {
                initial_cursor
            } else {
                initial_cursor + 1
            }
        );
        let candidate = service.runtime.published_graph_for_test();
        assert!(candidate.bus_pan_contract_for_test());
        assert_eq!(candidate.render_audit().endpoint_lag_frames, Some(96));
        assert_eq!(candidate.main_output_delay_frames_for_test(bus), Some(96));
        assert_eq!(
            candidate.main_output_delay_frames_for_test(nested),
            Some(96)
        );
        assert_eq!(
            candidate.latency_plan_bytes_for_test(),
            initial.latency_plan_bytes_for_test()
        );
        assert!(std::ptr::eq(
            rt.active_graph_for_test().unwrap(),
            &*previous
        ));
        let prior = nested_pan_samples(&a, &u, frame - 1, 1, &schedule);
        // The post-pan output delay retains the old program until its 96 frames drain.
        schedule.push((frame, value));
        let mut expected = nested_pan_samples(&a, &u, frame, 720, &schedule);
        for (i, pair) in expected.chunks_exact_mut(2).enumerate() {
            let mix = i as f32 / 720.0;
            for ch in 0..2 {
                pair[ch] = prior[ch] + (pair[ch] - prior[ch]) * mix;
            }
        }
        check(&process(&mut rt, 720), &expected, 720);
        assert!(std::ptr::eq(
            rt.active_graph_for_test().unwrap(),
            &*candidate
        ));
        check(
            &process(&mut rt, 512),
            &nested_pan_samples(&a, &u, frame + 720, 512, &schedule),
            512,
        );
        frame += 1232;
    }
}

#[test]
fn bus_pan_nested_sends_history_edit() {
    nested_pan_history(0);
}
#[test]
fn bus_pan_nested_sends_history_undo() {
    nested_pan_history(1);
}
#[test]
fn bus_pan_nested_sends_history_redo() {
    nested_pan_history(2);
}

#[test]
fn bus_pan_unadopted_makeup_undo_preserves_two_processor_instances() {
    let (base, media, a, u) = output_pdc_fixture();
    let track_a = TrackId::from_uuid(uuid::Uuid::from_u128(0xf001));
    let bus = TrackId::from_uuid(uuid::Uuid::from_u128(BUS));
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xf021));
    let mut tracks = base.tracks().to_vec();
    tracks[0] = Track::from_parts(
        track_a,
        TrackKind::Audio,
        "A",
        base.tracks()[0].clips().to_vec(),
        vec![effect(0xf021, "compressor", "float.comp")],
        vec![lane(
            0xf033,
            serde_json::json!({"kind": "plugin", "instance_id": uuid::Uuid::from_u128(0xf021),
            "stable_slot_id": "compressor", "plugin_id": {"backend": "built_in", "id": "float.comp"},
            "param_id": "makeup_gain_db"}),
            &[(0, 0.1), (200, 6.0)],
        )],
        TrackMixState::default(),
    );
    let instance_b = InstanceId::from_uuid(uuid::Uuid::from_u128(0xf023));
    tracks[1] = Track::from_parts(
        base.tracks()[1].id(),
        TrackKind::Audio,
        "U",
        base.tracks()[1].clips().to_vec(),
        vec![
            effect(0xf023, "compressor-b", "float.comp"),
            effect(0xf022, "limiter", "float.limiter"),
        ],
        vec![],
        TrackMixState::default(),
    );
    let project = Project::new(
        base.meta().clone(),
        tracks,
        base.mixer().clone(),
        base.pool().to_vec(),
    )
    .unwrap();
    let scaled: Vec<f32> = a
        .iter()
        .enumerate()
        .map(|(i, sample)| {
            *sample * 10.0_f64.powf(if i / 2 < 200 { 0.1 / 20.0 } else { 6.0 / 20.0 }) as f32
        })
        .collect();
    let mut service =
        EngineService::new_with_semantic_bus_pan_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    let original = json(&service);
    let revision = service.bus.revision();
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    check(
        &process(&mut rt, 1200),
        &output_pdc_samples(&scaled, &u, 0, 1200, &[]),
        1200,
    );
    let graph_a = service.runtime.published_graph_for_test();
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph_a));
    assert_eq!(graph_a.main_output_delay_frames_for_test(track_a), Some(96));
    assert_eq!(graph_a.main_output_delay_frames_for_test(bus), Some(96));
    #[cfg(feature = "test-builtin-state-observation")]
    let state_a = graph_a
        .builtin_compressor_state_words_for_test(instance)
        .unwrap();
    let processor_a = graph_a
        .builtin_processor_identity_for_test(instance)
        .unwrap();
    let processor_b = graph_a
        .builtin_processor_identity_for_test(instance_b)
        .unwrap();
    assert_ne!(processor_a, processor_b);
    let contract_a = graph_a.prepared_contract_identity_for_test();
    #[cfg(feature = "test-builtin-state-observation")]
    let state_b = graph_a
        .builtin_compressor_state_words_for_test(instance_b)
        .unwrap();
    service
        .apply_batch_at_revision(
            Batch::new(
                "pan and makeup",
                vec![
                    Command::UpdateAutomationPoint(float_core::UpdateAutomationPoint {
                        target: format!("track:{}:pan", uuid::Uuid::from_u128(BUS)),
                        point_index: 1,
                        expected: point(0.25),
                        at: point(-0.75).at,
                        value: -0.75,
                    }),
                    Command::UpdateAutomationPoint(float_core::UpdateAutomationPoint {
                        target: format!("{}:makeup_gain_db", uuid::Uuid::from_u128(0xf021)),
                        point_index: 1,
                        expected: point(6.0),
                        at: point(8.0).at,
                        value: 8.0,
                    }),
                ],
            ),
            revision,
            service_user_context(1, policy.clone()).with_confirmation(true),
        )
        .unwrap();
    let graph_b = service.runtime.published_graph_for_test();
    assert!(!graph_b.semantic_model_eq_for_test(&graph_a));
    assert_ne!(graph_b.prepared_contract_identity_for_test(), contract_a);
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph_a));
    service.undo(&policy, true).unwrap();
    assert_eq!(json(&service), original);
    let graph_c = service.runtime.published_graph_for_test();
    assert!(graph_c.bus_pan_contract_for_test());
    assert_eq!(
        graph_c.builtin_processor_identity_for_test(instance),
        Some(processor_a)
    );
    assert_eq!(
        graph_c.builtin_processor_identity_for_test(instance_b),
        Some(processor_b)
    );
    #[cfg(feature = "test-builtin-state-observation")]
    assert_eq!(
        graph_c
            .builtin_compressor_state_words_for_test(instance_b)
            .unwrap(),
        state_b
    );
    assert!(graph_c.semantic_model_eq_for_test(&graph_a));
    assert_eq!(
        graph_c.latency_plan_bytes_for_test(),
        graph_a.latency_plan_bytes_for_test()
    );
    assert_eq!(graph_c.main_output_delay_frames_for_test(track_a), Some(96));
    assert_eq!(graph_c.main_output_delay_frames_for_test(bus), Some(96));
    assert!(graph_c.generation() > graph_b.generation());
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph_a));
    #[cfg(feature = "test-builtin-state-observation")]
    assert_eq!(
        graph_c
            .builtin_compressor_state_words_for_test(instance)
            .unwrap(),
        state_a
    );
    #[cfg(not(feature = "test-builtin-state-observation"))]
    let _ = instance;
    let prior = output_pdc_reference(&scaled, &u, 1199, &[]);
    let mut expected = output_pdc_samples(&scaled, &u, 1200, 720, &[]);
    for (i, pair) in expected.chunks_exact_mut(2).enumerate() {
        let mix = i as f32 / 720.0;
        for ch in 0..2 {
            pair[ch] = prior[ch] + (pair[ch] - prior[ch]) * mix;
        }
    }
    check(&process(&mut rt, 720), &expected, 720);
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph_c));
    assert_eq!(
        graph_c.builtin_processor_identity_for_test(instance),
        Some(processor_a)
    );
    assert_eq!(
        graph_c.builtin_processor_identity_for_test(instance_b),
        Some(processor_b)
    );
    #[cfg(feature = "test-builtin-state-observation")]
    {
        assert_eq!(
            graph_c.builtin_compressor_state_words_for_test(instance),
            graph_a.builtin_compressor_state_words_for_test(instance)
        );
        assert_eq!(
            graph_c.builtin_compressor_state_words_for_test(instance_b),
            graph_a.builtin_compressor_state_words_for_test(instance_b)
        );
    }
    assert!(graph_c.pdc_history_copied_for_test(track_a));
    assert!(graph_c.pdc_history_copied_for_test(bus));
    check(
        &process(&mut rt, 512),
        &output_pdc_samples(&scaled, &u, 1920, 512, &[]),
        512,
    );
}
