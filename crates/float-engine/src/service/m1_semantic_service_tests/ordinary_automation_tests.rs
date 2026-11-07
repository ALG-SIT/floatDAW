use super::ordinary_editing_tests::{context, policy};
use super::*;

fn process(service: &EngineService, rt: &mut crate::RtProcessor) -> Vec<f32> {
    service.transport().seek(0);
    service.transport().play();
    let mut output = vec![0.0; 2048];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
    assert_eq!(assert_no_alloc::violation_count(), 0);
    output
}

fn touch_end(kind: u8) {
    let (project, media, track, source) = track_fader_fixture();
    let mut bus = CommandBus::new(project);
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xef11));
    let target_name = match kind {
        0 => format!("track:{}:fader", track.as_uuid()),
        1 => format!("track:{}:pan", track.as_uuid()),
        _ => format!("{}:makeup_gain_db", instance.as_uuid()),
    };
    if kind == 2 {
        bus.apply_batch(
            Batch::new(
                "Compressor",
                vec![
                    Command::InsertEffect(float_core::InsertEffect {
                        track,
                        instance,
                        plugin_id: "builtin:float.comp".into(),
                        at: 0,
                    }),
                    Command::SetEffectParam(float_core::SetEffectParam {
                        instance,
                        param_id: "threshold_db".into(),
                        value: 0.0,
                    }),
                ],
            ),
            context(),
        )
        .unwrap();
    }
    if kind != 0 {
        bus.apply_batch(
            Batch::new(
                "Automation",
                vec![Command::AddAutomationPoint(
                    float_core::AddAutomationPoint {
                        target: target_name,
                        at: ClipPlacement::Absolute {
                            start: SampleTime::ZERO,
                        },
                        value: 0.0,
                        curve: None,
                    },
                )],
            ),
            context(),
        )
        .unwrap();
    }
    let project = bus.project().clone();
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        media,
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    let target = service.project().tracks()[0]
        .automation()
        .iter()
        .find(|lane| match kind {
            0 => matches!(lane.target(), AutomationTarget::TrackFader { .. }),
            1 => matches!(lane.target(), AutomationTarget::TrackPan { .. }),
            _ => matches!(lane.target(), AutomationTarget::Plugin { .. }),
        })
        .unwrap()
        .target()
        .clone();
    let recording = service.transport().begin_recording().unwrap();
    assert!(service.transport().is_recording());
    let committed =
        float_persist::serialize_project_json(service.project(), service.bus.revision(), "touch")
            .unwrap();
    let mut rt = service.take_rt_processor().unwrap();
    let baseline = process(&service, &mut rt);
    let graph = service.runtime.published_graph_for_test();
    let metadata = graph.semantic_bytes_for_test();
    let manual = if kind == 1 { 1.0 } else { -6.0 };
    assert!(
        service
            .preview_automation_value(target.clone(), manual, false)
            .unwrap()
    );
    let touched = process(&service, &mut rt);
    assert_eq!(graph.automation_write_state_for_test(&target), Some(1));
    assert!(
        baseline
            .iter()
            .zip(&touched)
            .any(|(a, b)| (a - b).abs() > 1e-6)
    );
    if kind == 0 {
        // The dry B route is unity; A and its bus route carry the manual fader.
        let gain = 10.0_f64.powf(-6.0 / 20.0) as f32;
        for frame in 448..1024 {
            for ch in 0..2 {
                let expected = source[(frame - 448) * 2 + ch] * (1.0 + 2.0 * gain);
                assert!((touched[frame * 2 + ch] - expected).abs() < 1e-6);
            }
        }
    }
    assert!(
        service
            .preview_automation_value(target.clone(), manual, true)
            .unwrap()
    );
    let ended = process(&service, &mut rt);
    assert_eq!(graph.automation_write_state_for_test(&target), Some(0));
    assert!(
        baseline[896..]
            .iter()
            .zip(&ended[896..])
            .all(|(a, b)| (a - b).abs() < 1e-6),
        "TouchEnd must resume the content-time program, not the manual value"
    );
    assert_eq!(metadata, graph.semantic_bytes_for_test());
    assert_eq!(
        committed,
        float_persist::serialize_project_json(service.project(), service.bus.revision(), "touch")
            .unwrap()
    );
    assert!(service.bus.history().is_empty());
    assert_eq!(graph.static_rebuild_required_event_count(), 0);
    assert!(
        service.transport().is_recording(),
        "touch/end must not end recording"
    );
    drop(recording);
    assert!(!service.transport().is_recording());
    // Program transitions at 37 and 149 content frames must remain delayed 448
    // output frames; the existing independent waveform oracle checks this too.
    if kind == 0 {
        for frame in 448..1024 {
            let content = frame - 448;
            let db = if content < 37 {
                0.0
            } else if content < 149 {
                0.5
            } else {
                1.0
            };
            let gain = 10.0_f64.powf(db / 20.0) as f32;
            assert!((ended[frame * 2] - source[content * 2] * (1.0 + 2.0 * gain)).abs() < 1e-6);
        }
    }
}

#[test]
fn ordinary_fader_touch_end_restores_content_time_automation() {
    touch_end(0);
}
#[test]
fn ordinary_pan_touch_end_restores_automation() {
    touch_end(1);
}
#[test]
fn ordinary_compressor_touch_end_restores_automation() {
    touch_end(2);
}

#[test]
fn ordinary_unsafe_preview_and_invalid_latency_edit_are_atomic_denials() {
    let (project, media, track, _, _) = production_fixture(false);
    let dir = tempfile::tempdir().unwrap();
    let mut service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        media,
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    let revision = service.bus.revision();
    let before =
        float_persist::serialize_project_json(service.project(), revision, "denial").unwrap();
    let graph = service.runtime.published_graph_for_test();
    let metadata = graph.semantic_bytes_for_test();
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xb006));
    let slots = service.event_sender().available_slots();
    assert!(!service.preview_effect_parameter(instance, "lookahead_ms", 0.0));
    assert!(!service.preview_effect_parameter(instance, "ceiling_db", 100.0));
    assert!(!service.preview_effect_parameter(instance, "ceiling_db", f64::NAN));
    assert!(!service.preview_effect_parameter(instance, "not-a-parameter", 0.0));
    assert!(!service.preview_track_param(track, &TrackParam::Volume(Db::new(6.001).unwrap())));
    assert!(!service.preview_track_param(track, &TrackParam::Mute(true)));
    assert!(
        !service
            .preview_automation_value(AutomationTarget::TrackFader { track }, -6.0, false)
            .unwrap()
    );
    assert_eq!(service.event_sender().available_slots(), slots);
    // Maximum valid catalog value exceeds the semantic delay budget at 48 kHz
    // only if a long enough chain is requested. Invalid catalog values are
    // rejected by CommandBus before any runtime/state/history publication.
    assert!(
        service
            .apply_batch(
                Batch::new(
                    "invalid latency profile",
                    vec![Command::SetEffectParam(float_core::SetEffectParam {
                        instance,
                        param_id: "lookahead_ms".into(),
                        value: 100_000.0
                    })]
                ),
                context()
            )
            .is_err()
    );
    assert_eq!(service.bus.revision(), revision);
    assert!(service.bus.history().is_empty());
    assert_eq!(
        before,
        float_persist::serialize_project_json(service.project(), revision, "denial").unwrap()
    );
    assert_eq!(metadata, graph.semantic_bytes_for_test());
    // Valid catalog value, but latency automation is outside Music's prepared
    // profile. The whole mixed edit must fail, including its safe gain edit.
    assert!(
        service
            .apply_batch(
                Batch::new(
                    "unsupported latency automation",
                    vec![
                        Command::SetTrackParam(float_core::SetTrackParam {
                            track,
                            value: TrackParam::Volume(Db::new(-6.0).unwrap())
                        }),
                        Command::AddAutomationPoint(float_core::AddAutomationPoint {
                            target: format!("{}:lookahead_ms", instance.as_uuid()),
                            at: ClipPlacement::Absolute {
                                start: SampleTime::ZERO
                            },
                            value: 0.0,
                            curve: None,
                        }),
                    ]
                ),
                context()
            )
            .is_err()
    );
    assert_eq!(service.bus.revision(), revision);
    assert!(service.bus.history().is_empty());
    assert_eq!(
        before,
        float_persist::serialize_project_json(service.project(), revision, "denial").unwrap()
    );
    assert_eq!(metadata, graph.semantic_bytes_for_test());
    assert!(graph.semantic_contract_for_test());
    assert!(service.undo(&policy(), true).is_err());
}
