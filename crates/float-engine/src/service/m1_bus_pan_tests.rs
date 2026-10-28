use super::*;
use float_core::{
    AudioClipContent, AutomationLane, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
    ClipPlacement, Db, EffectInstance, MediaAsset, MediaId, MediaStorageMode, MixerState, Pan,
    PluginBackendKind, PluginId, ProjectId, ProjectMeta, SampleTime, SendRoute, StretchMode,
    TempoMap, TimeSignature, Track, TrackId, TrackKind, TrackMixState,
};
use float_media::MediaBuffer;

const FRAMES: usize = 1024;
const LAG: usize = 96;
const BUS: u128 = 0xbc03;

fn fixture(pan: f64, automated: bool) -> (Project, PlaybackMedia, Vec<f32>, Vec<f32>) {
    let audio = TrackId::from_uuid(uuid::Uuid::from_u128(0xbc01));
    let unrelated = TrackId::from_uuid(uuid::Uuid::from_u128(0xbc02));
    let bus = TrackId::from_uuid(uuid::Uuid::from_u128(BUS));
    let master = TrackId::from_uuid(uuid::Uuid::from_u128(0xbc04));
    let audio_media = MediaId::from_uuid(uuid::Uuid::from_u128(0xbc05));
    let unrelated_media = MediaId::from_uuid(uuid::Uuid::from_u128(0xbc06));
    let mut limiter = EffectInstance::new(
        InstanceId::from_uuid(uuid::Uuid::from_u128(0xbc07)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.limiter".into(),
        },
        "lookahead",
        0,
    );
    limiter.set_param("lookahead_ms".into(), 2.0);
    limiter.set_param("ceiling_db".into(), 0.0);
    let lanes: Vec<AutomationLane> = if automated {
        vec![serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::from_u128(0xbc08),
            "target": {"kind": "track_pan", "track": bus},
            "timebase": "absolute_sample", "state": {"state": "active"},
            "points": [
                {"at": {"type": "absolute", "start": 0}, "value": -0.5, "curve": {"curve": "hold"}},
                {"at": {"type": "absolute", "start": 200}, "value": 0.75, "curve": {"curve": "hold"}}
            ]
        })).unwrap()]
    } else {
        vec![]
    };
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
    let bus_mix = TrackMixState {
        volume: Db::new(-6.0).unwrap(),
        pan: Pan::new(pan).unwrap(),
        ..TrackMixState::default()
    };
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xbc09)),
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![
            Track::from_parts(
                audio,
                TrackKind::Audio,
                "A",
                vec![clip(0xbc10, audio_media)],
                vec![],
                vec![],
                TrackMixState::default(),
            ),
            Track::from_parts(
                unrelated,
                TrackKind::Audio,
                "U",
                vec![clip(0xbc11, unrelated_media)],
                vec![limiter],
                vec![],
                TrackMixState::default(),
            ),
            Track::from_parts(bus, TrackKind::Bus, "B", vec![], vec![], lanes, bus_mix),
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
    let a: Vec<f32> = (0..FRAMES)
        .flat_map(|n| {
            [
                ((n * 17 % 71) as f32 - 35.0) * 0.0002,
                ((n * 29 % 83) as f32 - 41.0) * 0.00015,
            ]
        })
        .collect();
    let u: Vec<f32> = (0..FRAMES)
        .flat_map(|n| {
            [
                ((n * 13 % 67) as f32 - 33.0) * 0.00013,
                ((n * 31 % 79) as f32 - 39.0) * 0.00011,
            ]
        })
        .collect();
    let media = PlaybackMedia::from([
        (
            audio_media,
            MediaBuffer::new(Arc::<[f32]>::from(a.clone()), 2, 48_000).unwrap(),
        ),
        (
            unrelated_media,
            MediaBuffer::new(Arc::<[f32]>::from(u.clone()), 2, 48_000).unwrap(),
        ),
    ]);
    (project, media, a, u)
}

fn reference(a: &[f32], u: &[f32], pan_at: impl Fn(usize) -> f32) -> Vec<f32> {
    let mut result = vec![0.0; FRAMES * 2];
    let gain = 10.0_f64.powf(-6.0 / 20.0) as f32;
    for output in LAG..FRAMES {
        let content = output - LAG;
        let pan = pan_at(content);
        let balance = [1.0 - pan.max(0.0), 1.0 + pan.min(0.0)];
        for channel in 0..2 {
            let input = content * 2 + channel;
            result[output * 2 + channel] = a[input] + u[input] + gain * balance[channel] * a[input];
        }
    }
    result
}

fn assert_samples(actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), FRAMES * 2);
    assert_eq!(expected.len(), FRAMES * 2);
    for (i, (actual, expected)) in actual.iter().zip(expected).enumerate() {
        assert!(
            (actual - expected).abs() <= 1.0e-6,
            "sample {i}: expected {expected}, got {actual}"
        );
    }
}

#[test]
fn bus_pan_static_public_stereo_characterization() {
    for pan in [-0.5, 0.75] {
        let (project, media, a, u) = fixture(pan, false);
        let service =
            EngineService::new_with_semantic_bus_fader_profile(CommandBus::new(project), media, 16)
                .unwrap();
        let actual = service.render_current(0, FRAMES as u64).unwrap().samples;
        let expected = reference(&a, &u, |_| pan as f32);
        assert_samples(&actual, &expected);
    }
}

#[test]
fn bus_pan_public_offline_content_time_stereo_discriminator() {
    let (project, media, a, u) = fixture(0.0, true);
    let direct = GraphCompiler::new()
        .with_semantic_bus_pan_profile()
        .compile(&project, &media, 0)
        .unwrap();
    assert!(direct.bus_pan_contract_for_test());
    let service =
        EngineService::new_with_semantic_bus_pan_profile(CommandBus::new(project), media, 16)
            .expect("own Bus pan automation must be admitted");
    let initial = service.runtime.published_graph_for_test();
    assert!(initial.bus_pan_contract_for_test());
    let actual = service.render_current(0, FRAMES as u64).unwrap().samples;
    {
        let cache = service.offline_graph.lock().unwrap();
        let graph = &cache.as_ref().unwrap().graph;
        assert!(graph.bus_pan_contract_for_test());
        assert_eq!(
            graph.main_output_delay_frames_for_test(TrackId::from_uuid(uuid::Uuid::from_u128(BUS))),
            Some(LAG as u32)
        );
        assert_eq!(graph.render_audit().endpoint_lag_frames, Some(LAG as u64));
    }
    let expected = reference(&a, &u, |content| if content < 200 { -0.5 } else { 0.75 });
    let wrong_render_time = reference(
        &a,
        &u,
        |content| if content + LAG < 200 { -0.5 } else { 0.75 },
    );
    assert_eq!(wrong_render_time.len(), FRAMES * 2);
    assert!((200..296).any(|n| {
        (0..2).any(|ch| (expected[n * 2 + ch] - wrong_render_time[n * 2 + ch]).abs() > 1.0e-6)
    }));
    assert_samples(&actual, &expected);
    for frame in [295, 296, 297] {
        for channel in 0..2 {
            let i = frame * 2 + channel;
            assert!(
                (actual[i] - expected[i]).abs() <= 1.0e-6,
                "transition frame {frame}, channel {channel}"
            );
        }
    }
}

#[test]
fn bus_fader_profile_rejects_bus_pan_automation() {
    let (project, media, _, _) = fixture(0.0, true);
    assert!(matches!(
        EngineService::new_with_semantic_bus_fader_profile(CommandBus::new(project), media, 16),
        Err(EngineServiceError::Graph(
            GraphCompileError::UnsupportedProfile {
                feature: "active automation",
                ..
            }
        ))
    ));
}

fn matrix_lane(id: u128, kind: &str, target: u128, values: &[f64]) -> AutomationLane {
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

fn matrix_track(
    id: u128,
    kind: TrackKind,
    effects: Vec<EffectInstance>,
    lanes: Vec<AutomationLane>,
) -> Track {
    Track::from_parts(
        TrackId::from_uuid(uuid::Uuid::from_u128(id)),
        kind,
        "matrix",
        vec![],
        effects,
        lanes,
        TrackMixState::default(),
    )
}

fn matrix_project(mut tracks: Vec<Track>) -> Project {
    let master = TrackId::from_uuid(uuid::Uuid::from_u128(0xbd00));
    if !tracks.iter().any(|track| track.kind() == TrackKind::Master) {
        tracks.push(matrix_track(0xbd00, TrackKind::Master, vec![], vec![]));
    }
    Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xbd01)),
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

fn matrix_makeup(
    id: u128,
    instance: u128,
    slot: &str,
    plugin: &str,
    parameter: &str,
) -> AutomationLane {
    serde_json::from_value(serde_json::json!({
        "id": uuid::Uuid::from_u128(id),
        "target": {"kind":"plugin", "instance_id": uuid::Uuid::from_u128(instance),
            "stable_slot_id":slot, "plugin_id":{"backend":"built_in", "id":plugin}, "param_id":parameter},
        "timebase":"absolute_sample", "state":{"state":"active"}, "points":[]
    })).unwrap()
}

fn matrix_comp() -> EffectInstance {
    EffectInstance::new(
        InstanceId::from_uuid(uuid::Uuid::from_u128(0xbd20)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.comp".into(),
        },
        "comp",
        0,
    )
}

fn matrix_rejected(project: Project) {
    assert!(matches!(
        GraphCompiler::new()
            .with_semantic_bus_pan_profile()
            .compile(&project, &PlaybackMedia::default(), 0),
        Err(GraphCompileError::UnsupportedProfile {
            feature: "active automation",
            ..
        })
    ));
    assert!(matches!(
        EngineService::new_with_semantic_bus_pan_profile(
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
fn bus_pan_admission_mixed_tracks_endpoints_and_empty_lanes() {
    let project = matrix_project(vec![
        matrix_track(
            1,
            TrackKind::Audio,
            vec![matrix_comp()],
            vec![
                matrix_lane(101, "track_pan", 1, &[-1.0, 1.0]),
                matrix_lane(102, "track_fader", 1, &[]),
                matrix_makeup(103, 0xbd20, "comp", "float.comp", "makeup_gain_db"),
            ],
        ),
        matrix_track(
            2,
            TrackKind::Bus,
            vec![],
            vec![
                matrix_lane(104, "track_pan", 2, &[-1.0, 1.0]),
                matrix_lane(105, "track_fader", 2, &[0.0]),
            ],
        ),
        matrix_track(
            3,
            TrackKind::Bus,
            vec![],
            vec![matrix_lane(106, "track_pan", 3, &[])],
        ),
    ]);
    let graph = GraphCompiler::new()
        .with_semantic_bus_pan_profile()
        .compile(&project, &PlaybackMedia::default(), 0)
        .unwrap();
    assert!(graph.bus_pan_contract_for_test());
    assert!(
        EngineService::new_with_semantic_bus_pan_profile(
            CommandBus::new(project),
            PlaybackMedia::default(),
            16
        )
        .is_ok()
    );
}

#[test]
fn bus_pan_admission_rejects_owner_duplicates_domain_and_makeup_metadata() {
    for track in [
        matrix_track(
            1,
            TrackKind::Bus,
            vec![],
            vec![matrix_lane(101, "track_pan", 2, &[])],
        ),
        matrix_track(
            1,
            TrackKind::Audio,
            vec![],
            vec![matrix_lane(101, "track_pan", 2, &[])],
        ),
        matrix_track(
            0xbd00,
            TrackKind::Master,
            vec![],
            vec![matrix_lane(101, "track_pan", 0xbd00, &[])],
        ),
        matrix_track(
            1,
            TrackKind::Bus,
            vec![],
            vec![
                matrix_lane(101, "track_pan", 1, &[]),
                matrix_lane(102, "track_pan", 1, &[0.0]),
            ],
        ),
        matrix_track(
            1,
            TrackKind::Bus,
            vec![],
            vec![
                matrix_lane(101, "track_pan", 1, &[]),
                matrix_lane(102, "track_pan", 1, &[]),
            ],
        ),
        matrix_track(
            1,
            TrackKind::Bus,
            vec![],
            vec![matrix_lane(101, "track_pan", 1, &[-1.001])],
        ),
        matrix_track(
            1,
            TrackKind::Bus,
            vec![],
            vec![matrix_lane(101, "track_pan", 1, &[1.001])],
        ),
        matrix_track(
            1,
            TrackKind::Audio,
            vec![matrix_comp()],
            vec![matrix_makeup(
                101,
                0xbd20,
                "wrong",
                "float.comp",
                "makeup_gain_db",
            )],
        ),
        matrix_track(
            1,
            TrackKind::Audio,
            vec![matrix_comp()],
            vec![matrix_makeup(
                101,
                0xbd20,
                "comp",
                "float.other",
                "makeup_gain_db",
            )],
        ),
        matrix_track(
            1,
            TrackKind::Audio,
            vec![matrix_comp()],
            vec![matrix_makeup(
                101,
                0xbd20,
                "comp",
                "float.comp",
                "threshold_db",
            )],
        ),
        matrix_track(
            1,
            TrackKind::Audio,
            vec![matrix_comp()],
            vec![matrix_makeup(
                101,
                0xbd21,
                "comp",
                "float.comp",
                "makeup_gain_db",
            )],
        ),
        matrix_track(
            1,
            TrackKind::Audio,
            vec![matrix_comp()],
            vec![
                matrix_makeup(101, 0xbd20, "comp", "float.comp", "makeup_gain_db"),
                matrix_makeup(102, 0xbd20, "comp", "float.comp", "makeup_gain_db"),
            ],
        ),
    ] {
        matrix_rejected(matrix_project(vec![track]));
    }
    matrix_rejected(matrix_project(vec![
        matrix_track(1, TrackKind::Audio, vec![matrix_comp()], vec![]),
        matrix_track(
            2,
            TrackKind::Audio,
            vec![],
            vec![matrix_makeup(
                101,
                0xbd20,
                "comp",
                "float.comp",
                "makeup_gain_db",
            )],
        ),
    ]));
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(Pan::new(value).is_err());
    }
}

#[test]
fn bus_pan_old_profiles_keep_existing_boundary() {
    let old = matrix_project(vec![
        matrix_track(
            1,
            TrackKind::Audio,
            vec![],
            vec![matrix_lane(101, "track_pan", 1, &[-1.0, 1.0])],
        ),
        matrix_track(
            2,
            TrackKind::Bus,
            vec![],
            vec![matrix_lane(102, "track_fader", 2, &[0.0])],
        ),
    ]);
    assert!(
        GraphCompiler::new()
            .with_semantic_bus_fader_profile()
            .compile(&old, &PlaybackMedia::default(), 0)
            .is_ok()
    );
    let new = matrix_project(vec![matrix_track(
        1,
        TrackKind::Bus,
        vec![],
        vec![matrix_lane(101, "track_pan", 1, &[])],
    )]);
    for compiler in [
        GraphCompiler::new().with_strict_supported_profile(),
        GraphCompiler::new().with_semantic_track_fader_profile(),
        GraphCompiler::new().with_semantic_multi_track_fader_profile(),
        GraphCompiler::new().with_semantic_compressor_makeup_profile(),
        GraphCompiler::new().with_semantic_track_pan_profile(),
        GraphCompiler::new().with_semantic_bus_fader_profile(),
    ] {
        assert!(matches!(
            compiler.compile(&new, &PlaybackMedia::default(), 0),
            Err(GraphCompileError::UnsupportedProfile {
                feature: "active automation",
                ..
            })
        ));
    }
    assert!(
        GraphCompiler::new()
            .compile(&new, &PlaybackMedia::default(), 0)
            .is_ok()
    );
}

#[test]
fn bus_pan_rebuild_and_irregular_callback_preserve_contract_and_samples() {
    let (project, media, a, u) = fixture(0.0, true);
    let mut service =
        EngineService::new_with_semantic_bus_pan_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let initial = service.runtime.published_graph_for_test();
    let before = service.render_current(0, FRAMES as u64).unwrap().samples;
    let block = service.compiler.max_block_frames() / 2;
    assert!(block > 0 && block != service.compiler.max_block_frames());
    assert!(service.set_plugin_block_frames(block).unwrap());
    let published = service.runtime.published_graph_for_test();
    assert!(published.bus_pan_contract_for_test());
    assert!(published.generation() > initial.generation());
    let after = service.render_current(0, FRAMES as u64).unwrap().samples;
    {
        let cache = service.offline_graph.lock().unwrap();
        let graph = &cache.as_ref().unwrap().graph;
        assert!(graph.bus_pan_contract_for_test());
        assert!(graph.semantic_model_eq_for_test(&published));
        assert_eq!(
            graph.latency_plan_bytes_for_test(),
            published.latency_plan_bytes_for_test()
        );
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
    assert!(active.bus_pan_contract_for_test());
    assert!(std::ptr::eq(active, &*published));
    let expected = reference(&a, &u, |content| if content < 200 { -0.5 } else { 0.75 });
    for samples in [&before, &after, &callback] {
        assert_samples(samples, &expected);
    }
}

#[test]
fn bus_pan_composite_nested_sends_prepared_offline_and_callback() {
    let track = |n| TrackId::from_uuid(uuid::Uuid::from_u128(n));
    let (a, u, b1, b2, master) = (
        track(0xbe01),
        track(0xbe02),
        track(0xbe03),
        track(0xbe04),
        track(0xbe05),
    );
    let (ma, mu) = (
        MediaId::from_uuid(uuid::Uuid::from_u128(0xbe06)),
        MediaId::from_uuid(uuid::Uuid::from_u128(0xbe07)),
    );
    let comp_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0xbe08));
    let mut comp = EffectInstance::new(
        comp_id,
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.comp".into(),
        },
        "comp",
        0,
    );
    comp.set_param("threshold_db".into(), 0.0);
    comp.set_param("ratio".into(), 1.0);
    let mut limiter = EffectInstance::new(
        InstanceId::from_uuid(uuid::Uuid::from_u128(0xbe09)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.limiter".into(),
        },
        "limiter",
        0,
    );
    limiter.set_param("lookahead_ms".into(), 2.0);
    limiter.set_param("ceiling_db".into(), 0.0);
    let lane = |id, target, first, second| -> AutomationLane {
        serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::from_u128(id), "target": target,
            "timebase": "absolute_sample", "state": {"state": "active"},
            "points": [
                {"at": {"type": "absolute", "start": 0}, "value": first, "curve": {"curve": "hold"}},
                {"at": {"type": "absolute", "start": 200}, "value": second, "curve": {"curve": "hold"}}
            ]
        })).unwrap()
    };
    let lanes = |id, owner, f0, f1, p0, p1| {
        vec![
            lane(
                id,
                serde_json::json!({"kind": "track_fader", "track": owner}),
                f0,
                f1,
            ),
            lane(
                id + 1,
                serde_json::json!({"kind": "track_pan", "track": owner}),
                p0,
                p1,
            ),
        ]
    };
    let mut audio_lanes = lanes(0xbe10, a, -6.0, -3.0, -0.5, 0.6);
    audio_lanes.push(lane(
        0xbe12,
        serde_json::json!({"kind": "plugin", "instance_id": comp_id,
        "stable_slot_id": "comp", "plugin_id": {"backend": "built_in", "id": "float.comp"},
        "param_id": "makeup_gain_db"}),
        2.0,
        5.0,
    ));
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
    let send = |source, destination, gain: f64, pre_fader| SendRoute {
        source,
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
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xbe20)),
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![
            Track::from_parts(
                a,
                TrackKind::Audio,
                "A",
                vec![clip(0xbe21, ma)],
                vec![comp],
                audio_lanes,
                TrackMixState::default(),
            ),
            Track::from_parts(
                u,
                TrackKind::Audio,
                "U",
                vec![clip(0xbe22, mu)],
                vec![limiter],
                vec![],
                TrackMixState::default(),
            ),
            Track::from_parts(
                b1,
                TrackKind::Bus,
                "B1",
                vec![],
                vec![],
                lanes(0xbe13, b1, -4.0, 3.0, -0.75, 0.5),
                TrackMixState::default(),
            ),
            Track::from_parts(
                b2,
                TrackKind::Bus,
                "B2",
                vec![],
                vec![],
                lanes(0xbe15, b2, 1.0, -5.0, 0.25, -0.6),
                TrackMixState::default(),
            ),
            Track::new(master, TrackKind::Master, "M"),
        ],
        MixerState::with_sends(
            Some(master),
            vec![
                send(a, b1, 0.5, true),
                send(a, b1, 0.25, false),
                send(b1, b2, 0.4, false),
            ],
        ),
        vec![
            asset(ma, "media/proxy/a.wav"),
            asset(mu, "media/proxy/u.wav"),
        ],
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
    let unrelated: Vec<f32> = (0..FRAMES)
        .flat_map(|n| {
            [
                ((n * 13 % 67) as f32 - 33.0) * 0.00013,
                ((n * 31 % 79) as f32 - 39.0) * 0.00011,
            ]
        })
        .collect();
    let media = PlaybackMedia::from([
        (
            ma,
            MediaBuffer::new(Arc::<[f32]>::from(source.clone()), 2, 48_000).unwrap(),
        ),
        (
            mu,
            MediaBuffer::new(Arc::<[f32]>::from(unrelated.clone()), 2, 48_000).unwrap(),
        ),
    ]);
    let gain = |db: f64| 10.0_f64.powf(db / 20.0) as f32;
    let balance = |pan: f32, ch| {
        if ch == 0 {
            1.0 - pan.max(0.0)
        } else {
            1.0 + pan.min(0.0)
        }
    };
    let mut expected = vec![0.0; FRAMES * 2];
    for output in LAG..FRAMES {
        let t = output - LAG;
        let early = t < 200;
        for ch in 0..2 {
            let i = t * 2 + ch;
            let raw = source[i] * gain(if early { 2.0 } else { 5.0 });
            let audio = raw
                * gain(if early { -6.0 } else { -3.0 })
                * balance(if early { -0.5 } else { 0.6 }, ch);
            let first = (raw * 0.5 + audio * 0.25)
                * gain(if early { -4.0 } else { 3.0 })
                * balance(if early { -0.75 } else { 0.5 }, ch);
            let second = first
                * 0.4
                * gain(if early { 1.0 } else { -5.0 })
                * balance(if early { 0.25 } else { -0.6 }, ch);
            expected[output * 2 + ch] = audio + unrelated[i] + first + second;
        }
    }
    let mut service =
        EngineService::new_with_semantic_bus_pan_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let initial = service.runtime.published_graph_for_test();
    assert!(initial.bus_pan_contract_for_test());
    assert!(
        initial
            .builtin_processor_identity_for_test(comp_id)
            .is_some()
    );
    for bus in [b1, b2] {
        assert_eq!(
            initial.main_output_delay_frames_for_test(bus),
            Some(LAG as u32)
        );
    }
    assert_eq!(initial.render_audit().endpoint_lag_frames, Some(LAG as u64));
    let offline = service.render_current(0, FRAMES as u64).unwrap().samples;
    {
        let cache = service.offline_graph.lock().unwrap();
        let graph = &cache.as_ref().unwrap().graph;
        assert!(graph.bus_pan_contract_for_test());
        assert!(graph.builtin_processor_identity_for_test(comp_id).is_some());
        assert!(graph.semantic_model_eq_for_test(&initial));
        assert_eq!(
            graph.latency_plan_bytes_for_test(),
            initial.latency_plan_bytes_for_test()
        );
        for bus in [b1, b2] {
            assert_eq!(
                graph.main_output_delay_frames_for_test(bus),
                Some(LAG as u32)
            );
        }
    }
    let block = service.compiler.max_block_frames() / 2;
    assert!(block > 0 && block != service.compiler.max_block_frames());
    assert!(service.set_plugin_block_frames(block).unwrap());
    let published = service.runtime.published_graph_for_test();
    assert!(published.bus_pan_contract_for_test());
    assert!(published.generation() > initial.generation());
    assert!(
        published
            .builtin_processor_identity_for_test(comp_id)
            .is_some()
    );
    for bus in [b1, b2] {
        assert_eq!(
            published.main_output_delay_frames_for_test(bus),
            Some(LAG as u32)
        );
    }
    let rebuilt = service.render_current(0, FRAMES as u64).unwrap().samples;
    {
        let cache = service.offline_graph.lock().unwrap();
        let graph = &cache.as_ref().unwrap().graph;
        assert!(graph.bus_pan_contract_for_test());
        assert!(graph.builtin_processor_identity_for_test(comp_id).is_some());
        assert!(graph.semantic_model_eq_for_test(&published));
        assert_eq!(
            graph.latency_plan_bytes_for_test(),
            published.latency_plan_bytes_for_test()
        );
        for bus in [b1, b2] {
            assert_eq!(
                graph.main_output_delay_frames_for_test(bus),
                Some(LAG as u32)
            );
        }
    }
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut callback = vec![0.0; FRAMES * 2];
    let partitions = [1, 37, 128, 19, 63];
    let (mut frame, mut part) = (0, 0);
    while frame < FRAMES {
        let count = partitions[part % partitions.len()].min(FRAMES - frame);
        rt.process(&mut callback[frame * 2..(frame + count) * 2]);
        frame += count;
        part += 1;
    }
    let active = rt.active_graph_for_test().unwrap();
    assert!(active.bus_pan_contract_for_test());
    assert!(std::ptr::eq(active, &*published));
    assert_eq!(
        active.prepared_contract_identity_for_test(),
        published.prepared_contract_identity_for_test()
    );
    assert_eq!(
        active.builtin_processor_identity_for_test(comp_id),
        published.builtin_processor_identity_for_test(comp_id)
    );
    assert_eq!(
        active.latency_plan_bytes_for_test(),
        published.latency_plan_bytes_for_test()
    );
    for bus in [b1, b2] {
        assert_eq!(
            active.main_output_delay_frames_for_test(bus),
            Some(LAG as u32)
        );
    }
    for samples in [&offline, &rebuilt, &callback] {
        assert_samples(samples, &expected);
        for frame in [295, 296, 297] {
            for ch in 0..2 {
                let i = frame * 2 + ch;
                assert!(
                    (samples[i] - expected[i]).abs() <= 1e-6,
                    "frame {frame}, channel {ch}"
                );
            }
        }
    }
}
