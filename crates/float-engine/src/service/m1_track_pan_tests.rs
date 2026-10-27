use super::*;
use float_core::{
    AudioClipContent, AutomationLane, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
    ClipPlacement, Db, EffectInstance, MediaAsset, MediaId, MediaStorageMode, MixerState,
    PluginBackendKind, PluginId, ProjectId, ProjectMeta, SampleTime, StretchMode, TempoMap,
    TimeSignature, Track, TrackId, TrackKind, TrackMixState,
};
use float_media::MediaBuffer;

#[test]
fn pan_public_offline_content_time_stereo_discriminator() {
    const FRAMES: usize = 1024;
    let sample_rate = 48_000;
    let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xc101));
    let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xc102));
    let master_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xc108));
    let limiter_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0xc103));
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
    let lane: AutomationLane = serde_json::from_value(serde_json::json!({
        "id": uuid::Uuid::from_u128(0xc105),
        "target": {"kind": "track_pan", "track": track_id},
        "timebase": "absolute_sample",
        "state": {"state": "active"},
        "points": [
            {"at": {"type": "absolute", "start": 0}, "value": -0.6, "curve": {"curve": "hold"}},
            {"at": {"type": "absolute", "start": 200}, "value": 0.7, "curve": {"curve": "hold"}}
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
        "Pan",
        vec![clip],
        vec![limiter],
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
            Track::from_parts(
                master_id,
                TrackKind::Master,
                "Master",
                vec![],
                vec![],
                vec![],
                TrackMixState::default(),
            ),
        ],
        MixerState::with_sends(Some(master_id), vec![]),
        vec![MediaAsset::new(
            media_id,
            None,
            "media/proxy/pan.wav",
            "pan",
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
    let service =
        EngineService::new_with_semantic_track_pan_profile(CommandBus::new(project), media, 16)
            .expect("the new opt-in track pan profile must admit own-track pan automation");
    let actual = service.render_current(0, FRAMES as u64).unwrap().samples;
    let published = service.runtime.published_graph_for_test();
    assert!(published.track_pan_contract_for_test());
    {
        let cache = service.offline_graph.lock().unwrap();
        let graph = &cache.as_ref().unwrap().graph;
        assert!(graph.track_pan_contract_for_test());
        assert!(graph.semantic_model_eq_for_test(&published));
        assert_eq!(graph.render_audit().endpoint_lag_frames, Some(96));
    }
    let mut expected = vec![0.0; FRAMES * 2];
    let mut wrong_render_time = expected.clone();
    for n in 96..FRAMES {
        let content = n - 96;
        let pan = if content < 200 { -0.6_f32 } else { 0.7_f32 };
        let wrong_pan = if n < 200 { -0.6_f32 } else { 0.7_f32 };
        let factors = [1.0 - pan.max(0.0), 1.0 + pan.min(0.0)];
        let wrong_factors = [1.0 - wrong_pan.max(0.0), 1.0 + wrong_pan.min(0.0)];
        for channel in 0..2 {
            expected[n * 2 + channel] = source[content * 2 + channel] * factors[channel];
            wrong_render_time[n * 2 + channel] =
                source[content * 2 + channel] * wrong_factors[channel];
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

fn pan_admission_lane(id: u128, kind: &str, target: u128, values: &[f64]) -> AutomationLane {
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

fn pan_admission_track(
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

fn pan_admission_project(mut tracks: Vec<Track>) -> Project {
    let master = TrackId::from_uuid(uuid::Uuid::from_u128(0xf001));
    if !tracks.iter().any(|track| track.kind() == TrackKind::Master) {
        tracks.push(pan_admission_track(
            0xf001,
            TrackKind::Master,
            vec![],
            vec![],
        ));
    }
    Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xf000)),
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

fn pan_compile(project: &Project) -> Result<CompiledGraph, GraphCompileError> {
    GraphCompiler::new()
        .with_semantic_track_pan_profile()
        .compile(project, &PlaybackMedia::default(), 0)
}

#[test]
fn pan_admission_composes_distinct_tracks_fader_and_makeup() {
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xf010));
    let plugin = PluginId {
        backend: PluginBackendKind::BuiltIn,
        id: "float.comp".into(),
    };
    let effect = EffectInstance::new(instance, plugin.clone(), "comp", 0);
    let makeup: AutomationLane = serde_json::from_value(serde_json::json!({
        "id": uuid::Uuid::from_u128(0xf014),
        "target": {"kind":"plugin", "instance_id":instance, "stable_slot_id":"comp", "plugin_id":plugin, "param_id":"makeup_gain_db"},
        "timebase":"absolute_sample", "state":{"state":"active"}, "points":[]
    })).unwrap();
    let instance2 = InstanceId::from_uuid(uuid::Uuid::from_u128(0xf015));
    let effect2 = EffectInstance::new(instance2, plugin.clone(), "comp2", 0);
    let makeup2: AutomationLane = serde_json::from_value(serde_json::json!({
        "id": uuid::Uuid::from_u128(0xf016),
        "target": {"kind":"plugin", "instance_id":instance2, "stable_slot_id":"comp2", "plugin_id":plugin, "param_id":"makeup_gain_db"},
        "timebase":"absolute_sample", "state":{"state":"active"}, "points":[]
    })).unwrap();
    let project = pan_admission_project(vec![
        pan_admission_track(
            1,
            TrackKind::Audio,
            vec![effect, effect2],
            vec![
                pan_admission_lane(0xf011, "track_pan", 1, &[-1.0, 1.0]),
                pan_admission_lane(0xf012, "track_fader", 1, &[]),
                makeup,
                makeup2,
            ],
        ),
        pan_admission_track(
            2,
            TrackKind::Audio,
            vec![],
            vec![pan_admission_lane(0xf013, "track_pan", 2, &[])],
        ),
    ]);
    assert!(pan_compile(&project).unwrap().track_pan_contract_for_test());
    assert!(
        EngineService::new_with_semantic_track_pan_profile(
            CommandBus::new(project),
            PlaybackMedia::default(),
            16
        )
        .is_ok()
    );
}

fn pan_admission_makeup_lane(
    id: u128,
    instance: u128,
    slot: &str,
    backend: &str,
    plugin: &str,
    param: &str,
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
            "stable_slot_id": slot, "plugin_id": {"backend": backend, "id": plugin}, "param_id": param},
        "timebase": "absolute_sample", "state": {"state": "active"}, "points": points
    }))
    .unwrap()
}

fn pan_admission_compressor() -> EffectInstance {
    EffectInstance::new(
        InstanceId::from_uuid(uuid::Uuid::from_u128(0xf010)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.comp".into(),
        },
        "comp",
        0,
    )
}

fn pan_admission_assert_makeup_rejected(project: Project, case: &str) {
    assert!(
        matches!(
            pan_compile(&project),
            Err(GraphCompileError::UnsupportedProfile {
                feature: "active automation",
                ..
            })
        ),
        "compiler accepted {case} or returned another error"
    );
    assert!(
        matches!(
            GraphCompiler::new()
                .with_semantic_compressor_makeup_profile()
                .compile(&project, &PlaybackMedia::default(), 0),
            Err(GraphCompileError::UnsupportedProfile {
                feature: "active automation",
                ..
            })
        ),
        "old makeup profile accepted {case} or returned another error"
    );
    assert!(
        matches!(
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
        ),
        "service accepted {case} or returned another error"
    );
}

#[test]
fn pan_admission_rejects_malformed_makeup_metadata_and_foreign_instances() {
    let valid = pan_admission_project(vec![pan_admission_track(
        1,
        TrackKind::Audio,
        vec![pan_admission_compressor()],
        vec![pan_admission_makeup_lane(
            10,
            0xf010,
            "comp",
            "built_in",
            "float.comp",
            "makeup_gain_db",
            &[0.0],
        )],
    )]);
    assert!(pan_compile(&valid).is_ok());
    assert!(
        EngineService::new_with_semantic_track_pan_profile(
            CommandBus::new(valid),
            PlaybackMedia::default(),
            16
        )
        .is_ok()
    );

    // JSON represents persisted constructor input; public point edits resolve metadata and reuse lanes.
    for (case, instance, slot, backend, plugin, param) in [
        (
            "slot",
            0xf010,
            "wrong",
            "built_in",
            "float.comp",
            "makeup_gain_db",
        ),
        (
            "backend",
            0xf010,
            "comp",
            "clap",
            "float.comp",
            "makeup_gain_db",
        ),
        (
            "plugin name",
            0xf010,
            "comp",
            "built_in",
            "float.other",
            "makeup_gain_db",
        ),
        (
            "parameter",
            0xf010,
            "comp",
            "built_in",
            "float.comp",
            "threshold_db",
        ),
        (
            "missing instance",
            0xf011,
            "comp",
            "built_in",
            "float.comp",
            "makeup_gain_db",
        ),
    ] {
        let project = pan_admission_project(vec![pan_admission_track(
            1,
            TrackKind::Audio,
            vec![pan_admission_compressor()],
            vec![pan_admission_makeup_lane(
                10,
                instance,
                slot,
                backend,
                plugin,
                param,
                &[0.0],
            )],
        )]);
        pan_admission_assert_makeup_rejected(project, case);
    }
    let foreign = pan_admission_project(vec![
        pan_admission_track(
            1,
            TrackKind::Audio,
            vec![pan_admission_compressor()],
            vec![],
        ),
        pan_admission_track(
            2,
            TrackKind::Audio,
            vec![],
            vec![pan_admission_makeup_lane(
                10,
                0xf010,
                "comp",
                "built_in",
                "float.comp",
                "makeup_gain_db",
                &[],
            )],
        ),
    ]);
    pan_admission_assert_makeup_rejected(foreign, "foreign track owner");
}

#[test]
fn pan_admission_rejects_duplicate_resolved_makeup_targets() {
    for (case, first, second) in [
        ("nonempty lanes", &[0.0][..], &[1.0][..]),
        ("empty lanes", &[][..], &[][..]),
        ("empty and nonempty lanes", &[][..], &[1.0][..]),
    ] {
        let first_lane = pan_admission_makeup_lane(
            10,
            0xf010,
            "comp",
            "built_in",
            "float.comp",
            "makeup_gain_db",
            first,
        );
        // Empty lanes can use different timebases while resolving to the same target.
        let first_lane = if first.is_empty() {
            let mut json = serde_json::to_value(first_lane).unwrap();
            json["timebase"] = serde_json::json!("musical");
            serde_json::from_value(json).unwrap()
        } else {
            first_lane
        };
        let project = pan_admission_project(vec![pan_admission_track(
            1,
            TrackKind::Audio,
            vec![pan_admission_compressor()],
            vec![
                first_lane,
                pan_admission_makeup_lane(
                    11,
                    0xf010,
                    "comp",
                    "built_in",
                    "float.comp",
                    "makeup_gain_db",
                    second,
                ),
            ],
        )]);
        pan_admission_assert_makeup_rejected(project, case);
    }
}

#[test]
fn pan_admission_rejects_duplicate_empty_and_invalid_domain() {
    let duplicate = pan_admission_project(vec![pan_admission_track(
        1,
        TrackKind::Audio,
        vec![],
        vec![
            pan_admission_lane(10, "track_pan", 1, &[]),
            pan_admission_lane(11, "track_pan", 1, &[]),
        ],
    )]);
    assert!(matches!(
        pan_compile(&duplicate),
        Err(GraphCompileError::UnsupportedProfile {
            feature: "active automation",
            ..
        })
    ));
    let duplicate_fader = pan_admission_project(vec![pan_admission_track(
        1,
        TrackKind::Audio,
        vec![],
        vec![
            pan_admission_lane(12, "track_fader", 1, &[]),
            pan_admission_lane(13, "track_fader", 1, &[]),
        ],
    )]);
    assert!(matches!(
        pan_compile(&duplicate_fader),
        Err(GraphCompileError::UnsupportedProfile {
            feature: "active automation",
            ..
        })
    ));
    for value in [-1.001, 1.001] {
        let project = pan_admission_project(vec![pan_admission_track(
            1,
            TrackKind::Audio,
            vec![],
            vec![pan_admission_lane(10, "track_pan", 1, &[value])],
        )]);
        assert!(matches!(
            pan_compile(&project),
            Err(GraphCompileError::UnsupportedProfile {
                feature: "active automation",
                ..
            })
        ));
    }
    // Core exposes point values as f64, but lane point mutation is crate-private and JSON cannot represent nonfinite numbers.
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(float_core::Pan::new(value).is_err());
    }
}

#[test]
fn pan_admission_rejects_foreign_owner_bus_master_and_old_profiles() {
    for (owner, kind, target) in [
        (1, TrackKind::Audio, 2),
        (1, TrackKind::Bus, 1),
        (0xf001, TrackKind::Master, 0xf001),
    ] {
        let project = pan_admission_project(vec![pan_admission_track(
            owner,
            kind,
            vec![],
            vec![pan_admission_lane(10, "track_pan", target, &[])],
        )]);
        assert!(matches!(
            pan_compile(&project),
            Err(GraphCompileError::UnsupportedProfile {
                feature: "active automation",
                ..
            })
        ));
    }
    for (owner, kind) in [(1, TrackKind::Bus), (0xf001, TrackKind::Master)] {
        let project = pan_admission_project(vec![pan_admission_track(
            owner,
            kind,
            vec![],
            vec![pan_admission_lane(10, "track_fader", owner, &[])],
        )]);
        assert!(matches!(
            pan_compile(&project),
            Err(GraphCompileError::UnsupportedProfile {
                feature: "active automation",
                ..
            })
        ));
    }
    let project = pan_admission_project(vec![pan_admission_track(
        1,
        TrackKind::Audio,
        vec![],
        vec![pan_admission_lane(10, "track_pan", 1, &[])],
    )]);
    for compiler in [
        GraphCompiler::new().with_strict_supported_profile(),
        GraphCompiler::new().with_semantic_track_fader_profile(),
        GraphCompiler::new().with_semantic_multi_track_fader_profile(),
        GraphCompiler::new().with_semantic_compressor_makeup_profile(),
    ] {
        assert!(matches!(
            compiler.compile(&project, &PlaybackMedia::default(), 0),
            Err(GraphCompileError::UnsupportedProfile {
                feature: "active automation",
                ..
            })
        ));
    }
    assert!(
        GraphCompiler::new()
            .compile(&project, &PlaybackMedia::default(), 0)
            .is_ok()
    );
}

#[test]
fn pan_composition_rebuild_and_irregular_callback_match_independent_oracle() {
    const FRAMES: usize = 8192;
    const LAG: usize = 96;
    let mut tracks = Vec::new();
    let mut assets = Vec::new();
    let mut buffers = Vec::new();
    let mut sources = Vec::new();
    for t in 0..2_u128 {
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xe100 + t));
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xe110 + t));
        let comp_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0xe120 + t));
        let mut limiter = EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(0xe130 + t)),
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
        let pan_points = if t == 0 {
            serde_json::json!([
                {"at":{"type":"absolute","start":0},"value":-1.0,"curve":{"curve":"linear"}},
                {"at":{"type":"absolute","start":400},"value":1.0,"curve":{"curve":"hold"}}
            ])
        } else {
            serde_json::json!([
                {"at":{"type":"absolute","start":0},"value":0.75,"curve":{"curve":"hold"}},
                {"at":{"type":"absolute","start":200},"value":-0.5,"curve":{"curve":"hold"}}
            ])
        };
        let lane = |id, target, points| -> AutomationLane {
            serde_json::from_value(serde_json::json!({
                "id": uuid::Uuid::from_u128(id), "target": target,
                "timebase":"absolute_sample", "state":{"state":"active"}, "points":points
            }))
            .unwrap()
        };
        let pan = lane(
            0xe140 + t,
            serde_json::json!({"kind":"track_pan","track":track_id}),
            pan_points,
        );
        let fader = lane(
            0xe150 + t,
            serde_json::json!({"kind":"track_fader","track":track_id}),
            serde_json::json!([
                {"at":{"type":"absolute","start":0},"value": if t == 0 { -6.0 } else { -3.0 },"curve":{"curve":"hold"}},
                {"at":{"type":"absolute","start":200},"value": if t == 0 { -2.0 } else { -9.0 },"curve":{"curve":"hold"}}
            ]),
        );
        let makeup = lane(
            0xe160 + t,
            serde_json::json!({"kind":"plugin", "instance_id":comp_id,
            "stable_slot_id":"comp", "plugin_id":{"backend":"built_in","id":"float.comp"}, "param_id":"makeup_gain_db"}),
            serde_json::json!([
                {"at":{"type":"absolute","start":0},"value": if t == 0 { 3.0 } else { 1.0 },"curve":{"curve":"hold"}},
                {"at":{"type":"absolute","start":200},"value": if t == 0 { 6.0 } else { -2.0 },"curve":{"curve":"hold"}}
            ]),
        );
        let clip = Clip::new(
            ClipId::from_uuid(uuid::Uuid::from_u128(0xe170 + t)),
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
        tracks.push(Track::from_parts(
            track_id,
            TrackKind::Audio,
            "composition",
            vec![clip],
            vec![limiter, comp],
            vec![pan, fader, makeup],
            TrackMixState::default(),
        ));
        assets.push(MediaAsset::new(
            media_id,
            None,
            format!("media/proxy/composition{t}.wav"),
            "composition",
            MediaStorageMode::ProxyOnlyRecovered,
        ));
        let source: Vec<f32> = (0..FRAMES)
            .flat_map(|n| {
                let t = t as usize;
                [
                    ((n * (17 + t * 4) % 71) as f32 - 35.0) * 0.0002,
                    ((n * (29 + t * 2) % 83) as f32 - 41.0) * 0.00015,
                ]
            })
            .collect();
        buffers.push((
            media_id,
            MediaBuffer::new(Arc::<[f32]>::from(source.clone()), 2, 48_000).unwrap(),
        ));
        sources.push(source);
    }
    let master = TrackId::from_uuid(uuid::Uuid::from_u128(0xe180));
    tracks.push(pan_admission_track(
        0xe180,
        TrackKind::Master,
        vec![],
        vec![],
    ));
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(uuid::Uuid::from_u128(0xe181)),
        48_000,
        TempoMap::constant(48_000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let project = Project::new(
        meta,
        tracks,
        MixerState::with_sends(Some(master), vec![]),
        assets,
    )
    .unwrap();
    let mut service = EngineService::new_with_semantic_track_pan_profile(
        CommandBus::new(project),
        PlaybackMedia::from_iter(buffers),
        16,
    )
    .unwrap();

    let oracle = |render_time: bool| {
        let mut result = vec![0.0_f32; FRAMES * 2];
        for n in LAG..FRAMES {
            let content = n - LAG;
            let at = if render_time { n } else { content };
            for (t, source) in sources.iter().enumerate() {
                let pan = if t == 0 {
                    (-1.0 + at.min(400) as f32 / 200.0).min(1.0)
                } else if at < 200 {
                    0.75
                } else {
                    -0.5
                };
                let fader_db = if t == 0 {
                    if at < 200 { -6.0 } else { -2.0 }
                } else if at < 200 {
                    -3.0
                } else {
                    -9.0
                };
                let makeup_db = if t == 0 {
                    if at < 200 { 3.0 } else { 6.0 }
                } else if at < 200 {
                    1.0
                } else {
                    -2.0
                };
                let fader = 10.0_f64.powf(fader_db / 20.0) as f32;
                let makeup = 10.0_f64.powf(makeup_db / 20.0) as f32;
                result[n * 2] += source[content * 2] * makeup * fader * (1.0 - pan.max(0.0));
                result[n * 2 + 1] +=
                    source[content * 2 + 1] * makeup * fader * (1.0 + pan.min(0.0));
            }
        }
        result
    };
    let expected = oracle(false);
    let wrong = oracle(true);
    assert!(
        (200..296).any(|n| (0..2).any(|c| (expected[n * 2 + c] - wrong[n * 2 + c]).abs() > 1e-6))
    );
    // At the ramp center, linear balance retains the full left channel.
    let center_left =
        sources[0][200 * 2] * 10.0_f64.powf(6.0 / 20.0) as f32 * 10.0_f64.powf(-2.0 / 20.0) as f32;
    let equal_power_center_left = center_left * std::f32::consts::FRAC_1_SQRT_2;
    assert!((center_left - equal_power_center_left).abs() > 1e-6);
    assert!((expected[296 * 2] - wrong[296 * 2]).abs() > 1e-6);
    let offline = service.render_current(0, FRAMES as u64).unwrap().samples;
    let initial = service.runtime.published_graph_for_test();
    assert!(initial.track_pan_contract_for_test());
    {
        let cache = service.offline_graph.lock().unwrap();
        let graph = &cache.as_ref().unwrap().graph;
        assert!(graph.track_pan_contract_for_test());
        assert!(graph.semantic_model_eq_for_test(&initial));
        assert_eq!(
            graph.latency_plan_bytes_for_test(),
            initial.latency_plan_bytes_for_test()
        );
        assert_eq!(graph.render_audit().endpoint_lag_frames, Some(LAG as u64));
    }
    let block = service.compiler.max_block_frames() / 2;
    assert!(block > 0 && block != service.compiler.max_block_frames());
    assert!(service.set_plugin_block_frames(block).unwrap());
    let published = service.runtime.published_graph_for_test();
    assert!(published.track_pan_contract_for_test());
    assert!(published.generation() > initial.generation());
    assert!(!std::ptr::eq(&*initial, &*published));
    let rebuilt = service.render_current(0, FRAMES as u64).unwrap().samples;
    {
        let cache = service.offline_graph.lock().unwrap();
        let graph = &cache.as_ref().unwrap().graph;
        assert!(graph.track_pan_contract_for_test());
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
    let active = rt.active_graph_for_test().unwrap();
    assert!(active.track_pan_contract_for_test());
    assert!(std::ptr::eq(active, &*published));
    assert_eq!(
        active.latency_plan_bytes_for_test(),
        published.latency_plan_bytes_for_test()
    );
    assert_eq!(active.render_audit().endpoint_lag_frames, Some(LAG as u64));
    for (label, samples) in [
        ("offline", &offline),
        ("rebuilt", &rebuilt),
        ("callback", &callback),
    ] {
        assert_eq!(samples.len(), expected.len(), "{label} sample count");
        for (i, (actual, expected)) in samples.iter().zip(&expected).enumerate() {
            assert!(
                (actual - expected).abs() <= 1e-6,
                "{label} sample {i}: expected {expected}, got {actual}"
            );
        }
    }
}
