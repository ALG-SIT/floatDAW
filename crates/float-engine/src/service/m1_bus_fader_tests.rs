use super::*;
use float_core::{
    AudioClipContent, AutomationLane, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
    ClipPlacement, Db, EffectInstance, MediaAsset, MediaId, MediaStorageMode, MixerState,
    PluginBackendKind, PluginId, ProjectId, ProjectMeta, SampleTime, SendRoute, StretchMode,
    TempoMap, TimeSignature, Track, TrackId, TrackKind, TrackMixState,
};
use float_media::MediaBuffer;

#[test]
fn bus_fader_public_offline_content_time_stereo_discriminator() {
    const FRAMES: usize = 1024;
    const LAG: usize = 96;
    let sample_rate = 48_000;
    let audio = TrackId::from_uuid(uuid::Uuid::from_u128(0xb101));
    let unrelated = TrackId::from_uuid(uuid::Uuid::from_u128(0xb102));
    let bus = TrackId::from_uuid(uuid::Uuid::from_u128(0xb103));
    let master = TrackId::from_uuid(uuid::Uuid::from_u128(0xb104));
    let audio_media = MediaId::from_uuid(uuid::Uuid::from_u128(0xb105));
    let unrelated_media = MediaId::from_uuid(uuid::Uuid::from_u128(0xb106));
    let mut limiter = EffectInstance::new(
        InstanceId::from_uuid(uuid::Uuid::from_u128(0xb107)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.limiter".into(),
        },
        "lookahead",
        0,
    );
    limiter.set_param("lookahead_ms".into(), 2.0);
    limiter.set_param("ceiling_db".into(), 0.0);
    let lane: AutomationLane = serde_json::from_value(serde_json::json!({
        "id": uuid::Uuid::from_u128(0xb108),
        "target": {"kind": "track_fader", "track": bus},
        "timebase": "absolute_sample", "state": {"state": "active"},
        "points": [
            {"at": {"type": "absolute", "start": 0}, "value": 0.0, "curve": {"curve": "hold"}},
            {"at": {"type": "absolute", "start": 200}, "value": -6.0, "curve": {"curve": "hold"}}
        ]
    }))
    .unwrap();
    let clip = |id, media_id| {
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
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xb109)),
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![
            Track::from_parts(
                audio,
                TrackKind::Audio,
                "A",
                vec![clip(0xb110, audio_media)],
                vec![limiter],
                vec![],
                TrackMixState::default(),
            ),
            Track::from_parts(
                unrelated,
                TrackKind::Audio,
                "U",
                vec![clip(0xb111, unrelated_media)],
                vec![],
                vec![],
                TrackMixState::default(),
            ),
            Track::from_parts(
                bus,
                TrackKind::Bus,
                "B",
                vec![],
                vec![],
                vec![lane],
                TrackMixState::default(),
            ),
            Track::new(master, TrackKind::Master, "M"),
        ],
        MixerState::with_sends(
            Some(master),
            vec![SendRoute {
                source: audio,
                destination: bus,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            }],
        ),
        vec![
            MediaAsset::new(
                audio_media,
                None,
                "media/proxy/a.wav",
                "A",
                MediaStorageMode::ProxyOnlyRecovered,
            ),
            MediaAsset::new(
                unrelated_media,
                None,
                "media/proxy/u.wav",
                "U",
                MediaStorageMode::ProxyOnlyRecovered,
            ),
        ],
    )
    .unwrap();
    let source_a: Vec<f32> = (0..FRAMES)
        .flat_map(|n| {
            [
                ((n * 17 % 71) as f32 - 35.0) * 0.0002,
                ((n * 29 % 83) as f32 - 41.0) * 0.00015,
            ]
        })
        .collect();
    let source_u: Vec<f32> = (0..FRAMES)
        .flat_map(|n| {
            [
                ((n * 23 % 79) as f32 - 39.0) * 0.00017,
                ((n * 31 % 89) as f32 - 44.0) * 0.00012,
            ]
        })
        .collect();
    let media = PlaybackMedia::from([
        (
            audio_media,
            MediaBuffer::new(Arc::<[f32]>::from(source_a.clone()), 2, sample_rate).unwrap(),
        ),
        (
            unrelated_media,
            MediaBuffer::new(Arc::<[f32]>::from(source_u.clone()), 2, sample_rate).unwrap(),
        ),
    ]);
    let mut service =
        EngineService::new_with_semantic_bus_fader_profile(CommandBus::new(project), media, 16)
            .expect("the Bus fader profile must admit own-Bus fader automation");
    let actual = service.render_current(0, FRAMES as u64).unwrap().samples;
    {
        let cache = service.offline_graph.lock().unwrap();
        assert_eq!(
            cache
                .as_ref()
                .unwrap()
                .graph
                .render_audit()
                .endpoint_lag_frames,
            Some(LAG as u64)
        );
    }
    let mut expected = vec![0.0_f32; FRAMES * 2];
    let mut wrong_render_time = expected.clone();
    let mut wrong_global_owner = expected.clone();
    let attenuated = 10.0_f64.powf(-6.0 / 20.0) as f32;
    for n in LAG..FRAMES {
        let content = n - LAG;
        let gain = if content < 200 { 1.0 } else { attenuated };
        let render_gain = if n < 200 { 1.0 } else { attenuated };
        for channel in 0..2 {
            let output = n * 2 + channel;
            let input = content * 2 + channel;
            let a = source_a[input];
            let u = source_u[input];
            expected[output] = a + u + a * gain;
            wrong_render_time[output] = a + u + a * render_gain;
            wrong_global_owner[output] = (a + u + a) * gain;
        }
    }
    assert_eq!(actual.len(), FRAMES * 2);
    assert_eq!(expected.len(), FRAMES * 2);
    assert_eq!(wrong_render_time.len(), FRAMES * 2);
    assert_eq!(wrong_global_owner.len(), FRAMES * 2);
    assert!(
        (200..296).any(|n| (0..2).any(|channel| {
            let i = n * 2 + channel;
            (expected[i] - wrong_render_time[i]).abs() > 1.0e-6
        })),
        "content sample 200 must reach output sample 296"
    );
    assert!(
        (296..FRAMES).any(|n| (0..2).any(|channel| {
            let i = n * 2 + channel;
            (expected[i] - wrong_global_owner[i]).abs() > 1.0e-6
        })),
        "Bus gain must not apply to the direct Audio paths"
    );
    for (i, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
        assert!(
            (actual - expected).abs() <= 1.0e-6,
            "sample {i}: expected {expected}, got {actual}"
        );
    }

    let range = service.render_current(123, 777).unwrap().samples;
    assert_eq!(range.len(), (777 - 123) * 2);
    for (i, (actual, expected)) in range.iter().zip(&expected[123 * 2..777 * 2]).enumerate() {
        assert!((actual - expected).abs() <= 1.0e-6, "range sample {i}");
    }
    let initial = service.runtime.published_graph_for_test();
    assert!(initial.bus_fader_contract_for_test());
    {
        let cache = service.offline_graph.lock().unwrap();
        let graph = &cache.as_ref().unwrap().graph;
        assert!(graph.bus_fader_contract_for_test());
        assert!(graph.semantic_model_eq_for_test(&initial));
        assert_eq!(
            graph.latency_plan_bytes_for_test(),
            initial.latency_plan_bytes_for_test()
        );
    }
    let block = service.compiler.max_block_frames() / 2;
    assert!(block > 0);
    assert_ne!(block, service.compiler.max_block_frames());
    assert!(service.set_plugin_block_frames(block).unwrap());
    let published = service.runtime.published_graph_for_test();
    assert!(published.bus_fader_contract_for_test());
    assert!(published.generation() > initial.generation());
    assert!(!std::ptr::eq(&*initial, &*published));
    let rebuilt = service.render_current(0, FRAMES as u64).unwrap().samples;
    {
        let cache = service.offline_graph.lock().unwrap();
        let graph = &cache.as_ref().unwrap().graph;
        assert!(graph.bus_fader_contract_for_test());
        assert!(graph.semantic_model_eq_for_test(&published));
        assert_eq!(
            graph.latency_plan_bytes_for_test(),
            published.latency_plan_bytes_for_test()
        );
        assert_eq!(graph.render_audit().endpoint_lag_frames, Some(LAG as u64));
    }
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut callback = vec![0.0; FRAMES * 2];
    let partitions = [1, 37, 128, 19, 63];
    let mut frame = 0;
    let mut part = 0;
    while frame < FRAMES {
        let count = partitions[part % partitions.len()].min(FRAMES - frame);
        rt.process(&mut callback[frame * 2..(frame + count) * 2]);
        frame += count;
        part += 1;
    }
    assert_eq!(frame, FRAMES);
    let active = rt.active_graph_for_test().unwrap();
    assert!(active.bus_fader_contract_for_test());
    assert!(std::ptr::eq(active, &*published));
    assert_eq!(
        active.semantic_bytes_for_test(),
        published.semantic_bytes_for_test()
    );
    assert_eq!(
        active.latency_plan_bytes_for_test(),
        published.latency_plan_bytes_for_test()
    );
    for (label, samples) in [("rebuilt", &rebuilt), ("callback", &callback)] {
        assert_eq!(samples.len(), expected.len(), "{label} length");
        for (i, (actual, expected)) in samples.iter().zip(&expected).enumerate() {
            assert!(
                (actual - expected).abs() <= 1.0e-6,
                "{label} sample {i}: expected {expected}, got {actual}"
            );
        }
    }
}

fn bus_lane(id: u128, kind: &str, target: u128, values: &[f64]) -> AutomationLane {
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
        "target": {"kind": kind, "track": uuid::Uuid::from_u128(target)},
        "timebase": "absolute_sample", "state": {"state": "active"}, "points": points
    }))
    .unwrap()
}

fn bus_track(id: u128, kind: TrackKind, lanes: Vec<AutomationLane>) -> Track {
    Track::from_parts(
        TrackId::from_uuid(uuid::Uuid::from_u128(id)),
        kind,
        "admission",
        vec![],
        vec![],
        lanes,
        TrackMixState::default(),
    )
}

fn bus_project(mut tracks: Vec<Track>) -> Project {
    let master = TrackId::from_uuid(uuid::Uuid::from_u128(0xe001));
    if !tracks.iter().any(|track| track.kind() == TrackKind::Master) {
        tracks.push(bus_track(0xe001, TrackKind::Master, vec![]));
    }
    Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xe000)),
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        tracks,
        MixerState::with_sends(Some(master), vec![]),
        vec![],
    )
    .unwrap()
}

fn bus_service(project: Project) -> Result<EngineService, EngineServiceError> {
    EngineService::new_with_semantic_bus_fader_profile(
        CommandBus::new(project),
        PlaybackMedia::default(),
        16,
    )
}

#[test]
fn bus_fader_admission_keys_and_old_pan_profile() {
    let project = bus_project(vec![
        bus_track(
            1,
            TrackKind::Audio,
            vec![bus_lane(101, "track_fader", 1, &[])],
        ),
        bus_track(
            2,
            TrackKind::Bus,
            vec![bus_lane(102, "track_fader", 2, &[])],
        ),
        bus_track(
            3,
            TrackKind::Bus,
            vec![bus_lane(103, "track_fader", 3, &[0.0])],
        ),
        bus_track(
            4,
            TrackKind::Audio,
            vec![bus_lane(104, "track_pan", 4, &[-1.0, 1.0])],
        ),
    ]);
    let graph = GraphCompiler::new()
        .with_semantic_bus_fader_profile()
        .compile(&project, &PlaybackMedia::default(), 0)
        .unwrap();
    assert!(graph.bus_fader_contract_for_test());
    assert!(bus_service(project.clone()).is_ok());
    assert!(matches!(
        GraphCompiler::new()
            .with_semantic_track_pan_profile()
            .compile(&project, &PlaybackMedia::default(), 0),
        Err(GraphCompileError::UnsupportedProfile {
            feature: "active automation",
            ..
        })
    ));
    assert!(matches!(
        EngineService::new_with_semantic_track_pan_profile(
            CommandBus::new(project),
            PlaybackMedia::default(),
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
fn bus_fader_admission_rejects_wrong_owner_duplicates_and_domains() {
    let cases = vec![
        bus_track(
            1,
            TrackKind::Bus,
            vec![bus_lane(101, "track_fader", 2, &[])],
        ),
        bus_track(
            1,
            TrackKind::Bus,
            vec![
                bus_lane(101, "track_fader", 1, &[]),
                bus_lane(102, "track_fader", 1, &[0.0]),
            ],
        ),
        bus_track(
            1,
            TrackKind::Bus,
            vec![
                bus_lane(101, "track_fader", 1, &[]),
                bus_lane(102, "track_fader", 1, &[]),
            ],
        ),
        bus_track(1, TrackKind::Bus, vec![bus_lane(101, "track_pan", 1, &[])]),
        bus_track(
            0xe001,
            TrackKind::Master,
            vec![bus_lane(101, "track_fader", 0xe001, &[])],
        ),
        bus_track(
            1,
            TrackKind::Audio,
            vec![bus_lane(101, "track_pan", 1, &[-1.001])],
        ),
        bus_track(
            1,
            TrackKind::Audio,
            vec![bus_lane(101, "track_pan", 1, &[1.001])],
        ),
    ];
    for track in cases {
        assert!(matches!(
            bus_service(bus_project(vec![track])),
            Err(EngineServiceError::Graph(
                GraphCompileError::UnsupportedProfile {
                    feature: "active automation",
                    ..
                }
            ))
        ));
    }
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(float_core::Pan::new(value).is_err());
    }
}

fn bus_makeup_lane(
    id: u128,
    instance: u128,
    slot: &str,
    backend: &str,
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
            "stable_slot_id": slot, "plugin_id": {"backend": backend, "id": plugin}, "param_id": parameter},
        "timebase": "absolute_sample", "state": {"state": "active"}, "points": points
    })).unwrap()
}

#[test]
fn bus_fader_admission_rejects_makeup_mismatches_and_duplicates() {
    let effect = || {
        EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(10)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.comp".into(),
            },
            "comp",
            0,
        )
    };
    let track = |lanes| {
        Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(1)),
            TrackKind::Audio,
            "audio",
            vec![],
            vec![effect()],
            lanes,
            TrackMixState::default(),
        )
    };
    let valid = || {
        bus_makeup_lane(
            100,
            10,
            "comp",
            "built_in",
            "float.comp",
            "makeup_gain_db",
            &[],
        )
    };
    assert!(bus_service(bus_project(vec![track(vec![valid()])])).is_ok());
    for lane in [
        bus_makeup_lane(
            101,
            11,
            "comp",
            "built_in",
            "float.comp",
            "makeup_gain_db",
            &[],
        ),
        bus_makeup_lane(
            101,
            10,
            "wrong",
            "built_in",
            "float.comp",
            "makeup_gain_db",
            &[],
        ),
        bus_makeup_lane(101, 10, "comp", "clap", "float.comp", "makeup_gain_db", &[]),
        bus_makeup_lane(
            101,
            10,
            "comp",
            "built_in",
            "float.other",
            "makeup_gain_db",
            &[],
        ),
        bus_makeup_lane(
            101,
            10,
            "comp",
            "built_in",
            "float.comp",
            "threshold_db",
            &[],
        ),
    ] {
        assert!(matches!(
            bus_service(bus_project(vec![track(vec![lane])])),
            Err(EngineServiceError::Graph(
                GraphCompileError::UnsupportedProfile {
                    feature: "active automation",
                    ..
                }
            ))
        ));
    }
    for values in [&[][..], &[1.0][..]] {
        let duplicate = bus_makeup_lane(
            101,
            10,
            "comp",
            "built_in",
            "float.comp",
            "makeup_gain_db",
            values,
        );
        assert!(matches!(
            bus_service(bus_project(vec![track(vec![valid(), duplicate])])),
            Err(EngineServiceError::Graph(
                GraphCompileError::UnsupportedProfile {
                    feature: "active automation",
                    ..
                }
            ))
        ));
    }
}

#[test]
fn m1_bus_fader_composite_sends_and_automation_follow_content_time() {
    const FRAMES: usize = 1024;
    const LAG: usize = 96;
    let rate = 48_000;
    let track = |n| TrackId::from_uuid(uuid::Uuid::from_u128(n));
    let a = track(0xf101);
    let u = track(0xf102);
    let b = track(0xf103);
    let c = track(0xf104);
    let master = track(0xf105);
    let media_a = MediaId::from_uuid(uuid::Uuid::from_u128(0xf106));
    let media_u = MediaId::from_uuid(uuid::Uuid::from_u128(0xf107));
    let comp_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0xf108));
    let mut limiter = EffectInstance::new(
        InstanceId::from_uuid(uuid::Uuid::from_u128(0xf109)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.limiter".into(),
        },
        "limiter",
        0,
    );
    limiter.set_param("lookahead_ms".into(), 2.0);
    limiter.set_param("ceiling_db".into(), 0.0);
    let mut comp = EffectInstance::new(
        comp_id,
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.comp".into(),
        },
        "comp",
        1,
    );
    comp.set_param("threshold_db".into(), 0.0);
    comp.set_param("ratio".into(), 1.0);
    let lane =
        |id, target, points: &[(usize, f64, &str)]| -> AutomationLane {
            let points: Vec<_> = points.iter().map(|(at, value, curve)| serde_json::json!({
            "at": {"type":"absolute", "start":at}, "value":value, "curve":{"curve":curve}
        })).collect();
            serde_json::from_value(serde_json::json!({
                "id": uuid::Uuid::from_u128(id), "target":target,
                "timebase":"absolute_sample", "state":{"state":"active"}, "points":points
            }))
            .unwrap()
        };
    let af = lane(
        0xf110,
        serde_json::json!({"kind":"track_fader", "track":a.as_uuid()}),
        &[
            (20, -8.0, "hold"),
            (200, -6.0, "linear"),
            (575, 2.0, "hold"),
            (576, -3.0, "hold"),
        ],
    );
    let pan = lane(
        0xf111,
        serde_json::json!({"kind":"track_pan", "track":a.as_uuid()}),
        &[(30, -0.5, "hold"), (201, 0.6, "hold"), (576, -0.25, "hold")],
    );
    let makeup = lane(
        0xf112,
        serde_json::json!({"kind":"plugin", "instance_id":comp_id,
        "stable_slot_id":"comp", "plugin_id":{"backend":"built_in","id":"float.comp"},
        "param_id":"makeup_gain_db"}),
        &[(40, 2.0, "hold"), (200, 5.0, "hold"), (575, -2.0, "hold")],
    );
    let bf = lane(
        0xf113,
        serde_json::json!({"kind":"track_fader", "track":b.as_uuid()}),
        &[(50, -4.0, "hold"), (201, 3.0, "hold"), (576, -7.0, "hold")],
    );
    let cf = lane(
        0xf114,
        serde_json::json!({"kind":"track_fader", "track":c.as_uuid()}),
        &[(60, 1.0, "hold"), (200, -5.0, "hold"), (575, 4.0, "hold")],
    );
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
    let send = |destination, gain: f64, pre_fader| SendRoute {
        source: a,
        destination,
        gain: Db::new(20.0 * gain.log10()).unwrap(),
        enabled: true,
        pre_fader,
        source_output: None,
        destination_input: None,
    };
    let asset = |id, path| {
        MediaAsset::new(
            id,
            None,
            path,
            "source",
            MediaStorageMode::ProxyOnlyRecovered,
        )
    };
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xf115)),
            rate,
            TempoMap::constant(rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![
            Track::from_parts(
                a,
                TrackKind::Audio,
                "A",
                vec![clip(0xf116, media_a)],
                vec![limiter, comp],
                vec![af, pan, makeup],
                TrackMixState::default(),
            ),
            Track::from_parts(
                u,
                TrackKind::Audio,
                "U",
                vec![clip(0xf117, media_u)],
                vec![],
                vec![],
                TrackMixState::default(),
            ),
            Track::from_parts(
                b,
                TrackKind::Bus,
                "B",
                vec![],
                vec![],
                vec![bf],
                TrackMixState::default(),
            ),
            Track::from_parts(
                c,
                TrackKind::Bus,
                "C",
                vec![],
                vec![],
                vec![cf],
                TrackMixState::default(),
            ),
            Track::new(master, TrackKind::Master, "M"),
        ],
        MixerState::with_sends(Some(master), vec![send(b, 0.5, true), send(c, 0.25, false)]),
        vec![
            asset(media_a, "media/proxy/a.wav"),
            asset(media_u, "media/proxy/u.wav"),
        ],
    )
    .unwrap();
    let source_a: Vec<f32> = (0..FRAMES)
        .flat_map(|n| {
            [
                ((n * 17 % 71) as f32 - 35.0) * 0.0002,
                ((n * 29 % 83) as f32 - 41.0) * 0.00015,
            ]
        })
        .collect();
    let source_u: Vec<f32> = (0..FRAMES)
        .flat_map(|n| {
            [
                ((n * 23 % 79) as f32 - 39.0) * 0.00017,
                ((n * 31 % 89) as f32 - 44.0) * 0.00012,
            ]
        })
        .collect();
    let media = PlaybackMedia::from([
        (
            media_a,
            MediaBuffer::new(Arc::<[f32]>::from(source_a.clone()), 2, rate).unwrap(),
        ),
        (
            media_u,
            MediaBuffer::new(Arc::<[f32]>::from(source_u.clone()), 2, rate).unwrap(),
        ),
    ]);
    let mut service =
        EngineService::new_with_semantic_bus_fader_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let gain = |db: f64| 10.0_f64.powf(db / 20.0) as f32;
    // Each variant changes one musical rule while keeping the input signals fixed.
    let oracle = |variant: usize| {
        let mut output = vec![0.0_f32; FRAMES * 2];
        for n in LAG..FRAMES {
            let t = n - LAG;
            let at = if variant == 4 { n } else { t };
            let f_db = if at < 200 {
                -8.0
            } else if at < 575 {
                -6.0 + 8.0 * (at - 200) as f64 / 375.0
            } else if at < 576 {
                2.0
            } else {
                -3.0
            };
            let f = if variant == 5 && (200..575).contains(&at) {
                gain(-6.0) + (gain(2.0) - gain(-6.0)) * (at - 200) as f32 / 375.0
            } else {
                gain(f_db)
            };
            let p: f32 = if at < 201 {
                -0.5
            } else if at < 576 {
                0.6
            } else {
                -0.25
            };
            let m = gain(if at < 200 {
                2.0
            } else if at < 575 {
                5.0
            } else {
                -2.0
            });
            let bg = gain(if at < 201 {
                -4.0
            } else if at < 576 {
                3.0
            } else {
                -7.0
            });
            let cg = gain(if at < 200 {
                1.0
            } else if at < 575 {
                -5.0
            } else {
                4.0
            });
            for channel in 0..2 {
                let i = n * 2 + channel;
                let raw = source_a[t * 2 + channel] * m;
                let balance = if channel == 0 {
                    1.0 - p.max(0.0)
                } else {
                    1.0 + p.min(0.0)
                };
                let post = raw * f * balance;
                let unrelated = source_u[t * 2 + channel];
                output[i] = match variant {
                    1 => post + 0.5 * post * bg + 0.25 * raw * cg + unrelated,
                    2 => 0.5 * raw * bg + 0.25 * post * cg + unrelated,
                    3 => (post + 0.5 * raw + 0.25 * post + unrelated) * bg,
                    _ => post + 0.5 * raw * bg + 0.25 * post * cg + unrelated,
                };
            }
        }
        output
    };
    let expected = oracle(0);
    for variant in 1..=5 {
        let wrong = oracle(variant);
        assert!(
            expected
                .iter()
                .zip(&wrong)
                .any(|(a, b)| (a - b).abs() > 1.0e-6),
            "wrong reference {variant} must be distinguishable"
        );
    }
    let initial_render = service.render_current(0, FRAMES as u64).unwrap().samples;
    let initial = service.runtime.published_graph_for_test();
    assert!(initial.bus_fader_contract_for_test());
    for id in [b, c] {
        assert_eq!(initial.track_latency_plan(id), Some((96, 96)));
    }
    {
        let cache = service.offline_graph.lock().unwrap();
        let graph = &cache.as_ref().unwrap().graph;
        assert!(graph.semantic_model_eq_for_test(&initial));
        assert_eq!(graph.render_audit().endpoint_lag_frames, Some(LAG as u64));
        for id in [b, c] {
            assert_eq!(graph.track_latency_plan(id), Some((96, 96)));
        }
    }
    let block = service.compiler.max_block_frames() / 2;
    assert!(block > 0 && block != service.compiler.max_block_frames());
    assert!(service.set_plugin_block_frames(block).unwrap());
    let published = service.runtime.published_graph_for_test();
    assert!(published.generation() > initial.generation());
    assert!(!std::ptr::eq(&*initial, &*published));
    let rebuilt = service.render_current(0, FRAMES as u64).unwrap().samples;
    {
        let cache = service.offline_graph.lock().unwrap();
        let graph = &cache.as_ref().unwrap().graph;
        assert!(graph.semantic_model_eq_for_test(&published));
        assert_eq!(graph.render_audit().endpoint_lag_frames, Some(LAG as u64));
        for id in [b, c] {
            assert_eq!(graph.track_latency_plan(id), Some((96, 96)));
            assert_eq!(published.track_latency_plan(id), Some((96, 96)));
        }
    }
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut callback = vec![0.0; FRAMES * 2];
    let partitions = [1, 37, 128, 19, 63];
    let mut frame = 0;
    let mut part = 0;
    while frame < FRAMES {
        let count = partitions[part % partitions.len()].min(FRAMES - frame);
        rt.process(&mut callback[frame * 2..(frame + count) * 2]);
        frame += count;
        part += 1;
    }
    let active = rt.active_graph_for_test().unwrap();
    assert!(std::ptr::eq(active, &*published));
    assert_eq!(
        rt.active_generation_for_test(),
        Some(published.generation())
    );
    assert!(active.semantic_model_eq_for_test(&published));
    for id in [b, c] {
        assert_eq!(active.track_latency_plan(id), Some((96, 96)));
    }
    for (label, actual) in [
        ("initial", &initial_render),
        ("rebuilt", &rebuilt),
        ("callback", &callback),
    ] {
        assert_eq!(actual.len(), FRAMES * 2, "{label} length");
        for (i, (actual, expected)) in actual.iter().zip(&expected).enumerate() {
            assert!(
                (actual - expected).abs() <= 1.0e-6,
                "{label} sample {i}: expected {expected}, got {actual}"
            );
        }
    }
}

#[test]
fn track_group_routes_once_through_bus_and_respects_solo() {
    use float_core::TrackOutputGroup;
    const FRAMES: usize = 128;
    let ids: Vec<_> = (0..5)
        .map(|n| TrackId::from_uuid(uuid::Uuid::from_u128(0xabc00 + n)))
        .collect();
    let media_ids: Vec<_> = (0..3)
        .map(|n| MediaId::from_uuid(uuid::Uuid::from_u128(0xabd00 + n)))
        .collect();
    let make_project = |solo: Option<usize>, mute_bus: bool| {
        let mut tracks = Vec::new();
        for n in 0..3 {
            let clip = Clip::new(
                ClipId::from_uuid(uuid::Uuid::from_u128(0xabe00 + n as u128)),
                ClipPlacement::Absolute {
                    start: SampleTime::ZERO,
                },
                ClipExtent::samples(FRAMES as i64).unwrap(),
                ClipContent::Audio(
                    AudioClipContent::new(
                        media_ids[n],
                        SampleTime::ZERO,
                        FRAMES as i64,
                        StretchMode::None,
                    )
                    .unwrap(),
                ),
                ClipFades::default(),
                Db::UNITY,
            )
            .unwrap();
            tracks.push(Track::from_parts(
                ids[n],
                TrackKind::Audio,
                "source",
                vec![clip],
                vec![],
                vec![],
                TrackMixState {
                    solo: solo == Some(n),
                    ..Default::default()
                },
            ));
        }
        // CreateTrackGroup appends the bus after every existing track, including master.
        tracks.push(Track::new(ids[4], TrackKind::Master, "master"));
        tracks.push(Track::from_parts(
            ids[3],
            TrackKind::Bus,
            "group",
            vec![],
            vec![],
            vec![],
            TrackMixState {
                volume: Db::new(-6.0).unwrap(),
                solo: solo == Some(3),
                mute: mute_bus,
                ..Default::default()
            },
        ));
        Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(uuid::Uuid::from_u128(0xabfff)),
                48000,
                TempoMap::constant(48000, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            tracks,
            MixerState::with_sends(Some(ids[4]), vec![]),
            media_ids
                .iter()
                .map(|id| {
                    MediaAsset::new(
                        *id,
                        None,
                        "media/proxy/a.wav",
                        "A",
                        MediaStorageMode::ProxyOnlyRecovered,
                    )
                })
                .collect(),
        )
        .unwrap()
        .with_track_groups(vec![TrackOutputGroup {
            bus: ids[3],
            members: vec![ids[0], ids[1]],
            collapsed: false,
        }])
        .unwrap()
    };
    let media: PlaybackMedia = media_ids
        .iter()
        .enumerate()
        .map(|(n, id)| {
            (
                *id,
                MediaBuffer::new(
                    Arc::<[f32]>::from(vec![(n + 1) as f32 * 0.01; FRAMES * 2]),
                    2,
                    48000,
                )
                .unwrap(),
            )
        })
        .collect();
    let gain = 10.0_f32.powf(-6.0 / 20.0);
    for (solo, muted, expected) in [
        (None, false, 0.03 * gain + 0.03),
        (Some(3), false, 0.03 * gain),
        (Some(0), false, 0.01 * gain),
        (Some(2), false, 0.03),
        (None, true, 0.03),
    ] {
        for semantic in [false, true] {
            let bus = CommandBus::new(make_project(solo, muted));
            let mut service = if semantic {
                EngineService::new_with_semantic_bus_fader_profile(bus, media.clone(), 16)
            } else {
                EngineService::new(bus, media.clone(), 16)
            }
            .unwrap();
            let samples = service.render_current(0, FRAMES as u64).unwrap().samples;
            service.transport().play();
            let mut rt = service.take_rt_processor().unwrap();
            let mut callback = vec![0.0; FRAMES * 2];
            for chunk in callback.chunks_mut(26) {
                rt.process(chunk);
            }
            for sample in samples.iter().chain(&callback) {
                assert!(
                    (sample - expected).abs() < 1e-6,
                    "semantic={semantic} solo={solo:?} mute={muted}: {sample} != {expected}"
                );
            }
        }
    }
}
