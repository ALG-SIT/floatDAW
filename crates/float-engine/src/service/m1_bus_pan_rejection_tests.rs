//! Public refusal paths preserve the live bus-pan-profile graph and callback.

use super::*;
use float_core::{
    AudioClipContent, AutomationLane, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
    ClipPlacement, Db, EffectInstance, MediaAsset, MediaId, MediaStorageMode, MixerState,
    PluginBackendKind, PluginId, ProjectId, ProjectMeta, SampleTime, StretchMode, TempoMap,
    TimeSignature, Track, TrackKind, TrackMixState,
};
use float_media::MediaBuffer;

const FRAMES: usize = 8192;
const BLOCK: usize = 128;

fn id(n: u128) -> uuid::Uuid {
    uuid::Uuid::from_u128(n)
}

fn fixture() -> (
    Project,
    PlaybackMedia,
    Vec<f32>,
    TrackId,
    TrackId,
    InstanceId,
    InstanceId,
    InstanceId,
) {
    let media_id = MediaId::from_uuid(id(0xe001));
    let track = TrackId::from_uuid(id(0xe002));
    let bus = TrackId::from_uuid(id(0xe003));
    let master = TrackId::from_uuid(id(0xe004));
    let limiter_id = InstanceId::from_uuid(id(0xe005));
    let comp_id = InstanceId::from_uuid(id(0xe006));
    let unrelated = TrackId::from_uuid(id(0xe014));
    let comp_b_id = InstanceId::from_uuid(id(0xe012));
    let mut limiter = EffectInstance::new(
        limiter_id,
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
        "compressor",
        1,
    );
    comp.set_param("threshold_db".into(), 0.0);
    comp.set_param("ratio".into(), 1.0);
    let mut comp_b = EffectInstance::new(
        comp_b_id,
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.comp".into(),
        },
        "compressor-b",
        0,
    );
    comp_b.set_param("threshold_db".into(), 0.0);
    comp_b.set_param("ratio".into(), 1.0);
    let lane: AutomationLane = serde_json::from_value(serde_json::json!({
        "id": id(0xe007),
        "target": {"kind":"plugin", "instance_id":comp_id, "stable_slot_id":"compressor", "plugin_id":{"backend":"built_in", "id":"float.comp"}, "param_id":"makeup_gain_db"},
        "timebase":"absolute_sample", "state":{"state":"active"},
        "points":[{"at":{"type":"absolute", "start":0}, "value":0.1, "curve":{"curve":"hold"}}, {"at":{"type":"absolute", "start":200}, "value":6.0, "curve":{"curve":"hold"}}]
    })).unwrap();
    let lane_b: AutomationLane = serde_json::from_value(serde_json::json!({
        "id": id(0xe013),
        "target": {"kind":"plugin", "instance_id":comp_b_id, "stable_slot_id":"compressor-b", "plugin_id":{"backend":"built_in", "id":"float.comp"}, "param_id":"makeup_gain_db"},
        "timebase":"absolute_sample", "state":{"state":"active"},
        "points":[{"at":{"type":"absolute", "start":0}, "value":-1.0, "curve":{"curve":"hold"}}, {"at":{"type":"absolute", "start":377}, "value":3.0, "curve":{"curve":"hold"}}]
    })).unwrap();
    let clip = Clip::new(
        ClipId::from_uuid(id(0xe008)),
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
    let clip_u = Clip::new(
        ClipId::from_uuid(id(0xe015)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(FRAMES as i64).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media_id, SampleTime::ZERO, FRAMES as i64, StretchMode::None)
                .unwrap(),
        ),
        ClipFades::default(),
        Db::new(-6.0).unwrap(),
    )
    .unwrap();
    let bus_lane: AutomationLane = serde_json::from_value(serde_json::json!({
        "id": id(0xe016), "target": {"kind":"track_fader", "track":bus},
        "timebase":"absolute_sample", "state":{"state":"active"},
        "points":[{"at":{"type":"absolute", "start":0}, "value":-6.0, "curve":{"curve":"hold"}}, {"at":{"type":"absolute", "start":200}, "value":-3.0, "curve":{"curve":"hold"}}, {"at":{"type":"absolute", "start":1100}, "value":0.0, "curve":{"curve":"hold"}}]
    })).unwrap();
    let bus_pan_lane: AutomationLane = serde_json::from_value(serde_json::json!({
        "id": id(0xe017), "target": {"kind":"track_pan", "track":bus},
        "timebase":"absolute_sample", "state":{"state":"active"},
        "points":[{"at":{"type":"absolute", "start":0}, "value":-0.5, "curve":{"curve":"hold"}}, {"at":{"type":"absolute", "start":1100}, "value":0.25, "curve":{"curve":"hold"}}]
    })).unwrap();
    let audio = Track::from_parts(
        track,
        TrackKind::Audio,
        "audio",
        vec![clip],
        vec![limiter, comp],
        vec![lane],
        TrackMixState::default(),
    );
    let empty = |id, kind, name| {
        Track::from_parts(
            id,
            kind,
            name,
            vec![],
            vec![],
            vec![],
            TrackMixState::default(),
        )
    };
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(id(0xe009)),
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![
            audio,
            Track::from_parts(
                unrelated,
                TrackKind::Audio,
                "unrelated",
                vec![clip_u],
                vec![comp_b],
                vec![lane_b],
                TrackMixState::default(),
            ),
            Track::from_parts(
                bus,
                TrackKind::Bus,
                "bus",
                vec![],
                vec![],
                vec![bus_lane, bus_pan_lane],
                TrackMixState::default(),
            ),
            empty(master, TrackKind::Master, "master"),
        ],
        MixerState::with_sends(
            Some(master),
            vec![float_core::SendRoute {
                source: track,
                destination: bus,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            }],
        ),
        vec![MediaAsset::new(
            media_id,
            None,
            "media/proxy/refusal.wav",
            "refusal",
            MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap();
    let source: Vec<f32> = (0..FRAMES)
        .flat_map(|n| {
            [
                ((n * 17 % 71) as f32 + 1.0) * 0.0002,
                -((n * 29 % 83) as f32 + 1.0) * 0.00015,
            ]
        })
        .collect();
    let media = PlaybackMedia::from([(
        media_id,
        MediaBuffer::new(Arc::<[f32]>::from(source.clone()), 2, 48_000).unwrap(),
    )]);
    (
        project, media, source, track, bus, limiter_id, comp_id, comp_b_id,
    )
}

fn expected_sample(source: &[f32], frame: usize, channel: usize) -> f32 {
    if frame < 96 {
        0.0
    } else {
        let content = frame - 96;
        let db_a = if content < 200 { 0.1 } else { 6.0 };
        let db_b = if content < 377 { -1.0 } else { 3.0 };
        let a = source[content * 2 + channel] * 10.0_f64.powf(db_a / 20.0) as f32;
        let u = source[content * 2 + channel]
            * 10.0_f64.powf(-6.0 / 20.0) as f32
            * 10.0_f64.powf(db_b / 20.0) as f32;
        let bus_db = if content < 200 {
            -6.0
        } else if content < 1100 {
            -3.0
        } else {
            0.0
        };
        let pan = if content < 1100 { -0.5_f32 } else { 0.25_f32 };
        let balance = if channel == 0 {
            1.0 - pan.max(0.0)
        } else {
            1.0 + pan.min(0.0)
        };
        a + u + a * 10.0_f64.powf(bus_db / 20.0) as f32 * balance
    }
}

fn check_audio(rt: &mut crate::RtProcessor, source: &[f32], start: usize) {
    check_audio_with_loop_fade(rt, source, start, None);
}

fn check_audio_with_loop_fade(
    rt: &mut crate::RtProcessor,
    source: &[f32],
    start: usize,
    loop_fade: Option<(usize, u32)>,
) {
    assert!(start + BLOCK <= FRAMES);
    assert_eq!(source.len(), FRAMES * 2);
    let mut actual = vec![0.0; BLOCK * 2];
    rt.process(&mut actual);
    let expected: Vec<f32> = (start..start + BLOCK)
        .flat_map(|frame| (0..2).map(move |channel| expected_sample(source, frame, channel)))
        .collect();
    assert_eq!(actual.len(), BLOCK * 2);
    assert_eq!(expected.len(), BLOCK * 2);
    for (i, (&actual, &expected)) in actual.iter().zip(&expected).enumerate() {
        // Loop playback fades out before the end even when this block does not wrap.
        let expected = if let Some((end, ramp)) = loop_fade {
            let remaining = end.saturating_sub(start + i / 2).min(ramp as usize);
            expected * (remaining as f32 / ramp as f32)
        } else {
            expected
        };
        assert!(
            (actual - expected).abs() <= 1.0e-6,
            "frame {} channel {}: {actual} != {expected}",
            start + i / 2,
            i % 2
        );
    }
}

#[test]
fn bus_pan_public_refusals_preserve_live_state_and_stereo() {
    let (base, media, source, track, bus, _limiter, comp, comp_b) = fixture();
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
    assert!(crate::graph::buffer_plan_minimum_for_test(count, default_frames).0 < budget);
    let mut tracks = base.tracks().to_vec();
    for n in tracks.len()..count {
        tracks.push(Track::from_parts(
            TrackId::from_uuid(id(0xf000_0000 + n as u128)),
            TrackKind::Audio,
            "filler",
            vec![],
            vec![],
            vec![],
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
    let mut command_bus = CommandBus::new(project);
    command_bus.register_effects([PluginId {
        backend: PluginBackendKind::Clap,
        id: "dev.floatdaw.self-eq".into(),
    }]);
    let mut service =
        EngineService::new_with_semantic_bus_pan_profile(command_bus, media, 16).unwrap();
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
            service_user_context(2, policy.clone()).with_confirmation(true),
        )
        .unwrap();
    service.undo(&policy, true).unwrap();
    assert!(service.bus.history_cursor() < service.bus.history().len());
    service.capture_touched_instances = Some(std::collections::HashSet::from([comp, comp_b]));
    service.render_current(0, 128).unwrap();
    let cached = {
        let guard = service.offline_graph.lock().unwrap();
        let entry = guard.as_ref().unwrap();
        assert!(entry.graph.bus_pan_contract_for_test());
        (
            &entry.graph as *const _,
            entry.graph.prepared_contract_identity_for_test(),
            entry.graph.semantic_bytes_for_test(),
            entry.graph.latency_plan_bytes_for_test(),
        )
    };
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    check_audio(&mut rt, &source, 0);
    let mut position = BLOCK;
    let published = service.runtime.published_graph_for_test();
    assert!(published.bus_pan_contract_for_test());
    assert!(std::ptr::eq(
        rt.active_graph_for_test().unwrap(),
        &*published
    ));
    let original_history = service.bus.shared_history();
    let at = ClipPlacement::Absolute {
        start: SampleTime::new(200).unwrap(),
    };
    let target = format!("track:{}:fader", bus.as_uuid());
    let existing = service
        .project()
        .tracks()
        .iter()
        .find(|t| t.id() == bus)
        .unwrap()
        .automation()[0]
        .points()[1];
    let add = |target: String, value| {
        Command::AddAutomationPoint(float_core::AddAutomationPoint {
            target,
            at,
            value,
            curve: Some(float_core::CurveShape::Hold),
        })
    };
    let update = |expected, value| {
        Command::UpdateAutomationPoint(float_core::UpdateAutomationPoint {
            target: target.clone(),
            point_index: 1,
            expected,
            at,
            value,
        })
    };
    macro_rules! snapshot {
        () => {{
            let offline_cache = {
                let guard = service.offline_graph.lock().unwrap();
                let entry = guard.as_ref().unwrap();
                assert!(entry.graph.bus_pan_contract_for_test());
                (
                    &entry.graph as *const _,
                    entry.graph.prepared_contract_identity_for_test(),
                    entry.graph.semantic_bytes_for_test(),
                    entry.graph.latency_plan_bytes_for_test(),
                )
            };
            #[cfg(feature = "test-builtin-state-observation")]
            let states = [comp, comp_b].map(|instance| {
                published
                    .builtin_compressor_state_words_for_test(instance)
                    .expect("live compressor")
            });
            (
                (
                    float_persist::serialize_project_json(
                        service.project(),
                        service.bus.revision(),
                        "test",
                    )
                    .unwrap(),
                    service.bus.revision(),
                    service.bus.history().to_vec(),
                    service.bus.history_cursor(),
                ),
                (
                    service.event_sender().available_slots(),
                    service.event_sender().is_empty(),
                    [comp, comp_b].map(|instance| service.event_sender().has_pending_for(instance)),
                    service.capture_touched_instances.clone(),
                    service.runtime.graph_generation(),
                    service.next_generation,
                    service.compiler.max_block_frames(),
                ),
                (
                    offline_cache,
                    published.prepared_contract_identity_for_test(),
                    rt.active_graph_for_test()
                        .unwrap()
                        .prepared_contract_identity_for_test(),
                    [comp, comp_b].map(|instance| {
                        published
                            .builtin_processor_identity_for_test(instance)
                            .expect("published compressor")
                    }),
                    [comp, comp_b].map(|instance| {
                        rt.active_graph_for_test()
                            .unwrap()
                            .builtin_processor_identity_for_test(instance)
                            .expect("active compressor")
                    }),
                    published.generation(),
                    published.semantic_bytes_for_test(),
                    published.latency_plan_bytes_for_test(),
                    rt.active_generation_for_test(),
                ),
                #[cfg(feature = "test-builtin-state-observation")]
                states,
            )
        }};
    }
    macro_rules! unchanged {
        ($before:expr) => {{
            assert_eq!(snapshot!(), $before);
            assert!(Arc::ptr_eq(
                &original_history,
                &service.bus.shared_history()
            ));
            let after = service.runtime.published_graph_for_test();
            assert!(std::ptr::eq(&*published, &*after));
            let active = rt.active_graph_for_test().unwrap();
            assert!(std::ptr::eq(active, &*after));
            assert!(active.bus_pan_contract_for_test());
            assert_eq!(
                active.semantic_bytes_for_test(),
                after.semantic_bytes_for_test()
            );
            assert_eq!(
                active.latency_plan_bytes_for_test(),
                after.latency_plan_bytes_for_test()
            );
            check_audio(&mut rt, &source, position);
            position += BLOCK;
        }};
    }
    assert!(service.event_sender().is_empty());
    assert!(!service.event_sender().has_pending_for(comp));
    assert!(!service.event_sender().has_pending_for(comp_b));
    assert_eq!(cached, snapshot!().2.0);
    #[cfg(feature = "test-builtin-state-observation")]
    {
        let a = published
            .builtin_compressor_state_words_for_test(comp)
            .unwrap();
        let b = published
            .builtin_compressor_state_words_for_test(comp_b)
            .unwrap();
        assert_ne!(a, b);
        assert!(f64::from_bits(a[6]) > 0.0);
        assert!(f64::from_bits(b[6]) > 0.0);
    }
    for value in [6.001, -90.001, f64::NAN] {
        let before = snapshot!();
        let result = service.apply_batch(
            Batch::new("invalid fader", vec![add(target.clone(), value)]),
            service_user_context(2, policy.clone()).with_confirmation(true),
        );
        if value.is_nan() {
            assert!(
                matches!(
                    result,
                    Err(EngineServiceError::Command(float_core::CommandError::Clip(
                        float_core::ClipModelError::NonFiniteValue {
                            field: "automation value",
                            ..
                        }
                    )))
                ),
                "{result:?}"
            );
        } else {
            assert!(
                matches!(result, Err(EngineServiceError::Command(float_core::CommandError::TrackGainOutOfRange { value: actual, .. })) if actual == value),
                "{result:?}"
            );
        }
        unchanged!(before);
    }
    let before = snapshot!();
    let result = service.apply_batch(
        Batch::new("invalid update", vec![update(existing, 6.001)]),
        service_user_context(2, policy.clone()).with_confirmation(true),
    );
    assert!(
        matches!(
            result,
            Err(EngineServiceError::Command(
                float_core::CommandError::TrackGainOutOfRange { .. }
            ))
        ),
        "{result:?}"
    );
    unchanged!(before);
    let stale = service.bus.revision().get() + 1;
    let before = snapshot!();
    let result = service.apply_batch_at_revision(
        Batch::new("stale", vec![add(target.clone(), -2.0)]),
        float_core::ProjectRevision::new(stale),
        service_user_context(2, policy.clone()).with_confirmation(true),
    );
    assert!(
        matches!(
            result,
            Err(EngineServiceError::Command(
                float_core::CommandError::StaleDraft { .. }
            ))
        ),
        "{result:?}"
    );
    unchanged!(before);
    let before = snapshot!();
    let result = service.undo_at_revision(stale, &policy, true);
    assert!(
        matches!(
            result,
            Err(EngineServiceError::Command(
                float_core::CommandError::StaleHistoryMove { .. }
            ))
        ),
        "{result:?}"
    );
    unchanged!(before);
    let before = snapshot!();
    let result = service.redo_at_revision(stale, &policy, true);
    assert!(
        matches!(
            result,
            Err(EngineServiceError::Command(
                float_core::CommandError::StaleHistoryMove { .. }
            ))
        ),
        "{result:?}"
    );
    unchanged!(before);
    for (bad, missing) in [
        ("track:not-a-uuid:fader".to_owned(), None),
        (
            format!("track:{}:fader", id(0xe098)),
            Some(TrackId::from_uuid(id(0xe098))),
        ),
    ] {
        let before = snapshot!();
        let result = service.apply_batch(
            Batch::new("bad target", vec![add(bad, -3.0)]),
            service_user_context(2, policy.clone()).with_confirmation(true),
        );
        if let Some(missing) = missing {
            assert!(
                matches!(result, Err(EngineServiceError::Command(float_core::CommandError::TrackNotFound(actual))) if actual == missing),
                "{result:?}"
            );
        } else {
            assert!(
                matches!(
                    result,
                    Err(EngineServiceError::Command(
                        float_core::CommandError::InvalidAutomationTarget
                    ))
                ),
                "{result:?}"
            );
        }
        unchanged!(before);
    }
    let before = snapshot!();
    let mut wrong = existing;
    wrong.value = -8.0;
    let result = service.apply_batch(
        Batch::new("conflict", vec![update(wrong, -2.0)]),
        service_user_context(2, policy.clone()).with_confirmation(true),
    );
    assert!(
        matches!(
            result,
            Err(EngineServiceError::Command(
                float_core::CommandError::AutomationPointConflict { point_index: 1 }
            ))
        ),
        "{result:?}"
    );
    unchanged!(before);
    for bad in [
        format!("track:{}:fader", id(0xe004)),
        format!("track:{}:pan", id(0xe004)),
    ] {
        let before = snapshot!();
        let result = service.apply_batch(
            Batch::new("unsupported lane", vec![add(bad, -0.2)]),
            service_user_context(2, policy.clone()).with_confirmation(true),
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
        unchanged!(before);
    }
    let point = |instance: InstanceId, parameter: &str, value| {
        Command::AddAutomationPoint(float_core::AddAutomationPoint {
            target: format!("{}:{parameter}", instance.as_uuid()),
            at,
            value,
            curve: Some(float_core::CurveShape::Hold),
        })
    };
    for (label, command, feature) in [
        (
            "unknown parameter",
            point(comp, "unknown", 1.0),
            "active automation",
        ),
        (
            "makeup below domain",
            point(comp, "makeup_gain_db", -12.001),
            "active automation",
        ),
        (
            "makeup above domain",
            point(comp, "makeup_gain_db", 24.001),
            "active automation",
        ),
        (
            "foreign processor",
            Command::InsertEffect(float_core::InsertEffect {
                track,
                instance: InstanceId::from_uuid(id(0xe010)),
                plugin_id: "clap:dev.floatdaw.self-eq".into(),
                at: 2,
            }),
            "foreign processor",
        ),
        (
            "bypassed processor",
            Command::SetEffectEnabled(float_core::SetEffectEnabled {
                instance: comp,
                enabled: false,
            }),
            "bypassed processor",
        ),
        (
            "MIDI track",
            Command::AddTrack(float_core::AddTrack {
                id: TrackId::from_uuid(id(0xe011)),
                kind: TrackKind::Midi,
                name: "midi".into(),
            }),
            "MIDI track",
        ),
        (
            "plugin port",
            Command::UpsertSend(float_core::UpsertSend {
                source: track,
                destination: bus,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: Some(float_core::PluginBusPort {
                    instance: comp,
                    bus: 0,
                }),
                destination_input: None,
            }),
            "plugin port route",
        ),
    ] {
        let before = snapshot!();
        let result = service.apply_batch(
            Batch::new(label, vec![command]),
            service_user_context(2, policy.clone()).with_confirmation(true),
        );
        assert!(
            matches!(&result, Err(EngineServiceError::Graph(GraphCompileError::UnsupportedProfile { feature: actual, .. })) if *actual == feature),
            "{label}: {result:?}"
        );
        unchanged!(before);
    }
    for value in [-1.001, 1.001] {
        let before = snapshot!();
        let result = service.apply_batch(
            Batch::new(
                "invalid pan",
                vec![add(format!("track:{}:pan", bus.as_uuid()), value)],
            ),
            service_user_context(2, policy.clone()).with_confirmation(true),
        );
        assert!(
            matches!(result, Err(EngineServiceError::Command(float_core::CommandError::Project(float_core::ProjectError::InvalidPan(actual)))) if actual == value),
            "{result:?}"
        );
        unchanged!(before);
    }
    let before = snapshot!();
    let result = service.set_plugin_block_frames(max_frames);
    assert!(
        matches!(result, Err(EngineServiceError::Graph(GraphCompileError::BufferBudgetExceeded { required_bytes, budget_bytes })) if required_bytes == required && budget_bytes == budget),
        "{result:?}"
    );
    unchanged!(before);
    let before = snapshot!();
    assert!(
        !service
            .preview_automation_value(AutomationTarget::TrackFader { track: bus }, 6.001, false)
            .unwrap()
    );
    unchanged!(before);
    let before = snapshot!();
    assert!(!service.preview_track_param(bus, &TrackParam::Volume(Db::new(6.001).unwrap())));
    unchanged!(before);
    let before = snapshot!();
    assert!(!service.preview_effect_parameter(comp, "makeup_gain_db", 6.0));
    unchanged!(before);
    for end in [false, true] {
        let before = snapshot!();
        let target = service.project().tracks()[0].automation()[0]
            .target()
            .clone();
        assert!(!service.preview_automation_value(target, 6.0, end).unwrap());
        unchanged!(before);
    }
    let before = snapshot!();
    let event = crate::BlockEvent {
        sample_offset: 0,
        event: crate::RtEvent::SetPluginParam {
            instance: comp,
            parameter: crate::RtPluginParameter::from_builtin_id("makeup_gain_db").unwrap(),
            value: 6.0,
            write: crate::AutomationWrite::Touch,
        },
    };
    assert_eq!(
        service.event_sender().send(0, event),
        Err(crate::EventQueueError::UnsupportedProfile)
    );
    unchanged!(before);
    let history = service.bus.history().to_vec();
    service.redo(&policy, true).unwrap();
    assert_eq!(service.bus.history(), history);
    assert!(Arc::ptr_eq(
        &original_history,
        &service.bus.shared_history()
    ));
    assert_eq!(service.project().tracks()[0].name(), "renamed");
    let redone = service.runtime.published_graph_for_test();
    assert!(redone.generation() > published.generation());
    assert!(!std::ptr::eq(&*redone, &*published));
    assert!(std::ptr::eq(
        rt.active_graph_for_test().unwrap(),
        &*published
    ));
    const TRANSITION: usize = 720;
    const STEADY: usize = 512;
    assert!(position + TRANSITION + STEADY <= FRAMES);
    let previous = [0, 1].map(|channel| expected_sample(&source, position - 1, channel));
    let mut actual = vec![0.0; (TRANSITION + STEADY) * 2];
    for block in actual.chunks_mut(BLOCK * 2) {
        rt.process(block);
    }
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*redone));
    for (i, &sample) in actual.iter().enumerate() {
        let frame = i / 2;
        let channel = i % 2;
        let current = expected_sample(&source, position + frame, channel);
        let expected = if frame < TRANSITION {
            previous[channel] + (current - previous[channel]) * frame as f32 / TRANSITION as f32
        } else {
            current
        };
        assert!(
            (sample - expected).abs() <= 1.0e-6,
            "redo frame {} channel {channel}: {sample} != {expected}",
            position + frame
        );
    }
    position += TRANSITION + STEADY;
    let edit_at = position + 100;
    let valid = Command::AddAutomationPoint(float_core::AddAutomationPoint {
        target: format!("track:{}:pan", bus.as_uuid()),
        at: ClipPlacement::Absolute {
            start: SampleTime::new(edit_at as i64).unwrap(),
        },
        value: 0.4,
        curve: Some(float_core::CurveShape::Hold),
    });
    let result = service.apply_batch(
        Batch::new("valid bus pan", vec![valid]),
        service_user_context(2, policy.clone()).with_confirmation(true),
    );
    assert!(result.is_ok(), "{result:?}");
    let edited = service.runtime.published_graph_for_test();
    assert!(edited.bus_pan_contract_for_test());
    assert!(edited.generation() > redone.generation());
    assert_ne!(edited.prepared_contract_identity_for_test(), 0);
    assert_eq!(
        edited.latency_plan_bytes_for_test(),
        redone.latency_plan_bytes_for_test()
    );
    assert!(std::ptr::eq(rt.active_graph_for_test().unwrap(), &*redone));
    // Render builds the independent offline cache for the edited project.
    service.render_current(0, 128).unwrap();
    {
        let guard = service.offline_graph.lock().unwrap();
        let offline = &guard.as_ref().unwrap().graph;
        assert!(offline.bus_pan_contract_for_test());
        assert_eq!(
            offline.latency_plan_bytes_for_test(),
            edited.latency_plan_bytes_for_test()
        );
    }
    assert!(position + TRANSITION + STEADY <= FRAMES);
    let previous = [0, 1].map(|channel| expected_sample(&source, position - 1, channel));
    let mut actual = vec![0.0; (TRANSITION + STEADY) * 2];
    for block in actual.chunks_mut(BLOCK * 2) {
        rt.process(block);
    }
    assert_eq!(actual.len(), (TRANSITION + STEADY) * 2);
    let active = rt.active_graph_for_test().unwrap();
    assert!(std::ptr::eq(active, &*edited));
    assert!(active.bus_pan_contract_for_test());
    assert_eq!(
        active.prepared_contract_identity_for_test(),
        edited.prepared_contract_identity_for_test()
    );
    assert_eq!(
        active.latency_plan_bytes_for_test(),
        edited.latency_plan_bytes_for_test()
    );
    for instance in [comp, comp_b] {
        assert_eq!(
            active.builtin_processor_identity_for_test(instance),
            edited.builtin_processor_identity_for_test(instance)
        );
        assert!(
            active
                .builtin_processor_identity_for_test(instance)
                .is_some()
        );
    }
    for (i, &sample) in actual.iter().enumerate() {
        let frame = i / 2;
        let channel = i % 2;
        let timeline = position + frame;
        let mut current = expected_sample(&source, timeline, channel);
        // The automation point is evaluated at content time, after 96 frames of PDC.
        if timeline >= edit_at + 96 && channel == 0 {
            let content = timeline - 96;
            let a = source[content * 2] * 10.0_f64.powf(6.0 / 20.0) as f32;
            current += a * (0.6 - 0.75);
        }
        let expected = if frame < TRANSITION {
            previous[channel] + (current - previous[channel]) * frame as f32 / TRANSITION as f32
        } else {
            current
        };
        assert!(
            (sample - expected).abs() <= 1.0e-6,
            "valid edit frame {timeline} channel {channel}: {sample} != {expected}"
        );
    }
}

#[test]
fn loop_only_edit_preserves_live_graph_and_continuous_stereo() {
    let (project, media, source, ..) = fixture();
    let mut service =
        EngineService::new_with_semantic_bus_pan_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    for start in (0..BLOCK * 4).step_by(BLOCK) {
        check_audio(&mut rt, &source, start);
    }
    let published = service.runtime.published_graph_for_test();
    let generation = service.runtime.graph_generation();
    let revision = service.bus.revision();
    service
        .apply_batch(
            Batch::new(
                "loop",
                vec![Command::SetLoopRegion(float_core::SetLoopRegion {
                    enabled: true,
                    start_sample: 0,
                    end_sample: 1000,
                })],
            ),
            service_user_context(2, policy).with_confirmation(true),
        )
        .unwrap();
    assert_ne!(service.bus.revision(), revision);
    assert_eq!(
        service.project().loop_region(),
        float_core::LoopRegion::new(true, 0, 1000).unwrap()
    );
    let transport = service.transport();
    assert!(transport.is_playing());
    assert!(transport.loop_enabled());
    assert_eq!((transport.loop_start(), transport.loop_end()), (0, 1000));
    assert_eq!(transport.position(), (BLOCK * 4) as u64);
    assert_eq!(service.runtime.graph_generation(), generation);
    assert!(std::ptr::eq(
        &*published,
        &*service.runtime.published_graph_for_test()
    ));
    let ramp = published.declick_ramp_samples();
    assert!(ramp > 0);
    check_audio_with_loop_fade(&mut rt, &source, BLOCK * 4, Some((1000, ramp)));
    assert_eq!(transport.position(), (BLOCK * 5) as u64);
    assert!(std::ptr::eq(
        rt.active_graph_for_test().unwrap(),
        &*published
    ));
}

#[test]
fn loop_enabled_then_rename_keeps_playback_running() {
    let (project, media, source, ..) = fixture();
    let track = project
        .tracks()
        .iter()
        .find(|t| t.kind() == float_core::TrackKind::Audio)
        .unwrap()
        .id();
    let original_name = project.track(track).unwrap().name().to_owned();
    let original_loop = project.loop_region();
    let mut service =
        EngineService::new_with_semantic_bus_pan_profile(CommandBus::new(project), media, 16)
            .unwrap();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    service
        .apply_batch(
            Batch::new(
                "loop",
                vec![Command::SetLoopRegion(float_core::SetLoopRegion {
                    enabled: true,
                    start_sample: 0,
                    end_sample: 1000,
                })],
            ),
            service_user_context(2, policy.clone()).with_confirmation(true),
        )
        .unwrap();
    service
        .apply_batch(
            Batch::new(
                "rename",
                vec![Command::RenameTrack(float_core::RenameTrack {
                    track,
                    name: "renamed".into(),
                })],
            ),
            service_user_context(3, policy.clone()).with_confirmation(true),
        )
        .unwrap();
    assert_eq!(
        service.project().loop_region(),
        float_core::LoopRegion::new(true, 0, 1000).unwrap()
    );
    let transport = service.transport();
    assert!(transport.is_playing());
    assert!(transport.loop_enabled());
    let ramp = service
        .runtime
        .published_graph_for_test()
        .declick_ramp_samples();
    check_audio_with_loop_fade(&mut rt, &source, 0, Some((1000, ramp)));
    assert_eq!(transport.position(), BLOCK as u64);
    let denied = CommandPolicy::for_level(PermissionLevel::ReadOnly, 64);
    let revision = service.bus.revision();
    let cursor = service.bus.history_cursor();
    assert!(service.undo(&denied, true).is_err());
    assert_eq!(service.bus.revision(), revision);
    assert_eq!(service.bus.history_cursor(), cursor);
    assert_eq!(service.project().track(track).unwrap().name(), "renamed");
    assert_eq!(
        service.project().loop_region(),
        float_core::LoopRegion::new(true, 0, 1000).unwrap()
    );
    service.undo(&policy, true).unwrap();
    assert_eq!(
        service.project().track(track).unwrap().name(),
        original_name
    );
    assert!(service.project().loop_region().enabled());
    service.redo(&policy, true).unwrap();
    assert_eq!(service.project().track(track).unwrap().name(), "renamed");
    service.undo(&policy, true).unwrap();
    service.undo(&policy, true).unwrap();
    assert_eq!(service.project().loop_region(), original_loop);
    assert_eq!(transport.loop_enabled(), original_loop.enabled());
    let revision = service.bus.revision();
    let cursor = service.bus.history_cursor();
    assert!(service.redo(&denied, true).is_err());
    assert_eq!(service.bus.revision(), revision);
    assert_eq!(service.bus.history_cursor(), cursor);
    assert_eq!(service.project().loop_region(), original_loop);
    assert_eq!(
        service.project().track(track).unwrap().name(),
        original_name
    );
    service.redo(&policy, true).unwrap();
    assert!(service.project().loop_region().enabled());
    assert!(transport.loop_enabled());
    service.redo(&policy, true).unwrap();
    assert_eq!(service.project().track(track).unwrap().name(), "renamed");
    assert!(service.project().loop_region().enabled());
}
