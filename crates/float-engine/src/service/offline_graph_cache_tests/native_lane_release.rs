//! Release native automation by destination, including cancelled offline passes.
use super::*;

fn lane_command(instance: InstanceId, key: &str, value: Option<f64>) -> Command {
    let target = format!("{}:{key}", instance.as_uuid());
    match value {
        Some(value) => Command::AddAutomationPoint(float_core::AddAutomationPoint {
            target,
            at: float_core::ClipPlacement::Musical {
                start: float_core::BeatTick::ZERO,
            },
            value,
            curve: None,
        }),
        None => Command::ClearAutomation(float_core::ClearAutomation {
            target,
            range: None,
        }),
    }
}

fn lane_context() -> ApplyContext {
    service_user_context(
        0,
        CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
    )
}

#[test]
fn native_lane_release_preview() {
    check_native_release(false);
}

#[test]
fn native_lane_release_partial_export_with_override() {
    check_native_release(true);
}

fn check_native_release(explicit: bool) {
    let (project, media, instance) = offline_alignment_fixture(true);
    let mut bus = CommandBus::new(project);
    let dir = tempfile::tempdir().unwrap();
    let child = std::env::var_os("FLOAT_PLUGIN_HOST").is_some();
    if child {
        let mut bytes = b"FDGS".to_vec();
        bytes.extend_from_slice(&0.625_f64.to_le_bytes());
        let saved = float_persist::store_plugin_state(dir.path(), &bytes).unwrap();
        bus.apply_batch(
            Batch::new(
                "preset",
                vec![Command::LoadPluginPreset(LoadPluginPreset {
                    instance,
                    preset_ref: saved.hash,
                    clear_parameter_overrides: false,
                })],
            ),
            lane_context(),
        )
        .unwrap();
    }
    if explicit {
        bus.apply_batch(
            Batch::new(
                "base",
                vec![Command::SetEffectParam(float_core::SetEffectParam {
                    instance,
                    param_id: "gain".into(),
                    value: 0.5,
                })],
            ),
            lane_context(),
        )
        .unwrap();
    }
    if explicit {
        bus.apply_batch(
            Batch::new(
                "retain second lane",
                vec![lane_command(instance, "1", Some(0.8))],
            ),
            lane_context(),
        )
        .unwrap();
    }
    let base = bus.project().clone();
    bus.apply_batch(
        Batch::new("lane", vec![lane_command(instance, "gain", Some(0.25))]),
        lane_context(),
    )
    .unwrap();
    let compiler = GraphCompiler::with_project_dir(dir.path()).with_max_block_frames(128);
    let cache = Mutex::new(None);
    let render = |cache: &Mutex<Option<OfflineGraphCache>>, p: &Project, export| {
        let audio = render_project_snapshot_with_preroll(
            cache,
            &compiler,
            p,
            &media,
            1,
            (0, 0, 512),
            OfflineGraphRenderContext {
                export,
                cancelled: &AtomicBool::new(false),
                master_sum_target: None,
            },
        )
        .unwrap();
        let editor = cache
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .graph
            .native_plugin_editor(instance)
            .unwrap();
        (audio.samples, editor)
    };
    let (expected, _) = render(&Mutex::new(None), &base, false);
    let (wet, old) = render(&cache, bus.project(), false);
    eprintln!(
        "explicit={explicit} child={} base={} lane={}",
        old.chain.has_child_process(),
        expected.iter().copied().fold(0., f32::max),
        wet.iter().copied().fold(0., f32::max)
    );
    if child {
        assert!(old.chain.has_child_process());
    }
    let base_gain = if explicit {
        0.5
    } else if child {
        0.625
    } else {
        1.0
    };
    assert_eq!(expected.iter().copied().fold(0., f32::max), base_gain);
    assert_eq!(wet.iter().copied().fold(0., f32::max), 0.25);
    if explicit {
        assert!(old.same_processor(&render(&cache, bus.project(), true).1));
    } else {
        // Cancel with a point still in the unpublished packet.
        let cancelled = AtomicBool::new(false);
        let result = with_offline_graph_cancellable(
            &cache,
            &compiler,
            bus.project(),
            &media,
            1,
            OfflineGraphRenderContext {
                export: true,
                cancelled: &cancelled,
                master_sum_target: None,
            },
            |graph| {
                let current = graph.native_plugin_editor(instance).unwrap();
                assert!(old.same_processor(&current));
                assert!(current.chain.push_automation_parameter_event(
                    float_plugin_sandbox::SandboxParameterEvent {
                        sample_offset: 5,
                        parameter_id: 0,
                        value: 0.75
                    }
                ));
                cancelled.store(true, Ordering::Release);
                Ok(())
            },
        );
        assert!(matches!(result, Err(EngineServiceError::ExportCancelled)));
    }
    bus.apply_batch(
        Batch::new("release", vec![lane_command(instance, "gain", None)]),
        lane_context(),
    )
    .unwrap();
    let (after, new) = render(&cache, bus.project(), explicit);
    assert!(after == expected, "released gain differs from fresh");
    let (again, retained) = render(&cache, bus.project(), !explicit);
    assert!(new.same_processor(&retained));
    assert!(again == expected);
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires Vital AU and VST3 and FLOAT_PLUGIN_HOST"]
fn native_lane_release_vital() {
    for (backend, id) in [
        (PluginBackendKind::Au, "aumu:Vita:Tyte"),
        (PluginBackendKind::Vst3, "Vital"),
    ] {
        let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let mut effect = float_core::EffectInstance::new(
            instance,
            float_core::PluginId {
                backend,
                id: id.into(),
            },
            "Vital",
            0,
        );
        // Disable oscillator phase randomization for independent PCM comparisons.
        effect.set_param("50802".into(), 0.0);
        let master = TrackId::from_uuid(uuid::Uuid::new_v4());
        let project = Project::new(
            empty_project().meta().clone(),
            vec![
                held_note_track(effect),
                float_core::Track::new(master, float_core::TrackKind::Master, "Master"),
            ],
            float_core::MixerState::new(Some(master)),
            Vec::new(),
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let compiler = GraphCompiler::with_project_dir(dir.path())
            .with_semantic_music_making_profile()
            .with_max_block_frames(128);
        let mut service = EngineService::new_with_compiler(
            CommandBus::new(project),
            PlaybackMedia::new(),
            16,
            compiler,
            false,
        )
        .unwrap();
        service.set_export_manifest_dir(dir.path().join("manifests"));
        let mut rt = service.take_rt_processor().unwrap();
        let mut blocks = |count: usize| {
            let mut out = vec![0.; count * 256];
            for b in out.chunks_exact_mut(256) {
                rt.process(b);
                thread::sleep(Duration::from_millis(5));
            }
            out
        };
        let wav = |service: &mut EngineService, label: &str| {
            let output = dir.path().join(format!("{label}.wav"));
            let (tx, rx) = mpsc::channel();
            service
                .export_audio(
                    ExportConfig {
                        output_path: output.clone(),
                        target_hz: 48000,
                        bits_per_sample: 24,
                        range_kind: "project".into(),
                        is_stem: false,
                        tail_seconds: 0.,
                    },
                    Box::new(move |p| {
                        if p.done {
                            tx.send(p.error).unwrap()
                        }
                    }),
                )
                .unwrap();
            assert_eq!(rx.recv_timeout(Duration::from_secs(60)).unwrap(), None);
            let pcm = hound::WavReader::open(&output)
                .unwrap()
                .into_samples::<i32>()
                .map(|s| s.unwrap() as f32 / 8388608.)
                .collect::<Vec<_>>();
            assert_eq!(pcm.len(), 48000);
            pcm
        };
        let peak = |x: &[f32]| x.iter().map(|s| s.abs()).fold(0.0, f32::max);
        service
            .apply_batch(
                Batch::new("volume", vec![lane_command(instance, "51696", Some(0.1))]),
                lane_context(),
            )
            .unwrap();
        blocks(20);
        let first = wav(&mut service, "lane");
        assert!(
            service.project().tracks()[0].chain()[0]
                .state_ref()
                .is_some(),
            "capture the MIDI instrument even while automated"
        );
        service.transport().play();
        let quiet = blocks(96);
        let midi_child = service.runtime.native_plugin_editor(instance).unwrap();
        assert!(midi_child.chain.accepts_midi());
        service
            .apply_batch(
                Batch::new("clear", vec![lane_command(instance, "51696", None)]),
                lane_context(),
            )
            .unwrap();
        assert!(
            midi_child.same_processor(&service.runtime.native_plugin_editor(instance).unwrap())
        );
        // Re-trigger after adoption. An instrument keeps its last lane value.
        blocks(12);
        service.transport().stop();
        blocks(12);
        service.transport().seek(0);
        blocks(12);
        service.transport().play();
        let loud = blocks(96);
        service.transport().stop();
        blocks(20);
        let after = wav(&mut service, "released");
        service.offline_graph.lock().unwrap().take();
        let fresh = wav(&mut service, "fresh");
        let diff = after
            .iter()
            .zip(&fresh)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        eprintln!(
            "{id} WAV lane={} released={} fresh={} maxdiff={diff}; live lane={} released={}",
            peak(&first),
            peak(&after),
            peak(&fresh),
            peak(&quiet),
            peak(&loud)
        );
        assert!(peak(&first) > 0.0001 && peak(&first) < 0.05);
        assert!(peak(&quiet) > 0.0001 && peak(&quiet) < 0.003);
        assert!((peak(&loud) - peak(&quiet)).abs() < 0.0001);
        assert!((peak(&after) - peak(&quiet)).abs() < 0.0001);
        assert!(diff <= 1.0 / 8388608.0);

        // Retain the editor child through a playing release. Its DSP must get
        // the override too, not just the fresh child used for export.
        service
            .apply_batch(
                Batch::new(
                    "override",
                    vec![
                        Command::SetEffectParam(float_core::SetEffectParam {
                            instance,
                            param_id: "51696".into(),
                            value: 0.5,
                        }),
                        lane_command(instance, "51696", Some(0.1)),
                    ],
                ),
                lane_context(),
            )
            .unwrap();
        blocks(20);
        let editor = service.runtime.native_plugin_editor(instance).unwrap();
        editor.chain.mark_editor_opened_for_test();
        service.transport().seek(0);
        blocks(12);
        service.transport().play();
        let quiet = blocks(96);
        service
            .apply_batch(
                Batch::new("release", vec![lane_command(instance, "51696", None)]),
                lane_context().with_confirmation(false),
            )
            .unwrap();
        assert!(editor.same_processor(&service.runtime.native_plugin_editor(instance).unwrap()));
        blocks(12);
        service.transport().stop();
        blocks(12);
        service.transport().seek(0);
        blocks(12);
        service.transport().play();
        let restored = blocks(96);
        service.transport().stop();
        blocks(20);
        let export = wav(&mut service, "override");
        eprintln!(
            "{id} retained: lane={} live={} wav={}",
            peak(&quiet),
            peak(&restored),
            peak(&export)
        );
        assert!(peak(&quiet) > 0.0001 && peak(&quiet) < peak(&export) * 0.2);
        assert!(peak(&export) > 0.05 && peak(&export) < 0.1);
        assert!((peak(&restored) - peak(&export)).abs() < 0.001);
    }
}
#[test]
fn native_lane_release_protects_uncaptured_editor_state() {
    for (playing, midi, opened) in [
        (false, false, false),
        (false, false, true),
        (true, false, true),
        (false, true, false),
        (true, true, false),
    ] {
        let (project, media, instance) = offline_alignment_fixture(true);
        let mut bus = CommandBus::new(project);
        bus.apply_batch(
            Batch::new(
                "lane",
                vec![
                    Command::SetEffectParam(float_core::SetEffectParam {
                        instance,
                        param_id: "gain".into(),
                        value: 0.5,
                    }),
                    lane_command(instance, "gain", Some(0.25)),
                ],
            ),
            lane_context(),
        )
        .unwrap();
        let mut service = EngineService::new_with_compiler(
            bus,
            media,
            16,
            GraphCompiler::new().with_max_block_frames(128),
            false,
        )
        .unwrap();
        if midi {
            let mut pool = crate::graph::BuiltinProcessorPool::default();
            pool.insert_sandbox_for_test(
                &service.project().tracks()[0].chain()[0],
                service.project().meta().sample_rate(),
                local_lane_chain(true),
            );
            let graph = GraphCompiler::new()
                .with_max_block_frames(128)
                .compile_reusing(service.project(), &service.media, 1, &pool)
                .unwrap();
            service.runtime = PlaybackRuntime::new(graph, 16);
        }
        let editor = service.runtime.native_plugin_editor(instance).unwrap();
        assert_eq!(editor.chain.accepts_midi(), midi);
        if opened {
            editor.chain.mark_editor_opened_for_test();
        }
        if playing {
            service.transport().play();
            if !midi {
                editor.chain.mark_editor_capture_uncertain();
            }
        }
        service
            .apply_batch(
                Batch::new("release", vec![lane_command(instance, "gain", None)]),
                lane_context().with_confirmation(false),
            )
            .unwrap();
        let same = editor.same_processor(&service.runtime.native_plugin_editor(instance).unwrap());
        assert_eq!(same, midi || opened);
        if !same {
            continue;
        }
        assert!(editor.chain.native_restore_pending_for_test());
        editor.chain.drain_native_restores(0);
        editor.chain.process_block_offline(64);
        let sent = editor.chain.published_parameter_events_for_test();
        assert_eq!(
            sent.last().map(|e| (e.parameter_id, e.value)),
            Some((0, 0.5))
        );
        assert_eq!(
            service.project().tracks()[0].chain()[0].params()["gain"],
            0.5
        );
    }
}

fn local_lane_chain(midi: bool) -> Arc<float_plugin_sandbox::SandboxGainChain> {
    let chain = float_plugin_sandbox::SandboxGainChain::local_fallback(0);
    let inputs = chain.input_bus_descriptors().to_vec();
    let outputs = chain.output_bus_descriptors().to_vec();
    Arc::new(chain.with_reported_layout_for_test(inputs, outputs, false, midi, vec![]))
}

fn capture_lane(why: &str, projection: CaptureProjection<'_>, expected: bool) {
    let (project, _, instance) = offline_alignment_fixture(true);
    let mut bus = CommandBus::new(project);
    bus.apply_batch(
        Batch::new("lane", vec![lane_command(instance, "1", Some(0.2))]),
        lane_context(),
    )
    .unwrap();
    let chain = local_lane_chain(why.starts_with("midi"));
    match why {
        "opened" => chain.mark_editor_opened_for_test(),
        "midi-preset" => {
            let hash = blake3::hash(b"previous").to_hex().to_string();
            bus.apply_batch(
                Batch::new(
                    "preset",
                    vec![Command::LoadPluginPreset(LoadPluginPreset {
                        instance,
                        preset_ref: hash.clone(),
                        clear_parameter_overrides: false,
                    })],
                ),
                lane_context(),
            )
            .unwrap();
            chain.set_reflected_state(Some(hash));
        }
        "notified" => assert!(chain.acknowledge_editor_external_state_change(0)),
        _ => {}
    }
    let token = chain.editor_capture_token().unwrap();
    let bytes = [b"FDGS".as_slice(), &0.6_f64.to_le_bytes()].concat();
    let mut captured = crate::graph::ExternalPluginStateCapture {
        states: vec![(instance, bytes.clone())],
        failed_instances: vec![],
        sandbox_boundaries: vec![crate::graph::CapturedSandboxBoundary {
            instance,
            chain,
            token,
        }],
    };
    if why == "missing" {
        captured.states.clear();
    }
    let dir = tempfile::tempdir().unwrap();
    let (failed, _, _) = EngineService::stage_captured_plugin_states(
        dir.path(),
        &captured,
        &mut bus,
        projection,
        None,
        true,
        None,
    )
    .unwrap();
    assert_eq!(failed.contains(&instance), why == "missing");
    let state = bus.project().tracks()[0].chain()[0].state_ref();
    if !expected {
        if why == "midi-preset" {
            assert_eq!(
                state.unwrap().hash,
                blake3::hash(b"previous").to_hex().to_string()
            );
        } else {
            assert!(state.is_none(), "{why}");
        }
        return;
    }
    assert!(state.is_some(), "{why}");
    if let Some(state) = state {
        assert_eq!(
            float_persist::load_plugin_state(dir.path(), state).unwrap(),
            bytes
        );
    }
}
#[test]
fn native_lane_export_retains_unannounced_editor_change() {
    capture_lane("opened", CaptureProjection::Export(&[]), true);
}
#[test]
fn native_lane_export_retains_notified_change() {
    capture_lane("notified", CaptureProjection::Export(&[]), true);
}
#[test]
fn native_lane_midi_preserves_unreported_articulation() {
    capture_lane("midi", CaptureProjection::CommittedClap(&[]), true);
    capture_lane("midi", CaptureProjection::Recovery(&[]), true);
    capture_lane("midi", CaptureProjection::Export(&[]), true);
    capture_lane("midi-preset", CaptureProjection::CommittedClap(&[]), false);
}
#[test]
fn native_lane_offline_keeps_midi_child_and_restores_only_known_values() {
    for explicit in [false, true] {
        let (project, media, instance) = offline_alignment_fixture(true);
        let mut bus = CommandBus::new(project);
        if explicit {
            bus.apply_batch(
                Batch::new(
                    "base",
                    vec![Command::SetEffectParam(float_core::SetEffectParam {
                        instance,
                        param_id: "gain".into(),
                        value: 0.5,
                    })],
                ),
                lane_context(),
            )
            .unwrap();
        }
        bus.apply_batch(
            Batch::new("lane", vec![lane_command(instance, "gain", Some(0.25))]),
            lane_context(),
        )
        .unwrap();
        let compiler = GraphCompiler::new()
            .with_max_block_frames(128)
            .with_offline_rendering();
        let chain = local_lane_chain(true);
        let mut pool = crate::graph::BuiltinProcessorPool::default();
        pool.insert_sandbox_for_test(
            &bus.project().tracks()[0].chain()[0],
            bus.project().meta().sample_rate(),
            chain.clone(),
        );
        let graph = compiler
            .compile_reusing(bus.project(), &media, 1, &pool)
            .unwrap();
        let cache = Mutex::new(Some(OfflineGraphCache {
            project: bus.project().clone(),
            media_signature: playback_media_signature(&media),
            max_block_frames: compiler.max_block_frames(),
            graph,
            prepared: vec![],
        }));
        bus.apply_batch(
            Batch::new("clear", vec![lane_command(instance, "gain", None)]),
            lane_context(),
        )
        .unwrap();
        with_offline_graph_cancellable(
            &cache,
            &compiler,
            bus.project(),
            &media,
            2,
            OfflineGraphRenderContext {
                export: explicit,
                cancelled: &AtomicBool::new(false),
                master_sum_target: None,
            },
            |graph| {
                let retained = graph.native_plugin_editor(instance).unwrap();
                assert!(Arc::ptr_eq(&chain, &retained.chain));
                assert_eq!(chain.native_restore_pending_for_test(), explicit);
                Ok(())
            },
        )
        .unwrap();
    }
}
#[test]
fn native_lane_effect_export_keeps_baseline() {
    capture_lane("effect", CaptureProjection::Export(&[]), false);
}
#[test]
fn native_lane_first_save_uses_committed_state() {
    capture_lane("missing", CaptureProjection::CommittedClap(&[]), false);
    capture_lane("save", CaptureProjection::CommittedClap(&[]), false);
}
#[test]
fn native_lane_recovery_uses_committed_state() {
    capture_lane("recover", CaptureProjection::Recovery(&[]), false);
}
