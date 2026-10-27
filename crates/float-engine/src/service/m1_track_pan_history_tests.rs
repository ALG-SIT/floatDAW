use super::*;
use float_core::{
    AudioClipContent, AutomationLane, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
    ClipPlacement, Db, EffectInstance, MediaAsset, MediaId, MediaStorageMode, MixerState,
    PluginBackendKind, PluginId, ProjectId, ProjectMeta, SampleTime, StretchMode, TempoMap,
    TimeSignature, Track, TrackKind, TrackMixState,
};
use float_media::MediaBuffer;

const FRAMES: usize = 8192;
const LATENCY: usize = 96;

fn effect(id: u128, slot: &str, plugin: &str, _position: u32) -> EffectInstance {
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
        "id": uuid::Uuid::from_u128(id), "target": target,
        "timebase": "absolute_sample", "state": {"state": "active"}, "points": points
    }))
    .unwrap()
}

fn makeup(id: u128, instance: u128, slot: &str, points: &[(usize, f64)]) -> AutomationLane {
    lane(
        id,
        serde_json::json!({"kind": "plugin", "instance_id": uuid::Uuid::from_u128(instance),
        "stable_slot_id": slot, "plugin_id": {"backend": "built_in", "id": "float.comp"},
        "param_id": "makeup_gain_db"}),
        points,
    )
}

fn fader(id: u128, track: u128, points: &[(usize, f64)]) -> AutomationLane {
    lane(
        id,
        serde_json::json!({"kind": "track_fader", "track": uuid::Uuid::from_u128(track)}),
        points,
    )
}

fn fixture() -> (Project, PlaybackMedia, Vec<f32>) {
    let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xe001));
    let master_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xe004));
    let clip = |id| {
        Clip::new(
            ClipId::from_uuid(uuid::Uuid::from_u128(id)),
            ClipPlacement::Absolute {
                start: SampleTime::ZERO,
            },
            ClipExtent::samples(FRAMES as i64).unwrap(),
            ClipContent::Audio(
                AudioClipContent::new(media_id, SampleTime::ZERO, FRAMES as i64, StretchMode::None)
                    .unwrap(),
            ),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap()
    };
    let a = Track::from_parts(
        TrackId::from_uuid(uuid::Uuid::from_u128(0xe002)),
        TrackKind::Audio,
        "A",
        vec![clip(0xe010)],
        vec![
            effect(0xe020, "limit-a", "float.limiter", 0),
            effect(0xe021, "comp-a", "float.comp", 1),
            effect(0xe022, "comp-b", "float.comp", 2),
        ],
        vec![
            makeup(0xe030, 0xe021, "comp-a", &[(0, 0.1), (200, 6.0)]),
            makeup(0xe031, 0xe022, "comp-b", &[(0, -2.0), (350, 3.0)]),
            fader(0xe032, 0xe002, &[(0, -3.0), (275, 1.0)]),
            lane(
                0xe035,
                serde_json::json!({"kind": "track_pan", "track": uuid::Uuid::from_u128(0xe002)}),
                &[(0, 0.0)],
            ),
        ],
        TrackMixState::default(),
    );
    let b = Track::from_parts(
        TrackId::from_uuid(uuid::Uuid::from_u128(0xe003)),
        TrackKind::Audio,
        "B",
        vec![clip(0xe011)],
        vec![
            effect(0xe023, "limit-b", "float.limiter", 0),
            effect(0xe024, "comp-c", "float.comp", 1),
        ],
        vec![
            makeup(0xe033, 0xe024, "comp-c", &[(0, 1.0), (425, -4.0)]),
            fader(0xe034, 0xe003, &[(0, -1.0), (500, 2.0)]),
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
        ProjectId::from_uuid(uuid::Uuid::from_u128(0xe005)),
        48_000,
        TempoMap::constant(48_000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let project = Project::new(
        meta,
        vec![a, b, master],
        MixerState::with_sends(Some(master_id), vec![]),
        vec![MediaAsset::new(
            media_id,
            None,
            "media/proxy/history.wav",
            "history",
            MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap();
    let source: Vec<f32> = (0..FRAMES)
        .flat_map(|n| {
            [
                ((n * 17 % 71) as f32 - 35.0) * 0.0002,
                ((n * 29 % 83) as f32 - 41.0) * 0.00015,
            ]
        })
        .collect();
    let media = PlaybackMedia::from([(
        media_id,
        MediaBuffer::new(Arc::<[f32]>::from(source.clone()), 2, 48_000).unwrap(),
    )]);
    (project, media, source)
}

fn held(n: usize, points: &[(usize, f64)]) -> f64 {
    points.iter().rev().find(|(at, _)| *at <= n).unwrap().1
}

fn model(
    source: &[f32],
    start: usize,
    frames: usize,
    edited: bool,
    render_time: bool,
    shared: bool,
) -> Vec<f32> {
    let mut out = vec![0.0; frames * 2];
    for local in 0..frames {
        let n = start + local;
        if n < LATENCY || n - LATENCY >= FRAMES {
            continue;
        }
        let content = n - LATENCY;
        let time = if render_time { n } else { content };
        let a = held(time, &[(0, 0.1), (200, 6.0)]);
        let b = if shared {
            a
        } else {
            held(time, &[(0, -2.0), (350, 3.0)])
        };
        let c = held(time, &[(0, 1.0), (425, -4.0)]);
        let fa = held(time, &[(0, -3.0), (275, 1.0)]);
        let fb = held(time, &[(0, -1.0), (500, 2.0)]);
        let gain_a = 10.0_f64.powf((a + b + fa) / 20.0) as f32;
        let gain_b = 10.0_f64.powf((c + fb) / 20.0) as f32;
        for ch in 0..2 {
            out[local * 2 + ch] = source[content * 2 + ch]
                * gain_a
                * (if edited && time >= 1000 && ch == 0 {
                    0.25
                } else {
                    1.0
                })
                + source[content * 2 + ch] * gain_b;
        }
    }
    out
}

fn check(actual: &[f32], expected: &[f32], frames: usize) {
    assert_eq!(actual.len(), frames * 2);
    assert_eq!(expected.len(), frames * 2);
    for (i, (a, e)) in actual.iter().zip(expected).enumerate() {
        assert!((a - e).abs() <= 1.0e-6, "sample {i}: {a} != {e}");
    }
}

// OutputTransition interpolates from the last emitted frame over 15 ms at 48 kHz.
fn transition(samples: &mut [f32], from: [f32; 2]) {
    for (frame, pair) in samples.chunks_exact_mut(2).enumerate() {
        let mix = frame as f32 / 720.0;
        for ch in 0..2 {
            pair[ch] = from[ch] + (pair[ch] - from[ch]) * mix;
        }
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

#[test]
fn pan_profile_two_instances_and_two_faders_match_independent_stereo_waveform() {
    let (project, media, source) = fixture();
    let mut service =
        EngineService::new_with_semantic_track_pan_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let expected = model(&source, 0, FRAMES, false, false, false);
    let wrong_time = model(&source, 0, FRAMES, false, true, false);
    let wrong_shared = model(&source, 0, FRAMES, false, false, true);
    assert_eq!(expected.len(), FRAMES * 2);
    assert_eq!(wrong_time.len(), FRAMES * 2);
    assert_eq!(wrong_shared.len(), FRAMES * 2);
    assert!(
        expected
            .iter()
            .zip(&wrong_time)
            .any(|(a, b)| (a - b).abs() > 1.0e-6)
    );
    assert!(
        expected
            .iter()
            .zip(&wrong_shared)
            .any(|(a, b)| (a - b).abs() > 1.0e-6)
    );
    let offline = service.render_current(0, FRAMES as u64).unwrap().samples;
    check(&offline, &expected, FRAMES);
    let published = service.runtime.published_graph_for_test();
    assert!(published.track_pan_contract_for_test());
    {
        let cache = service.offline_graph.lock().unwrap();
        let prepared = &cache.as_ref().unwrap().graph;
        assert!(prepared.track_pan_contract_for_test());
        assert_eq!(prepared.render_audit().endpoint_lag_frames, Some(96));
        assert!(prepared.semantic_model_eq_for_test(&published));
    }
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let actual = process(&mut rt, FRAMES);
    check(&actual, &expected, FRAMES);
    let active = rt.active_graph_for_test().unwrap();
    assert!(active.track_pan_contract_for_test());
    assert!(std::ptr::eq(active, &*published));
}

#[test]
fn pan_edit_undo_redo_adopt_during_continuous_playback() {
    let (project, media, source) = fixture();
    let original =
        float_persist::serialize_project_json(&project, float_core::ProjectRevision::ZERO, "test")
            .unwrap();
    let mut service =
        EngineService::new_with_semantic_track_pan_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    let revision0 = service.bus.revision();
    let history0 = service.bus.history().to_vec();
    let cursor0 = service.bus.history_cursor();
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let initial = process(&mut rt, 1200);
    check(
        &initial,
        &model(&source, 0, 1200, false, false, false),
        1200,
    );
    let graph0 = service.runtime.published_graph_for_test();
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph0));
    let target = format!("track:{}:pan", uuid::Uuid::from_u128(0xe002));
    service
        .apply_batch(
            Batch::new(
                "pan edit",
                vec![Command::AddAutomationPoint(
                    float_core::AddAutomationPoint {
                        target,
                        at: ClipPlacement::Absolute {
                            start: SampleTime::new(1000).unwrap(),
                        },
                        value: 0.75,
                        curve: Some(float_core::CurveShape::Hold),
                    },
                )],
            ),
            service_user_context(1, policy.clone()).with_confirmation(true),
        )
        .unwrap();
    let edited = float_persist::serialize_project_json(
        service.project(),
        float_core::ProjectRevision::ZERO,
        "test",
    )
    .unwrap();
    assert_ne!(
        model(&source, 1920, 512, true, false, false),
        model(&source, 1920, 512, false, false, false)
    );
    let revision1 = service.bus.revision();
    let history1 = service.bus.history().to_vec();
    let cursor1 = service.bus.history_cursor();
    assert_ne!(edited, original);
    assert!(revision1 > revision0);
    assert_eq!(cursor1, cursor0 + 1);
    assert_eq!(history1.len(), history0.len() + 1);
    let graph1 = service.runtime.published_graph_for_test();
    assert!(graph1.track_pan_contract_for_test());
    assert!(graph1.generation() > graph0.generation());
    assert!(!std::ptr::eq(&*graph1, &*graph0));
    assert!(!std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph1));
    let warm = process(&mut rt, 720);
    let mut expected = model(&source, 1200, 720, true, false, false);
    transition(&mut expected, [initial[2398], initial[2399]]);
    check(&warm, &expected, 720);
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph1));
    let output = process(&mut rt, 512);
    check(&output, &model(&source, 1920, 512, true, false, false), 512);
    service.undo(&policy, true).unwrap();
    assert_eq!(
        float_persist::serialize_project_json(
            service.project(),
            float_core::ProjectRevision::ZERO,
            "test"
        )
        .unwrap(),
        original
    );
    assert!(service.bus.revision() > revision1);
    let revision2 = service.bus.revision();
    assert_eq!(service.bus.history(), history1);
    assert_eq!(service.bus.history_cursor(), cursor0);
    let graph2 = service.runtime.published_graph_for_test();
    assert!(graph2.track_pan_contract_for_test());
    assert!(graph2.generation() > graph1.generation());
    assert!(!std::ptr::eq(&*graph2, &*graph1));
    assert!(graph2.semantic_model_eq_for_test(&graph0));
    let warm = process(&mut rt, 720);
    let mut expected = model(&source, 2432, 720, false, false, false);
    transition(&mut expected, [output[1022], output[1023]]);
    check(&warm, &expected, 720);
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph2));
    let output = process(&mut rt, 512);
    check(
        &output,
        &model(&source, 3152, 512, false, false, false),
        512,
    );
    service.redo(&policy, true).unwrap();
    assert_eq!(
        float_persist::serialize_project_json(
            service.project(),
            float_core::ProjectRevision::ZERO,
            "test"
        )
        .unwrap(),
        edited
    );
    assert!(service.bus.revision() > revision2);
    assert_eq!(service.bus.history(), history1);
    assert_eq!(service.bus.history_cursor(), cursor1);
    let graph3 = service.runtime.published_graph_for_test();
    assert!(graph3.track_pan_contract_for_test());
    assert!(graph3.generation() > graph2.generation());
    assert!(!std::ptr::eq(&*graph3, &*graph2));
    assert!(graph3.semantic_model_eq_for_test(&graph1));
    let warm = process(&mut rt, 720);
    let mut expected = model(&source, 3664, 720, true, false, false);
    transition(&mut expected, [output[1022], output[1023]]);
    check(&warm, &expected, 720);
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*graph3));
    let output = process(&mut rt, 512);
    check(&output, &model(&source, 4384, 512, true, false, false), 512);
}
