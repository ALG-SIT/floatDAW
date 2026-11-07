use super::ordinary_editing_tests::{context, policy};
use super::*;

#[test]
fn music_native_self_clap_audio_bus_master_prefix_pcm() {
    for location in [0, 2, 3] {
        let (base, _, _, _, _) = production_fixture(false);
        let (_, media, _, source) = track_fader_fixture();
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xfac0 + location as u128));
        let mut comp = EffectInstance::new(
            instance,
            PluginId {
                backend: PluginBackendKind::Clap,
                id: "dev.floatdaw.self-comp".into(),
            },
            "native comp",
            0,
        );
        comp.set_param("threshold_db".into(), 0.0);
        let tracks = base
            .tracks()
            .iter()
            .enumerate()
            .map(|(index, track)| {
                Track::from_parts(
                    track.id(),
                    track.kind(),
                    track.name(),
                    track.clips().to_vec(),
                    if index == location {
                        vec![comp.clone()]
                    } else {
                        track.chain().to_vec()
                    },
                    vec![],
                    TrackMixState::default(),
                )
            })
            .collect();
        let project = Project::new(
            base.meta().clone(),
            tracks,
            base.mixer().clone(),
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
                    "native comp lane",
                    points(&format!("{}:makeup_gain_db", instance.as_uuid()), false),
                ),
                context(),
            )
            .unwrap();
        let lag = match location {
            0 => 320,
            2 => 384,
            _ => 192,
        };
        let mut rt = service.take_rt_processor().unwrap();
        let actual = render(&service, &mut rt, 0);
        for frame in lag..1024 {
            let content = frame - lag;
            let db = if content < 37 {
                0.0
            } else if content < 149 {
                -6.0
            } else {
                -3.0
            };
            let gain = 10.0_f64.powf(db / 20.0) as f32;
            let multiplier = match location {
                0 => 1.0 + 2.0 * gain,
                2 => 2.0 + gain,
                _ => 3.0 * gain,
            };
            for ch in 0..2 {
                assert!(
                    (actual[frame * 2 + ch] - source[content * 2 + ch] * multiplier).abs() < 2e-6,
                    "native location {location} frame {frame}"
                );
            }
        }
        assert_eq!(rt.worker_rendered_track_count(), 0);
    }
}

#[test]
fn music_native_self_clap_midi_without_instrument_rejected() {
    let (base, media) = music_flow_project(false, true, false, false, false);
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xfad0));
    let mut comp = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Clap,
            id: "dev.floatdaw.self-comp".into(),
        },
        "native comp",
        0,
    );
    comp.set_param("threshold_db".into(), 0.0);
    let tracks = base
        .tracks()
        .iter()
        .map(|track| {
            Track::from_parts(
                track.id(),
                track.kind(),
                track.name(),
                track.clips().to_vec(),
                if track.kind() == TrackKind::Midi {
                    vec![comp.clone()]
                } else {
                    track.chain().to_vec()
                },
                vec![],
                TrackMixState::default(),
            )
        })
        .collect();
    let project = Project::new(
        base.meta().clone(),
        tracks,
        base.mixer().clone(),
        base.pool().to_vec(),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    assert!(
        EngineService::new_music_making_with_plugin_exclusions(
            CommandBus::new(project),
            media,
            16,
            dir.path(),
            vec![]
        )
        .is_err(),
        "a note-only track with no hosted instrument is not qualified"
    );
}

fn service() -> (EngineService, tempfile::TempDir, Vec<f32>) {
    let (project, _, _, _, _) = production_fixture(false);
    let (_, media, _, source) = track_fader_fixture();
    let dir = tempfile::tempdir().unwrap();
    let service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        media,
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    (service, dir, source)
}

fn points(target: &str, pan: bool) -> Vec<Command> {
    [
        (0, 0.0),
        (37, if pan { 0.5 } else { -6.0 }),
        (149, if pan { -1.0 } else { -3.0 }),
    ]
    .into_iter()
    .map(|(at, value)| {
        Command::AddAutomationPoint(float_core::AddAutomationPoint {
            target: target.into(),
            at: if target.starts_with("track:") {
                // The UI creates own-mix lanes in musical time. Use the core
                // conversion so later UpdateAutomationPoint respects that timebase.
                ClipPlacement::Musical {
                    start: TempoMap::constant(48_000, 120.0)
                        .unwrap()
                        .sample_to_beat(SampleTime::new(at).unwrap()),
                }
            } else {
                ClipPlacement::Absolute {
                    start: SampleTime::new(at).unwrap(),
                }
            },
            value,
            curve: Some(float_core::CurveShape::Hold),
        })
    })
    .collect()
}

fn render(service: &EngineService, rt: &mut RtProcessor, start: u64) -> Vec<f32> {
    service.transport().seek(start);
    service.transport().play();
    let mut output = vec![0.0; 2048];
    assert_no_alloc::reset_violation_count();
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
    assert_eq!(assert_no_alloc::violation_count(), 0);
    output
}

fn own_master(pan: bool) {
    let (mut service, _dir, source) = service();
    let master = service.project().mixer().master_track().unwrap();
    let target = format!(
        "track:{}:{}",
        master.as_uuid(),
        if pan { "pan" } else { "fader" }
    );
    service
        .apply_batch(Batch::new("Master lane", points(&target, pan)), context())
        .expect("ordinary Master automation must be admitted through EngineService");
    let graph = service.runtime.published_graph_for_test();
    let mut rt = service.take_rt_processor().unwrap();
    let actual = render(&service, &mut rt, 0);
    for frame in 448..1024 {
        let content = frame - 448;
        let value = if content < 37 {
            0.0
        } else if content < 149 {
            if pan { 0.5 } else { -6.0 }
        } else if pan {
            -1.0
        } else {
            -3.0
        };
        let gains = if pan {
            [
                if value > 0.0 { 1.0 - value } else { 1.0 },
                if value < 0.0 { 1.0 + value } else { 1.0 },
            ]
        } else {
            [10.0_f64.powf(value / 20.0); 2]
        };
        for ch in 0..2 {
            let expected = source[content * 2 + ch] * 3.0 * gains[ch] as f32;
            assert!(
                (actual[frame * 2 + ch] - expected).abs() < 1e-6,
                "frame {frame} channel {ch}: {} != {expected}",
                actual[frame * 2 + ch]
            );
        }
    }
    assert_eq!(graph.static_rebuild_required_event_count(), 0);
    let policy = policy();
    service.undo(&policy, true).unwrap();
    let unity = render(&service, &mut rt, 0);
    assert!((unity[1000] - source[(500 - 448) * 2] * 3.0).abs() < 1e-6);
    service.redo(&policy, true).unwrap();
    let redone = render(&service, &mut rt, 0);
    // Adoption intentionally retains delay-line history before the new source
    // has traversed the full PDC path; compare the new content, not that tail.
    for (index, (a, b)) in redone[896..].iter().zip(&actual[896..]).enumerate() {
        assert!(
            (a - b).abs() < 1e-6,
            "redo sample {}: {a} != {b}",
            index + 896
        );
    }
}

#[test]
fn music_essential_master_fader_public_pcm() {
    own_master(false);
}
#[test]
fn music_essential_master_pan_public_pcm() {
    own_master(true);
}

fn processor_lane(location: usize, preamp: bool) {
    let (mut service, _dir, source) = service();
    let track = service.project().tracks()[location].id();
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xfa01));
    let parameter = if preamp {
        "output_gain_db"
    } else {
        "makeup_gain_db"
    };
    service
        .apply_batch(
            Batch::new(
                "Processor",
                vec![
                    Command::InsertEffect(float_core::InsertEffect {
                        track,
                        instance,
                        plugin_id: if preamp {
                            "builtin:float.preamp"
                        } else {
                            "builtin:float.comp"
                        }
                        .into(),
                        at: 1,
                    }),
                    // Keep the compressor below threshold: its independent oracle is pure gain.
                    if preamp {
                        Command::SetEffectParam(float_core::SetEffectParam {
                            instance,
                            param_id: "mode".into(),
                            value: 0.0,
                        })
                    } else {
                        Command::SetEffectParam(float_core::SetEffectParam {
                            instance,
                            param_id: "threshold_db".into(),
                            value: 0.0,
                        })
                    },
                ],
            ),
            context(),
        )
        .unwrap();
    let target = format!("{}:{parameter}", instance.as_uuid());
    service
        .apply_batch(
            Batch::new("Processor lane", points(&target, false)),
            context(),
        )
        .expect("latency-safe BuiltIn automation must be admitted through EngineService");
    assert!(
        !service
            .runtime
            .published_graph_for_test()
            .can_render_static_tracks_parallel()
    );
    let mut rt = service.take_rt_processor().unwrap();
    let actual = render(&service, &mut rt, 0);
    let mut smoothed = 0.0;
    // The processor runs before downstream delays. All three paths arrive at
    // output frame content+448; preamp smoothing starts at the processor's input lag.
    let prefix = match location {
        0 => 128,
        2 => 192,
        _ => 448,
    };
    let downstream = 448 - prefix;
    for frame in 0_usize..1024 {
        let processor_frame = frame.saturating_sub(downstream);
        let content_at_processor = processor_frame.saturating_sub(prefix);
        let db = if content_at_processor < 37 {
            0.0
        } else if content_at_processor < 149 {
            -6.0
        } else {
            -3.0
        };
        if frame >= downstream {
            smoothed += (db - smoothed) * 0.002;
        }
        if frame < 448 {
            continue;
        }
        let content = frame - 448;
        let gain = 10.0_f64.powf(if preamp { smoothed } else { db } / 20.0) as f32;
        let multiplier = match location {
            0 => 1.0 + 2.0 * gain,
            2 => 2.0 + gain,
            _ => 3.0 * gain,
        };
        for ch in 0..2 {
            let expected = source[content * 2 + ch] * multiplier;
            assert!(
                (actual[frame * 2 + ch] - expected).abs() < 2e-6,
                "location {location} frame {frame}: {} != {expected}",
                actual[frame * 2 + ch]
            );
        }
    }
}

#[test]
fn music_essential_audio_preamp_curve_public_pcm() {
    processor_lane(0, true);
}
#[test]
fn music_essential_bus_processor_curve_public_pcm() {
    processor_lane(2, false);
}
#[test]
fn music_essential_master_processor_curve_public_pcm() {
    processor_lane(3, false);
}

fn snapshot(project: &Project) -> Vec<u8> {
    float_persist::serialize_project_json(project, float_core::ProjectRevision::ZERO, "essential")
        .unwrap()
}

#[test]
fn music_essential_midi_processor_uses_input_and_prefix_lag() {
    let (project, media) = music_flow_project(false, true, false, false, false);
    let dir = tempfile::tempdir().unwrap();
    let mut actual_service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        media.clone(),
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    let midi = actual_service.project().tracks()[1].id();
    let audio = actual_service.project().tracks()[0].id();
    for (track, frames, id) in [(audio, 192, 0xfa10), (midi, 128, 0xfa11)] {
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(id));
        let at = actual_service.project().track(track).unwrap().chain().len();
        actual_service
            .apply_batch(
                Batch::new(
                    "Latency alignment",
                    vec![
                        Command::InsertEffect(float_core::InsertEffect {
                            track,
                            instance,
                            plugin_id: "builtin:float.limiter".into(),
                            at,
                        }),
                        Command::SetEffectParam(float_core::SetEffectParam {
                            instance,
                            param_id: "lookahead_ms".into(),
                            value: frames as f64 / 48.0,
                        }),
                        Command::SetEffectParam(float_core::SetEffectParam {
                            instance,
                            param_id: "ceiling_db".into(),
                            value: 0.0,
                        }),
                    ],
                ),
                context(),
            )
            .unwrap();
    }
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xfa12));
    install_comp(&mut actual_service, midi, instance);
    let mut reference = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(actual_service.project().clone()),
        media,
        16,
        dir.path(),
        vec![],
    )
    .unwrap();
    actual_service
        .apply_batch(
            Batch::new(
                "MIDI processor lane",
                points(&format!("{}:makeup_gain_db", instance.as_uuid()), false),
            ),
            context(),
        )
        .unwrap();
    let mut rt = actual_service.take_rt_processor().unwrap();
    let mut reference_rt = reference.take_rt_processor().unwrap();
    let actual = render(&actual_service, &mut rt, 0);
    let unity = render(&reference, &mut reference_rt, 0);
    assert!(unity[384..].iter().any(|x| x.abs() > 1e-5));
    for frame in 192..1024 {
        let content = frame - 192;
        let db = if content < 37 {
            0.0
        } else if content < 149 {
            -6.0
        } else {
            -3.0
        };
        let gain = 10.0_f64.powf(db / 20.0) as f32;
        for ch in 0..2 {
            assert!(
                (actual[frame * 2 + ch] - unity[frame * 2 + ch] * gain).abs() < 1e-6,
                "MIDI frame {frame}"
            );
        }
    }
    assert_eq!(rt.worker_rendered_track_count(), 0);
}

#[test]
fn music_essential_preamp_touch_end_resumes_lane_with_dsp_smoothing() {
    let (mut service, _dir, source) = service();
    let track = service.project().tracks()[0].id();
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xfa13));
    let name = format!("{}:output_gain_db", instance.as_uuid());
    service
        .apply_batch(
            Batch::new(
                "Preamp UI lane",
                vec![
                    Command::InsertEffect(float_core::InsertEffect {
                        track,
                        instance,
                        plugin_id: "builtin:float.preamp".into(),
                        at: 1,
                    }),
                    Command::AddAutomationPoint(float_core::AddAutomationPoint {
                        target: name,
                        at: ClipPlacement::Musical {
                            start: float_core::BeatTick::ZERO,
                        },
                        value: 0.0,
                        curve: None,
                    }),
                ],
            ),
            context(),
        )
        .unwrap();
    let target = service.project().tracks()[0].automation()[0]
        .target()
        .clone();
    let before = snapshot(service.project());
    let revision = service.bus.revision();
    let history = service.bus.history().to_vec();
    let graph = service.runtime.published_graph_for_test();
    let mut rt = service.take_rt_processor().unwrap();
    render(&service, &mut rt, 0);
    let mut smoothed = 0.0_f64;
    for (end, target_db) in [(false, -6.0), (true, 0.0)] {
        assert!(
            service
                .preview_automation_value(target.clone(), -6.0, end)
                .unwrap()
        );
        let output = render(&service, &mut rt, 0);
        assert_eq!(
            graph.automation_write_state_for_test(&target),
            Some(if end { 0 } else { 1 })
        );
        // Preamp input arrives 128 frames late; output then travels another
        // Bus/Master 320 frames. Reproduce only its documented one-pole smoother,
        // not a second instance of the production evaluator or DSP processor.
        for processor_frame in 0..1024 {
            smoothed += (target_db - smoothed) * 0.002;
            let output_frame = processor_frame + 320;
            if !(448..1024).contains(&output_frame) {
                continue;
            }
            let gain = 10.0_f64.powf(smoothed / 20.0) as f32;
            for ch in 0..2 {
                let expected = source[(output_frame - 448) * 2 + ch] * (1.0 + 2.0 * gain);
                assert!(
                    (output[output_frame * 2 + ch] - expected).abs() < 2e-6,
                    "preamp touch end={end} frame={output_frame}"
                );
            }
        }
    }
    assert_eq!(snapshot(service.project()), before);
    assert_eq!(service.bus.revision(), revision);
    assert_eq!(service.bus.history(), history);
}

#[test]
fn music_essential_preamp_event_codes_roundtrip() {
    for parameter in ["mode", "input_gain_db", "output_gain_db"] {
        let code = crate::RtPluginParameter::from_builtin_id(parameter).unwrap();
        assert_eq!(code.builtin_id(), Some(parameter));
    }
}

fn install_comp(service: &mut EngineService, track: TrackId, instance: InstanceId) {
    service
        .apply_batch(
            Batch::new(
                "Gain oracle processor",
                vec![
                    Command::InsertEffect(float_core::InsertEffect {
                        track,
                        instance,
                        plugin_id: "builtin:float.comp".into(),
                        at: service.project().track(track).unwrap().chain().len(),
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

#[test]
fn music_essential_touch_end_adoption_save_shutdown_reopen() {
    for location in [0, 2, 3, 4, 5] {
        let (mut service, dir, _) = service();
        let master = service.project().mixer().master_track().unwrap();
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xfa02));
        let target_name = if location < 4 {
            let track = service.project().tracks()[location].id();
            install_comp(&mut service, track, instance);
            format!("{}:makeup_gain_db", instance.as_uuid())
        } else {
            format!(
                "track:{}:{}",
                master.as_uuid(),
                if location == 4 { "fader" } else { "pan" }
            )
        };
        service
            .apply_batch(
                Batch::new("Lane", points(&target_name, location == 5)),
                context(),
            )
            .unwrap();
        let target = service
            .project()
            .tracks()
            .iter()
            .flat_map(|t| t.automation())
            .next()
            .unwrap()
            .target()
            .clone();
        let mut rt = service.take_rt_processor().unwrap();
        let baseline = render(&service, &mut rt, 0);
        let revision = service.bus.revision();
        let history = service.bus.history().len();
        let project = snapshot(service.project());
        let graph = service.runtime.published_graph_for_test();
        let metadata = graph.semantic_bytes_for_test();
        let manual = if location == 5 { 1.0 } else { -12.0 };
        assert!(
            service
                .preview_automation_value(target.clone(), manual, false)
                .unwrap()
        );
        let touched = render(&service, &mut rt, 0);
        assert_eq!(graph.automation_write_state_for_test(&target), Some(1));
        assert!(
            touched[896..]
                .iter()
                .zip(&baseline[896..])
                .any(|(a, b)| (a - b).abs() > 1e-5)
        );
        assert!(
            service
                .preview_automation_value(target.clone(), manual, true)
                .unwrap()
        );
        let ended = render(&service, &mut rt, 0);
        assert_eq!(graph.automation_write_state_for_test(&target), Some(0));
        assert!(
            ended[896..]
                .iter()
                .zip(&baseline[896..])
                .all(|(a, b)| (a - b).abs() < 1e-6)
        );
        assert_eq!(graph.semantic_bytes_for_test(), metadata);
        assert_eq!(service.bus.revision(), revision);
        assert_eq!(service.bus.history().len(), history);
        assert_eq!(snapshot(service.project()), project);
        // Edit an existing point, as the UI does, and adopt on the callback.
        let expected = service
            .project()
            .tracks()
            .iter()
            .flat_map(|t| t.automation())
            .next()
            .unwrap()
            .points()[0];
        let edit = vec![Command::UpdateAutomationPoint(
            float_core::UpdateAutomationPoint {
                target: target_name.clone(),
                point_index: 0,
                at: expected.at,
                expected,
                value: if location == 5 { 0.25 } else { -1.0 },
            },
        )];
        service
            .apply_batch(Batch::new("Edit point", edit), context())
            .unwrap_or_else(|error| {
                panic!(
                    "location {location}: {error:?}; lanes {:?}",
                    service
                        .project()
                        .tracks()
                        .iter()
                        .flat_map(|t| t.automation())
                        .collect::<Vec<_>>()
                )
            });
        let edited = render(&service, &mut rt, 0);
        assert!(
            edited[896..970]
                .iter()
                .zip(&baseline[896..970])
                .any(|(a, b)| (a - b).abs() > 1e-6)
        );
        service.undo(&policy(), true).unwrap();
        let undone = render(&service, &mut rt, 0);
        assert!(
            undone[896..]
                .iter()
                .zip(&baseline[896..])
                .all(|(a, b)| (a - b).abs() < 1e-6)
        );
        service.redo(&policy(), true).unwrap();
        let redone = render(&service, &mut rt, 0);
        assert!(
            redone[896..]
                .iter()
                .zip(&edited[896..])
                .all(|(a, b)| (a - b).abs() < 1e-6)
        );
        service.transport().stop();
        let saved = service
            .save_project(dir.path(), "essential-automation")
            .unwrap();
        assert!(!saved.plugin_state_capture_deferred);
        assert!(!saved.plugin_state_capture_incomplete);
        assert!(saved.plugin_state_capture_failed_instances.is_empty());
        let expected_project = snapshot(service.project());
        let media = service.media.clone();
        drop(graph);
        drop(rt);
        service.shutdown().unwrap();
        let loaded = float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap();
        assert_eq!(snapshot(loaded.project()), expected_project);
        let mut reopened = EngineService::new_music_making_with_plugin_exclusions(
            CommandBus::new(loaded.project().clone()),
            media,
            16,
            dir.path(),
            vec![],
        )
        .unwrap();
        let mut rt = reopened.take_rt_processor().unwrap();
        let replay = render(&reopened, &mut rt, 0);
        assert!(
            replay[896..]
                .iter()
                .zip(&edited[896..])
                .all(|(a, b)| (a - b).abs() < 1e-6)
        );
    }
}

#[test]
fn music_essential_short_loop_retains_master_and_bus_content_time() {
    for seek in [0, 153, 39] {
        run_loop(seek);
    }
}

fn run_loop(seek: u64) {
    let (mut service, _dir, source) = service();
    let master = service.project().mixer().master_track().unwrap();
    let bus = service.project().tracks()[2].id();
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xfa03));
    install_comp(&mut service, bus, instance);
    let mut commands = points(&format!("{}:makeup_gain_db", instance.as_uuid()), false);
    commands.extend(points(&format!("track:{}:fader", master.as_uuid()), false));
    commands.push(Command::SetLoopRegion(float_core::SetLoopRegion {
        enabled: true,
        start_sample: 20,
        end_sample: 180,
    }));
    service
        .apply_batch(Batch::new("Short loop lanes", commands), context())
        .unwrap();
    let mut rt = service.take_rt_processor().unwrap();
    {
        service.transport().seek(seek);
        service.transport().play();
        let mut output = Vec::new();
        for frames in [61, 37, 127, 83, 256, 256, 256] {
            let mut block = vec![0.0; frames * 2];
            assert_no_alloc::reset_violation_count();
            assert_no_alloc::assert_no_alloc(|| rt.process(&mut block));
            assert_eq!(assert_no_alloc::violation_count(), 0);
            output.extend(block);
        }
        for frame in 448..output.len() / 2 {
            let elapsed = seek as usize + frame - 448;
            let content = if elapsed < 180 {
                elapsed
            } else {
                20 + (elapsed - 180) % 160
            };
            let db = if content < 37 {
                0.0
            } else if content < 149 {
                -6.0
            } else {
                -3.0
            };
            let gain = 10.0_f64.powf(db / 20.0) as f32;
            for ch in 0..2 {
                // Loop de-click is an output-time envelope, unlike the two
                // content-time lanes. 15 ms at 48 kHz = 720 frames.
                let physical = seek as usize + frame;
                let position = if physical < 180 {
                    physical
                } else {
                    20 + (physical - 180) % 160
                };
                let fade_in = if physical < 180 {
                    1.0
                } else {
                    ((physical - 180) % 160) as f32 / 720.0
                };
                let fade = ((180 - position) as f32 / 720.0).min(fade_in);
                let expected = source[content * 2 + ch] * (2.0 + gain) * gain * fade;
                assert!(
                    (output[frame * 2 + ch] - expected).abs() < 1e-6,
                    "seek {seek} frame {frame}, content {content}: {} != {expected}",
                    output[frame * 2 + ch]
                );
            }
        }
    }
    assert_eq!(rt.worker_rendered_track_count(), 0);
}

#[test]
fn music_essential_unsupported_mixed_lane_batch_is_atomic() {
    let (mut service, _dir, _) = service();
    let master = service.project().mixer().master_track().unwrap();
    let limiter = service.project().tracks()[0].chain()[0].id();
    for parameter in ["lookahead_ms", "sample_path", "not-a-parameter"] {
        let before = snapshot(service.project());
        let revision = service.bus.revision();
        let history = service.bus.history().len();
        let graph = service.runtime.published_graph_for_test();
        let metadata = graph.semantic_bytes_for_test();
        let mut batch = points(&format!("track:{}:fader", master.as_uuid()), false);
        batch.push(Command::AddAutomationPoint(
            float_core::AddAutomationPoint {
                target: format!("{}:{parameter}", limiter.as_uuid()),
                at: ClipPlacement::Absolute {
                    start: SampleTime::ZERO,
                },
                value: 0.0,
                curve: None,
            },
        ));
        assert!(
            service
                .apply_batch(Batch::new("Mixed unsupported", batch), context())
                .is_err()
        );
        assert_eq!(snapshot(service.project()), before);
        assert_eq!(service.bus.revision(), revision);
        assert_eq!(service.bus.history().len(), history);
        assert_eq!(
            service
                .runtime
                .published_graph_for_test()
                .semantic_bytes_for_test(),
            metadata
        );
    }
}

#[test]
fn music_essential_processor_lanes_decline_worker_pool_even_without_routes() {
    let (base, media, track, _) = track_fader_fixture();
    let project = Project::new(
        base.meta().clone(),
        vec![
            Track::from_parts(
                track,
                TrackKind::Audio,
                "source",
                base.tracks()[0].clips().to_vec(),
                vec![],
                vec![],
                TrackMixState::default(),
            ),
            Track::new(
                base.mixer().master_track().unwrap(),
                TrackKind::Master,
                "Master",
            ),
        ],
        MixerState::with_sends(base.mixer().master_track(), vec![]),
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
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xfa04));
    install_comp(&mut service, track, instance);
    assert!(
        service
            .runtime
            .published_graph_for_test()
            .can_render_static_tracks_parallel()
    );
    service
        .apply_batch(
            Batch::new(
                "Lane",
                points(&format!("{}:makeup_gain_db", instance.as_uuid()), false),
            ),
            context(),
        )
        .unwrap();
    assert!(
        !service
            .runtime
            .published_graph_for_test()
            .can_render_static_tracks_parallel()
    );
    let mut rt = service
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 4096, 256, 100_000_000))
        .unwrap();
    service.transport().play();
    let mut output = [0.0; 256];
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
    assert_eq!(rt.worker_rendered_track_count(), 0);
    assert!(output.iter().any(|v| v.abs() > 1e-6));
}
