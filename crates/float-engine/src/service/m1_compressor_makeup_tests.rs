use super::*;
use float_core::{
    AudioClipContent, AutomationLane, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
    ClipPlacement, Db, EffectInstance, MediaAsset, MediaId, MediaStorageMode, MixerState,
    PluginBackendKind, PluginId, ProjectId, ProjectMeta, SampleTime, StretchMode, TempoMap,
    TimeSignature, Track, TrackId, TrackKind, TrackMixState,
};
use float_media::MediaBuffer;

#[test]
fn public_constructor_offline_makeup_uses_content_time_for_independent_stereo_oracle() {
    const FRAMES: usize = 1024;
    let sample_rate = 48_000;
    let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xc101));
    let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xc102));
    let master_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xc108));
    let limiter_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0xc103));
    let compressor_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0xc104));
    let mut limiter = EffectInstance::new(
        limiter_id,
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.limiter".into(),
        },
        "lookahead",
        0,
    );
    limiter.set_param("lookahead_ms".into(), 2.0);
    limiter.set_param("ceiling_db".into(), 0.0);
    let mut compressor = EffectInstance::new(
        compressor_id,
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.comp".into(),
        },
        "compressor",
        1,
    );
    compressor.set_param("threshold_db".into(), 0.0);
    compressor.set_param("ratio".into(), 1.0);
    let lane: AutomationLane = serde_json::from_value(serde_json::json!({
        "id": uuid::Uuid::from_u128(0xc105),
        "target": {
            "kind": "plugin",
            "instance_id": compressor_id,
            "stable_slot_id": "compressor",
            "plugin_id": {"backend": "built_in", "id": "float.comp"},
            "param_id": "makeup_gain_db"
        },
        "timebase": "absolute_sample",
        "state": {"state": "active"},
        "points": [
            {"at": {"type": "absolute", "start": 0}, "value": 0.1, "curve": {"curve": "hold"}},
            {"at": {"type": "absolute", "start": 200}, "value": 6.0, "curve": {"curve": "hold"}}
        ]
    }))
    .unwrap();
    let clip = Clip::new(
        ClipId::from_uuid(uuid::Uuid::from_u128(0xc106)),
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
    .unwrap();
    let track = Track::from_parts(
        track_id,
        TrackKind::Audio,
        "Makeup",
        vec![clip],
        vec![limiter, compressor],
        vec![lane],
        TrackMixState::default(),
    );
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(uuid::Uuid::from_u128(0xc107)),
        sample_rate,
        TempoMap::constant(sample_rate, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let project = Project::new(
        meta,
        vec![
            track,
            admission_track(0xc108, TrackKind::Master, vec![], vec![]),
        ],
        MixerState::with_sends(Some(master_id), vec![]),
        vec![MediaAsset::new(
            media_id,
            None,
            "media/proxy/makeup.wav",
            "makeup",
            MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap();
    let source: Vec<f32> = (0..FRAMES)
        .flat_map(|n| {
            [
                ((n * 17 % 71) as f32 - 35.0) * 0.0005,
                ((n * 29 % 83) as f32 - 41.0) * 0.0004,
            ]
        })
        .collect();
    let media = PlaybackMedia::from([(
        media_id,
        MediaBuffer::new(Arc::<[f32]>::from(source.clone()), 2, sample_rate).unwrap(),
    )]);
    let service = EngineService::new_with_semantic_compressor_makeup_profile(
        CommandBus::new(project),
        media,
        16,
    )
    .expect("compressor makeup automation must be admitted by the public profile");
    let actual = service.render_current(0, FRAMES as u64).unwrap().samples;
    let mut expected = vec![0.0; FRAMES * 2];
    let mut wrong_render_time = expected.clone();
    for n in 96..FRAMES {
        let content = n - 96;
        let gain = 10.0_f64.powf(if content < 200 {
            0.1 / 20.0
        } else {
            6.0 / 20.0
        }) as f32;
        let wrong_gain = 10.0_f64.powf(if n < 200 { 0.1 / 20.0 } else { 6.0 / 20.0 }) as f32;
        for channel in 0..2 {
            expected[n * 2 + channel] = source[content * 2 + channel] * gain;
            wrong_render_time[n * 2 + channel] = source[content * 2 + channel] * wrong_gain;
        }
    }
    assert_eq!(actual.len(), FRAMES * 2);
    assert_eq!(expected.len(), FRAMES * 2);
    assert_eq!(wrong_render_time.len(), FRAMES * 2);
    assert!(
        (200..296).any(|n| (0..2).any(|channel| {
            let i = n * 2 + channel;
            (expected[i] - wrong_render_time[i]).abs() > 1.0e-6
        })),
        "oracle must distinguish a render-time step at 200 from the content-time step at 296"
    );
    for (i, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
        assert!(
            (actual - expected).abs() <= 1.0e-6,
            "sample {i}: expected {expected}, got {actual}"
        );
    }
}

#[test]
fn makeup_rebuild_and_irregular_callback_match_independent_stereo_oracle() {
    const FRAMES: usize = 8192;
    let sample_rate = 48_000;
    let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xc101));
    let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xc102));
    let master_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xc108));
    let limiter_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0xc103));
    let compressor_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0xc104));
    let mut limiter = EffectInstance::new(
        limiter_id,
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.limiter".into(),
        },
        "lookahead",
        0,
    );
    limiter.set_param("lookahead_ms".into(), 2.0);
    limiter.set_param("ceiling_db".into(), 0.0);
    let mut compressor = EffectInstance::new(
        compressor_id,
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.comp".into(),
        },
        "compressor",
        1,
    );
    compressor.set_param("threshold_db".into(), 0.0);
    compressor.set_param("ratio".into(), 1.0);
    let lane: AutomationLane = serde_json::from_value(serde_json::json!({
        "id": uuid::Uuid::from_u128(0xc105),
        "target": {
            "kind": "plugin",
            "instance_id": compressor_id,
            "stable_slot_id": "compressor",
            "plugin_id": {"backend": "built_in", "id": "float.comp"},
            "param_id": "makeup_gain_db"
        },
        "timebase": "absolute_sample",
        "state": {"state": "active"},
        "points": [
            {"at": {"type": "absolute", "start": 0}, "value": 0.1, "curve": {"curve": "hold"}},
            {"at": {"type": "absolute", "start": 200}, "value": 6.0, "curve": {"curve": "hold"}}
        ]
    }))
    .unwrap();
    let clip = Clip::new(
        ClipId::from_uuid(uuid::Uuid::from_u128(0xc106)),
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
    .unwrap();
    let track = Track::from_parts(
        track_id,
        TrackKind::Audio,
        "Makeup",
        vec![clip],
        vec![limiter, compressor],
        vec![lane],
        TrackMixState::default(),
    );
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(uuid::Uuid::from_u128(0xc107)),
        sample_rate,
        TempoMap::constant(sample_rate, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let project = Project::new(
        meta,
        vec![
            track,
            admission_track(0xc108, TrackKind::Master, vec![], vec![]),
        ],
        MixerState::with_sends(Some(master_id), vec![]),
        vec![MediaAsset::new(
            media_id,
            None,
            "media/proxy/makeup.wav",
            "makeup",
            MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap();
    let source: Vec<f32> = (0..FRAMES)
        .flat_map(|n| {
            [
                ((n * 17 % 71) as f32 - 35.0) * 0.0005,
                ((n * 29 % 83) as f32 - 41.0) * 0.0004,
            ]
        })
        .collect();
    let media = PlaybackMedia::from([(
        media_id,
        MediaBuffer::new(Arc::<[f32]>::from(source.clone()), 2, sample_rate).unwrap(),
    )]);
    let mut service = EngineService::new_with_semantic_compressor_makeup_profile(
        CommandBus::new(project),
        media,
        16,
    )
    .expect("compressor makeup automation must be admitted by the public profile");
    let actual = service.render_current(0, FRAMES as u64).unwrap().samples;
    let mut expected = vec![0.0; FRAMES * 2];
    let mut wrong_render_time = expected.clone();
    for n in 96..FRAMES {
        let content = n - 96;
        let gain = 10.0_f64.powf(if content < 200 {
            0.1 / 20.0
        } else {
            6.0 / 20.0
        }) as f32;
        let wrong_gain = 10.0_f64.powf(if n < 200 { 0.1 / 20.0 } else { 6.0 / 20.0 }) as f32;
        for channel in 0..2 {
            expected[n * 2 + channel] = source[content * 2 + channel] * gain;
            wrong_render_time[n * 2 + channel] = source[content * 2 + channel] * wrong_gain;
        }
    }
    assert_eq!(actual.len(), FRAMES * 2);
    assert_eq!(expected.len(), FRAMES * 2);
    assert_eq!(wrong_render_time.len(), FRAMES * 2);
    assert!(
        (200..296).any(|n| (0..2).any(|channel| {
            let i = n * 2 + channel;
            (expected[i] - wrong_render_time[i]).abs() > 1.0e-6
        })),
        "oracle must distinguish a render-time step at 200 from the content-time step at 296"
    );
    for (i, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
        assert!(
            (actual - expected).abs() <= 1.0e-6,
            "sample {i}: expected {expected}, got {actual}"
        );
    }
    let initial_published = service.runtime.published_graph_for_test();
    assert!(initial_published.compressor_makeup_contract_for_test());
    {
        let cache = service.offline_graph.lock().unwrap();
        let graph = &cache.as_ref().unwrap().graph;
        assert!(graph.compressor_makeup_contract_for_test());
        assert_eq!(graph.render_audit().endpoint_lag_frames, Some(96));
        assert!(
            graph.semantic_model_eq_for_test(&initial_published),
            "initial offline and published graphs must have equal complete semantic models"
        );
        assert_eq!(
            graph.latency_plan_bytes_for_test(),
            initial_published.latency_plan_bytes_for_test()
        );
    }
    let rebuilt_frames = service.compiler.max_block_frames() / 2;
    assert!(rebuilt_frames > 0);
    assert_ne!(rebuilt_frames, service.compiler.max_block_frames());
    assert!(service.set_plugin_block_frames(rebuilt_frames).unwrap());
    let published = service.runtime.published_graph_for_test();
    assert!(published.compressor_makeup_contract_for_test());
    assert!(published.generation() > initial_published.generation());
    assert!(!std::ptr::eq(&*initial_published, &*published));
    let rebuilt = service.render_current(0, FRAMES as u64).unwrap().samples;
    assert_eq!(rebuilt.len(), FRAMES * 2);
    {
        let cache = service.offline_graph.lock().unwrap();
        let graph = &cache.as_ref().unwrap().graph;
        assert!(graph.compressor_makeup_contract_for_test());
        assert_eq!(graph.render_audit().endpoint_lag_frames, Some(96));
        assert!(
            graph.semantic_model_eq_for_test(&published),
            "rebuilt offline and published graphs must have equal complete semantic models"
        );
        assert_eq!(
            graph.latency_plan_bytes_for_test(),
            published.latency_plan_bytes_for_test()
        );
    }
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut callback = vec![0.0; FRAMES * 2];
    let mut frame = 0;
    let partitions = [1, 37, 128, 19, 63];
    let mut partition = 0;
    while frame < FRAMES {
        let count = partitions[partition % partitions.len()].min(FRAMES - frame);
        rt.process(&mut callback[frame * 2..(frame + count) * 2]);
        frame += count;
        partition += 1;
    }
    assert_eq!(callback.len(), FRAMES * 2);
    let active = rt.active_graph_for_test().unwrap();
    assert!(active.compressor_makeup_contract_for_test());
    assert!(std::ptr::eq(active, &*published));
    for (label, samples) in [("rebuilt", &rebuilt), ("callback", &callback)] {
        assert_eq!(samples.len(), expected.len(), "{label} sample count");
        for (i, (actual, expected)) in samples.iter().zip(&expected).enumerate() {
            assert!(
                (actual - expected).abs() <= 1.0e-6,
                "{label} sample {i}: expected {expected}, got {actual}"
            );
        }
    }
}

fn admission_effect(id: u128, slot: &str) -> EffectInstance {
    EffectInstance::new(
        InstanceId::from_uuid(uuid::Uuid::from_u128(id)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.comp".into(),
        },
        slot,
        0,
    )
}

fn admission_lane(
    id: u128,
    instance: u128,
    slot: &str,
    plugin: &str,
    parameter: &str,
    values: &[f64],
) -> AutomationLane {
    let points: Vec<_> = values
        .iter()
        .enumerate()
        .map(|(i, value)| {
            serde_json::json!({
                "at": {"type": "absolute", "start": i}, "value": value, "curve": {"curve": "hold"}
            })
        })
        .collect();
    serde_json::from_value(serde_json::json!({
        "id": uuid::Uuid::from_u128(id),
        "target": {"kind": "plugin", "instance_id": uuid::Uuid::from_u128(instance),
            "stable_slot_id": slot, "plugin_id": {"backend": "built_in", "id": plugin}, "param_id": parameter},
        "timebase": "absolute_sample", "state": {"state": "active"}, "points": points
    })).unwrap()
}

fn admission_fader(id: u128, track: u128) -> AutomationLane {
    serde_json::from_value(serde_json::json!({
        "id": uuid::Uuid::from_u128(id),
        "target": {"kind": "track_fader", "track": uuid::Uuid::from_u128(track)},
        "timebase": "absolute_sample", "state": {"state": "active"}, "points": []
    }))
    .unwrap()
}

fn admission_track(
    id: u128,
    kind: TrackKind,
    effects: Vec<EffectInstance>,
    lanes: Vec<AutomationLane>,
) -> Track {
    Track::from_parts(
        TrackId::from_uuid(uuid::Uuid::from_u128(id)),
        kind,
        "admission",
        vec![],
        effects,
        lanes,
        TrackMixState::default(),
    )
}

fn admission_project(mut tracks: Vec<Track>) -> Project {
    let sample_rate = 48_000;
    let master_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xd001));
    tracks.push(admission_track(0xd001, TrackKind::Master, vec![], vec![]));
    Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xd000)),
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        tracks,
        MixerState::with_sends(Some(master_id), vec![]),
        vec![],
    )
    .unwrap()
}

fn admits_makeup(project: &Project, case: &str) {
    let graph = GraphCompiler::new()
        .with_semantic_compressor_makeup_profile()
        .compile(project, &PlaybackMedia::default(), 0)
        .unwrap_or_else(|error| panic!("{case}: makeup profile compile failed: {error:?}"));
    assert!(
        graph.compressor_makeup_contract_for_test(),
        "{case}: makeup contract missing"
    );
}

fn rejects_makeup(project: &Project, case: &str) {
    let result = GraphCompiler::new()
        .with_semantic_compressor_makeup_profile()
        .compile(project, &PlaybackMedia::default(), 0);
    match result {
        Err(GraphCompileError::UnsupportedProfile {
            feature: "active automation",
            reason,
        }) => {
            assert_eq!(
                reason,
                "only unique own-fader and exact built-in compressor makeup lanes are supported",
                "{case}"
            );
        }
        Err(error) => panic!("{case}: unexpected rejection: {error:?}"),
        Ok(_) => panic!("{case}: unexpectedly admitted"),
    }
}

fn rejects_old_profile(compiler: GraphCompiler, project: &Project, case: &str) {
    match compiler.compile(project, &PlaybackMedia::default(), 0) {
        Err(GraphCompileError::UnsupportedProfile {
            feature: "active automation",
            ..
        }) => {}
        Err(error) => panic!("{case}: unexpected rejection: {error:?}"),
        Ok(_) => panic!("{case}: unexpectedly admitted"),
    }
}

#[test]
fn makeup_admission_composes_faders_and_distinct_instances() {
    let project = admission_project(vec![
        admission_track(
            1,
            TrackKind::Audio,
            vec![admission_effect(10, "a"), admission_effect(11, "b")],
            vec![
                admission_lane(100, 10, "a", "float.comp", "makeup_gain_db", &[]),
                admission_lane(101, 11, "b", "float.comp", "makeup_gain_db", &[-12.0, 24.0]),
                admission_fader(102, 1),
            ],
        ),
        admission_track(
            2,
            TrackKind::Audio,
            vec![admission_effect(12, "c")],
            vec![
                admission_lane(103, 12, "c", "float.comp", "makeup_gain_db", &[0.0]),
                admission_fader(104, 2),
            ],
        ),
    ]);
    admits_makeup(&project, "composed faders and makeup");
    let media = PlaybackMedia::default();
    assert!(
        EngineService::new_with_semantic_compressor_makeup_profile(
            CommandBus::new(project.clone()),
            media.clone(),
            16
        )
        .is_ok()
    );
    rejects_old_profile(
        GraphCompiler::new().with_strict_supported_profile(),
        &project,
        "strict profile",
    );
    rejects_old_profile(
        GraphCompiler::new().with_semantic_track_fader_profile(),
        &project,
        "single fader profile",
    );
    rejects_old_profile(
        GraphCompiler::new().with_semantic_multi_track_fader_profile(),
        &project,
        "multi fader profile",
    );
    assert!(EngineService::new(CommandBus::new(project), media, 16).is_ok());
}

#[test]
fn makeup_admission_rejects_invalid_targets_and_domains() {
    let bad_lanes = vec![
        ("wrong slot", admission_lane(100, 10, "wrong", "float.comp", "makeup_gain_db", &[])),
        ("wrong plugin", admission_lane(101, 10, "a", "float.limiter", "makeup_gain_db", &[])),
        ("wrong instance", admission_lane(102, 99, "a", "float.comp", "makeup_gain_db", &[])),
        ("unknown parameter", admission_lane(103, 10, "a", "float.comp", "unknown", &[])),
        ("below minimum", admission_lane(104, 10, "a", "float.comp", "makeup_gain_db", &[-12.001])),
        ("above maximum", admission_lane(105, 10, "a", "float.comp", "makeup_gain_db", &[24.001])),
        ("compressor attack", admission_lane(106, 10, "a", "float.comp", "attack_ms", &[1.0])),
        ("limiter target", admission_lane(107, 10, "a", "float.limiter", "lookahead_ms", &[2.0])),
        ("foreign fader", admission_fader(108, 2)),
        ("foreign backend", serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::from_u128(109),
            "target": {"kind": "plugin", "instance_id": uuid::Uuid::from_u128(10),
                "stable_slot_id": "a", "plugin_id": {"backend": "clap", "id": "float.comp"}, "param_id": "makeup_gain_db"},
            "timebase": "absolute_sample", "state": {"state": "active"}, "points": []
        })).unwrap()),
    ];
    for (case, lane) in bad_lanes {
        let positive = admission_project(vec![admission_track(
            1,
            TrackKind::Audio,
            vec![admission_effect(10, "a")],
            vec![admission_lane(
                100,
                10,
                "a",
                "float.comp",
                "makeup_gain_db",
                &[],
            )],
        )]);
        admits_makeup(&positive, case);
        let project = admission_project(vec![admission_track(
            1,
            TrackKind::Audio,
            vec![admission_effect(10, "a")],
            vec![lane],
        )]);
        rejects_makeup(&project, case);
    }
    let limiter = || {
        EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(20)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.limiter".into(),
            },
            "limiter",
            0,
        )
    };
    let limiter_project = |lane| {
        admission_project(vec![admission_track(
            1,
            TrackKind::Audio,
            vec![limiter()],
            vec![lane],
        )])
    };
    admits_makeup(
        &limiter_project(admission_fader(116, 1)),
        "limiter parameter positive",
    );
    rejects_makeup(
        &limiter_project(admission_lane(
            116,
            20,
            "limiter",
            "float.limiter",
            "lookahead_ms",
            &[2.0],
        )),
        "limiter parameter",
    );

    let duplicate_project = |second| {
        admission_project(vec![admission_track(
            1,
            TrackKind::Audio,
            vec![admission_effect(10, "a")],
            vec![
                admission_lane(110, 10, "a", "float.comp", "makeup_gain_db", &[]),
                second,
            ],
        )])
    };
    admits_makeup(
        &duplicate_project(admission_fader(111, 1)),
        "duplicate target positive",
    );
    rejects_makeup(
        &duplicate_project(admission_lane(
            111,
            10,
            "a",
            "float.comp",
            "makeup_gain_db",
            &[0.0],
        )),
        "duplicate target",
    );

    rejects_makeup(
        &duplicate_project(admission_lane(
            117,
            10,
            "a",
            "float.comp",
            "makeup_gain_db",
            &[],
        )),
        "duplicate empty target",
    );

    let owner_project = |owner| {
        admission_project(vec![
            admission_track(
                1,
                TrackKind::Audio,
                vec![admission_effect(10, "a")],
                if owner == 1 {
                    vec![admission_lane(
                        112,
                        10,
                        "a",
                        "float.comp",
                        "makeup_gain_db",
                        &[],
                    )]
                } else {
                    vec![]
                },
            ),
            admission_track(
                2,
                TrackKind::Audio,
                vec![],
                if owner == 2 {
                    vec![admission_lane(
                        112,
                        10,
                        "a",
                        "float.comp",
                        "makeup_gain_db",
                        &[],
                    )]
                } else {
                    vec![]
                },
            ),
        ])
    };
    admits_makeup(&owner_project(1), "wrong owner positive");
    rejects_makeup(&owner_project(2), "wrong owner");
    let kind_project = |kind| {
        admission_project(vec![admission_track(
            1,
            kind,
            vec![admission_effect(10, "a")],
            vec![admission_lane(
                113,
                10,
                "a",
                "float.comp",
                "makeup_gain_db",
                &[],
            )],
        )])
    };
    admits_makeup(&kind_project(TrackKind::Audio), "wrong kind positive");
    rejects_makeup(&kind_project(TrackKind::Bus), "wrong kind");
    let fader_project = |second_track| {
        admission_project(vec![
            admission_track(
                1,
                TrackKind::Audio,
                vec![],
                if second_track == 1 {
                    vec![admission_fader(114, 1), admission_fader(115, 1)]
                } else {
                    vec![admission_fader(114, 1)]
                },
            ),
            admission_track(
                2,
                TrackKind::Audio,
                vec![],
                if second_track == 2 {
                    vec![admission_fader(115, 2)]
                } else {
                    vec![]
                },
            ),
        ])
    };
    admits_makeup(&fader_project(2), "duplicate fader positive");
    rejects_makeup(&fader_project(1), "duplicate fader");
}

#[test]
fn makeup_profile_rejects_live_preview_and_events_without_mutation() {
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(10));
    let project = admission_project(vec![admission_track(
        1,
        TrackKind::Audio,
        vec![admission_effect(10, "a")],
        vec![admission_lane(
            100,
            10,
            "a",
            "float.comp",
            "makeup_gain_db",
            &[0.0],
        )],
    )]);
    let mut service = EngineService::new_with_semantic_compressor_makeup_profile(
        CommandBus::new(project),
        PlaybackMedia::default(),
        16,
    )
    .unwrap();
    service.capture_touched_instances = Some(std::collections::HashSet::from([instance]));
    let capture = service.capture_touched_instances.clone();
    let slots = service.event_sender().available_slots();
    assert!(!service.preview_effect_parameter(instance, "makeup_gain_db", 6.0));
    for end in [false, true] {
        let target = admission_lane(100, 10, "a", "float.comp", "makeup_gain_db", &[0.0])
            .target()
            .clone();
        assert!(!service.preview_automation_value(target, 6.0, end).unwrap());
        assert_eq!(service.capture_touched_instances, capture);
        assert_eq!(service.event_sender().available_slots(), slots);
    }
    let event = crate::BlockEvent {
        sample_offset: 0,
        event: crate::RtEvent::SetPluginParam {
            instance,
            parameter: crate::RtPluginParameter::from_builtin_id("makeup_gain_db").unwrap(),
            value: 6.0,
            write: crate::AutomationWrite::Touch,
        },
    };
    assert_eq!(
        service.event_sender().send(0, event),
        Err(crate::EventQueueError::UnsupportedProfile)
    );
    assert_eq!(service.capture_touched_instances, capture);
    assert_eq!(service.event_sender().available_slots(), slots);
}
