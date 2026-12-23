use super::*;

// The cycle acceptance observes packets through activation-publisher test hooks.
#[cfg(feature = "test-activation-publisher")]
#[path = "music_foreign_cycle_tests.rs"]
mod music_foreign_cycle_tests;

#[path = "music_activation_barrier_tests.rs"]
mod music_activation_barrier_tests;

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires owned native AU child"]
fn music_native_apple_lowpass_lane_public_pcm() {
    let (base, media, _) = m1_self_clap_fixture();
    let track = &base.tracks()[0];
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xfa51));
    let mut fx = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Au,
            id: "aufx:lpas:appl".into(),
        },
        "Lowpass",
        0,
    );
    fx.set_param("au:0".into(), 500.0);
    let project = Project::new(
        base.meta().clone(),
        vec![
            Track::from_parts(
                track.id(),
                track.kind(),
                track.name(),
                track.clips().to_vec(),
                vec![fx],
                vec![],
                TrackMixState::default(),
            ),
            base.tracks()[1].clone(),
        ],
        base.mixer().clone(),
        base.pool().to_vec(),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut service = music(project, media, dir.path());
    let initial = service
        .render_current(0, M1_SELF_CLAP_FRAMES as u64)
        .unwrap();
    let mut initial_reference = float_au::AuProcessor::instantiate(
        &float_au::AuDescriptor::from_stable_id("aufx:lpas:appl").unwrap(),
        48000.0,
        128,
    )
    .unwrap();
    initial_reference.set_parameter(0, 500.0, 0).unwrap();
    let mut initial_expected = Vec::new();
    for frame in 0..M1_SELF_CLAP_FRAMES {
        let stereo = m1_self_clap_source(frame);
        let mut left = [0.0];
        let mut right = [0.0];
        initial_reference
            .process_buses(
                &[float_au::AuInputBus {
                    channels: 2,
                    left: Some(&stereo[..1]),
                    right: Some(&stereo[1..]),
                }],
                &mut [float_au::AuOutputBus {
                    channels: 2,
                    left: &mut left,
                    right: &mut right,
                }],
            )
            .unwrap();
        initial_expected.extend([left[0], right[0]]);
    }
    m1_self_clap_callback_check(
        &initial.samples[256..],
        &initial_expected[..initial_expected.len() - 256],
        M1_SELF_CLAP_FRAMES - 128,
    );
    let target = format!("{}:au:0", instance.as_uuid());
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
    service
        .apply_batch(
            Batch::new(
                "AU native lane",
                [(0, 16000.0), (37, 100.0), (149, 5000.0)]
                    .into_iter()
                    .map(|(at, value)| {
                        Command::AddAutomationPoint(float_core::AddAutomationPoint {
                            target: target.clone(),
                            at: ClipPlacement::Absolute {
                                start: SampleTime::new(at).unwrap(),
                            },
                            value,
                            curve: Some(float_core::CurveShape::Hold),
                        })
                    })
                    .collect(),
            ),
            service_user_context(1, policy),
        )
        .expect("writable native plain AU lane");
    let actual = service
        .render_current(0, M1_SELF_CLAP_FRAMES as u64)
        .unwrap();
    let descriptor = float_au::AuDescriptor::from_stable_id("aufx:lpas:appl").unwrap();
    let mut reference = float_au::AuProcessor::instantiate(&descriptor, 48000.0, 128).unwrap();
    let mut expected = Vec::new();
    for frame in 0..M1_SELF_CLAP_FRAMES {
        let value = if frame < 37 {
            16000.0
        } else if frame < 149 {
            100.0
        } else {
            5000.0
        };
        reference.set_parameter(0, value, 0).unwrap();
        let stereo = m1_self_clap_source(frame);
        let mut l = [0.0];
        let mut rr = [0.0];
        reference
            .process_buses(
                &[float_au::AuInputBus {
                    channels: 2,
                    left: Some(&stereo[..1]),
                    right: Some(&stereo[1..]),
                }],
                &mut [float_au::AuOutputBus {
                    channels: 2,
                    left: &mut l,
                    right: &mut rr,
                }],
            )
            .unwrap();
        expected.extend([l[0], rr[0]]);
    }
    // Native helper has the prepared one-quantum (128-frame) IPC latency.
    assert!(actual.samples[..256].iter().all(|s| *s == 0.0));
    m1_self_clap_callback_check(
        &actual.samples[256..],
        &expected[..expected.len() - 256],
        M1_SELF_CLAP_FRAMES - 128,
    );
    service.shutdown().unwrap();
}

#[test]
fn music_native_self_clap_lane_public_pcm_and_touch_end() {
    let (project, media, instance) = m1_self_clap_fixture();
    let dir = tempfile::tempdir().unwrap();
    let mut service = music(project, media, dir.path());
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
    let target = format!("{}:low_gain_db", instance.as_uuid());
    service
        .apply_batch(
            Batch::new(
                "native lane",
                [(0, 0.0), (37, -6.0), (149, -3.0)]
                    .into_iter()
                    .map(|(at, value)| {
                        Command::AddAutomationPoint(float_core::AddAutomationPoint {
                            target: target.clone(),
                            at: ClipPlacement::Absolute {
                                start: SampleTime::new(at).unwrap(),
                            },
                            value,
                            curve: Some(float_core::CurveShape::Hold),
                        })
                    })
                    .collect(),
            ),
            service_user_context(1, policy),
        )
        .expect("supported self-CLAP lane");
    let actual = service
        .render_current(0, M1_SELF_CLAP_FRAMES as u64)
        .unwrap();
    // Independent DSP reference uses the public fixture input, not compiled lanes.
    let mut eq = float_dsp::ThreeBandEq::new(48_000);
    for (name, value) in M1_SELF_CLAP_SEED {
        assert!(eq.set_parameter(name, value));
    }
    let mut expected = Vec::new();
    for frame in 0..M1_SELF_CLAP_FRAMES {
        let db = if frame < 37 {
            0.0
        } else if frame < 149 {
            -6.0
        } else {
            -3.0
        };
        assert!(eq.set_parameter("low_gain_db", db));
        let mut stereo = m1_self_clap_source(frame);
        eq.process_stereo(&mut stereo);
        expected.extend(stereo);
    }
    m1_self_clap_callback_check(&actual.samples, &expected, M1_SELF_CLAP_FRAMES);
    let lane_target = service.project().tracks()[0].automation()[0]
        .target()
        .clone();
    assert!(
        service
            .preview_automation_value(lane_target.clone(), -12.0, false)
            .unwrap()
    );
    let mut rt = service.take_rt_processor().unwrap();
    service.transport().seek(0);
    service.transport().play();
    let mut out = vec![0.0; M1_SELF_CLAP_FRAMES * 2];
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut out));
    assert_eq!(
        service
            .runtime
            .published_graph_for_test()
            .automation_write_state_for_test(&lane_target),
        Some(1)
    );
    assert!(
        service
            .preview_automation_value(lane_target.clone(), -12.0, true)
            .unwrap()
    );
    service.transport().seek(0);
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut out));
    assert_eq!(
        service
            .runtime
            .published_graph_for_test()
            .automation_write_state_for_test(&lane_target),
        Some(0)
    );
    drop(rt);
    service.shutdown().unwrap();
}


#[test]
fn music_foreign_self_clap_serial_eq_comp_and_parameter_refusal() {
    let (project, media, _) = m1_self_clap_fixture();
    let dir = tempfile::tempdir().unwrap();
    let mut service = music(project, media, dir.path());
    let track = service.project().tracks()[0].id();
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xf041));
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
    service
        .apply_batch(
            Batch::new(
                "serial native CLAP FX",
                vec![
                    Command::InsertEffect(float_core::InsertEffect {
                        track,
                        instance,
                        plugin_id: "clap:dev.floatdaw.self-comp".into(),
                        at: 1,
                    }),
                    Command::SetEffectParam(float_core::SetEffectParam {
                        instance,
                        param_id: "makeup_gain_db".into(),
                        value: 6.0,
                    }),
                ],
            ),
            service_user_context(1, policy.clone()),
        )
        .unwrap();
    let output = service
        .render_current(0, M1_SELF_CLAP_FRAMES as u64)
        .unwrap();
    let mut expected = m1_self_clap_reference(0, M1_SELF_CLAP_FRAMES);
    let mut compressor = float_dsp::Compressor::new(48_000);
    assert!(compressor.set_parameter("makeup_gain_db", 6.0));
    for frame in expected.as_chunks_mut::<2>().0 {
        compressor.process_stereo(frame);
    }
    m1_self_clap_callback_check(&output.samples, &expected, M1_SELF_CLAP_FRAMES);
    let before = service.project().clone();
    let rejected = service.apply_batch(
        Batch::new(
            "reject out-of-range native CLAP parameter",
            vec![Command::SetEffectParam(float_core::SetEffectParam {
                instance,
                param_id: "makeup_gain_db".into(),
                value: 1000.0,
            })],
        ),
        service_user_context(2, policy),
    );
    assert!(
        rejected.is_err(),
        "invalid CLAP values must not be silently clamped"
    );
    assert_eq!(service.project(), &before);
    service.shutdown().unwrap();
}

#[test]
fn music_foreign_clap_adoption_history_save_reopen_and_atomic_refusal() {
    let (project, media, instance) = m1_self_clap_fixture();
    let dir = tempfile::tempdir().unwrap();
    let mut service = music(project, media.clone(), dir.path());
    let initial = service.runtime.published_graph_for_test();
    let identity = initial.inline_clap_identity_for_test(instance).unwrap();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
    let track = service.project().tracks()[0].id();
    service
        .apply_batch(
            Batch::new(
                "rename live CLAP",
                vec![Command::RenameTrack(float_core::RenameTrack {
                    track,
                    name: "renamed".into(),
                })],
            ),
            service_user_context(1, policy.clone()).with_confirmation(true),
        )
        .unwrap();
    assert_eq!(
        service
            .runtime
            .published_graph_for_test()
            .inline_clap_identity_for_test(instance),
        Some(identity)
    );
    service.undo(&policy, true).unwrap();
    service.redo(&policy, true).unwrap();
    assert_eq!(
        service
            .runtime
            .published_graph_for_test()
            .inline_clap_identity_for_test(instance),
        Some(identity)
    );
    let before = service.project().clone();
    let revision = service.revision();
    let published = service.runtime.published_graph_for_test();
    let rejected = service.apply_batch(
        Batch::new(
            "atomic unsupported CLAP",
            vec![
                Command::RenameTrack(float_core::RenameTrack {
                    track,
                    name: "must not commit".into(),
                }),
                // An unknown CLAP descriptor now degrades like Legacy; a cycle
                // over the retained self-CLAP chain remains unsupported.
                Command::SetLoopRegion(float_core::SetLoopRegion {
                    enabled: true,
                    start_sample: 64,
                    end_sample: 512,
                }),
            ],
        ),
        service_user_context(2, policy.clone()).with_confirmation(true),
    );
    assert!(matches!(
        rejected,
        Err(EngineServiceError::Graph(
            GraphCompileError::UnsupportedProfile { .. }
        ))
    ));
    assert_eq!(service.project(), &before);
    assert_eq!(service.revision(), revision);
    assert!(std::ptr::eq::<CompiledGraph>(
        &*published,
        &*service.runtime.published_graph_for_test()
    ));
    let saved = service.save_project(dir.path(), "foreign-test").unwrap();
    assert!(!saved.plugin_state_capture_deferred && !saved.plugin_state_capture_incomplete);
    assert!(saved.plugin_state_capture_failed_instances.is_empty());
    assert_eq!(saved.saved_plugin_states().len(), 1);
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    let blob = loaded.project().tracks()[0].chain()[0].state_ref().unwrap();
    let state: serde_json::Value =
        serde_json::from_slice(&float_persist::load_plugin_state(dir.path(), blob).unwrap())
            .unwrap();
    for (key, value) in M1_SELF_CLAP_SEED {
        assert_eq!(state[key], value);
    }
    drop(published);
    drop(initial);
    service.shutdown().unwrap();
    let reopened = music(loaded.project().clone(), media, dir.path());
    let render = reopened
        .render_current(0, M1_SELF_CLAP_FRAMES as u64)
        .unwrap();
    m1_self_clap_callback_check(
        &render.samples,
        &m1_self_clap_reference(0, M1_SELF_CLAP_FRAMES),
        M1_SELF_CLAP_FRAMES,
    );
    reopened.shutdown().unwrap();
}

#[test]
#[ignore = "requires owned float-plugin-host and native macOS Apple DLS AU"]
fn music_foreign_apple_au_instrument_note_on_off_state_reopen() {
    use float_core::{BeatTick, MidiClipContent, Note, TICKS_PER_QUARTER};
    let (base, _, instance) = m1_self_clap_fixture();
    let id = base.tracks()[0].id();
    let start = BeatTick::new(TICKS_PER_QUARTER / 2).unwrap();
    let len = BeatTick::new(TICKS_PER_QUARTER / 2).unwrap();
    let extent = BeatTick::new(TICKS_PER_QUARTER * 4).unwrap();
    let make_project = |len| {
        let clip = Clip::new(
            ClipId::from_uuid(uuid::Uuid::from_u128(0xf030)),
            ClipPlacement::Musical {
                start: BeatTick::ZERO,
            },
            ClipExtent::Musical { len: extent },
            ClipContent::Midi(MidiClipContent {
                notes: vec![Note::new(start, len, 60, 100)],
                events: vec![],
                local_start: BeatTick::ZERO,
                local_len: extent,
            }),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap();
        Project::new(
            base.meta().clone(),
            vec![
                Track::from_parts(
                    id,
                    TrackKind::Midi,
                    "native DLS",
                    vec![clip],
                    vec![EffectInstance::new(
                        instance,
                        PluginId {
                            backend: PluginBackendKind::Au,
                            id: "aumu:dls :appl".into(),
                        },
                        "Apple DLS",
                        0,
                    )],
                    vec![],
                    TrackMixState::default(),
                ),
                base.tracks()[1].clone(),
            ],
            base.mixer().clone(),
            vec![],
        )
        .unwrap()
    };
    let project = make_project(len);
    let dir = tempfile::tempdir().unwrap();
    let probe = float_plugin_sandbox::SandboxGainChain::new_au_with_options(
        "aumu:dls :appl",
        float_plugin_sandbox::SandboxPrepareOptions::default(),
    )
    .unwrap();
    eprintln!(
        "native DLS prepared instrument={} midi={} inputs={:?} outputs={:?}",
        probe.is_instrument(),
        probe.accepts_midi(),
        probe.input_bus_descriptors(),
        probe.output_bus_descriptors()
    );
    drop(probe);
    let mut service = music(project, PlaybackMedia::default(), dir.path());
    let peak = |slice: &[f32]| slice.iter().map(|v| v.abs()).fold(0.0_f32, f32::max);
    // A disabled instrument is Legacy's skip: accepted, and its track is silent.
    let set_enabled = |service: &mut EngineService, enabled: bool, user: i64| {
        service
            .apply_batch(
                Batch::new(
                    "toggle AU instrument",
                    vec![Command::SetEffectEnabled(float_core::SetEffectEnabled {
                        instance,
                        enabled,
                    })],
                ),
                service_user_context(user, CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16)),
            )
            .map(|_| ())
    };
    set_enabled(&mut service, false, 1).expect("Music accepts a bypassed AU instrument like Legacy");
    let bypassed = service.render_current(0, 96_000).unwrap();
    assert_eq!(peak(&bypassed.samples), 0.0, "a bypassed instrument is silent");
    set_enabled(&mut service, true, 2).unwrap();
    let output = service.render_current(0, 96_000).unwrap();
    assert_eq!(
        service
            .runtime
            .published_graph_for_test()
            .track_latency_plan(id),
        Some((0, 128)),
        "instrument latency belongs to chain, not its MIDI source clock"
    );
    assert!(output.samples.iter().all(|v| v.is_finite()));
    assert_eq!(
        peak(&output.samples[..20_000]),
        0.0,
        "no note before 12000 frames"
    );
    assert!(
        peak(&output.samples[26_000..46_000]) > 1e-4,
        "note-on must sound"
    );
    let control_dir = tempfile::tempdir().unwrap();
    let held = music(
        make_project(BeatTick::new(TICKS_PER_QUARTER * 3).unwrap()),
        PlaybackMedia::default(),
        control_dir.path(),
    );
    let held_output = held.render_current(0, 96_000).unwrap();
    eprintln!(
        "DLS note-off tail peak={} held peak={}",
        peak(&output.samples[160_000..]),
        peak(&held_output.samples[160_000..])
    );
    let legacy_dir = tempfile::tempdir().unwrap();
    let legacy = EngineService::new_with_plugin_exclusions(
        CommandBus::new(make_project(len)),
        PlaybackMedia::default(),
        64,
        legacy_dir.path(),
        vec![],
    )
    .unwrap();
    let legacy_output = legacy.render_current(0, 96_000).unwrap();
    let onset = |samples: &[f32]| {
        samples
            .as_chunks::<2>()
            .0
            .iter()
            .position(|f| f.iter().any(|v| v.abs() > 1e-6))
    };
    assert_eq!(
        onset(&output.samples),
        onset(&legacy_output.samples),
        "native AU Music/Legacy note-on timing"
    );
    eprintln!(
        "DLS native onset={:?}, legacy onset={:?}; native chorus/reverb is not bit deterministic",
        onset(&output.samples),
        onset(&legacy_output.samples)
    );
    legacy.shutdown().unwrap();
    assert!(
        peak(&output.samples[160_000..]) < peak(&held_output.samples[160_000..]),
        "note-off must release relative to held-note control"
    );
    held.shutdown().unwrap();
    let graph = service.runtime.published_graph_for_test();
    let chain = graph
        .offline_processors(None)
        .into_iter()
        .find(|(i, _)| *i == instance)
        .unwrap()
        .1;
    assert!(chain.is_cross_process() && chain.is_instrument() && chain.accepts_midi());
    eprintln!(
        "actual Apple DLS AU latency={} raw={} block={} peak={}",
        chain.latency_samples(),
        chain.raw_latency_samples(),
        chain.block_frames(),
        peak(&output.samples)
    );
    let saved = service.save_project(dir.path(), "native-au-test").unwrap();
    assert!(!saved.plugin_state_capture_deferred && !saved.plugin_state_capture_incomplete);
    assert!(saved.plugin_state_capture_failed_instances.is_empty());
    let loaded = float_persist::load_project(dir.path())
        .into_loaded()
        .unwrap();
    assert!(
        loaded.project().tracks()[0].chain()[0]
            .state_ref()
            .is_some()
    );
    // Run the actual parent callback too; native AU work stays in the child.
    service.transport().seek(0);
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut callback_pcm = vec![0.0; 192_000];
    for block in callback_pcm.chunks_mut(256) {
        assert_no_alloc::assert_no_alloc(|| rt.process(block));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(callback_pcm.iter().all(|v| v.is_finite()));
    assert!(peak(&callback_pcm[26_000..46_000]) > 1e-4);
    assert_eq!(onset(&callback_pcm), onset(&output.samples));
    assert!(peak(&callback_pcm[160_000..]) < peak(&held_output.samples[160_000..]));
    drop(rt);
    drop(chain);
    drop(graph);
    service.shutdown().unwrap();
    let reopened = music(
        loaded.project().clone(),
        PlaybackMedia::default(),
        dir.path(),
    );
    let again = reopened.render_current(0, 96_000).unwrap();
    assert_eq!(
        onset(&again.samples),
        onset(&output.samples),
        "native AU save/reopen note-on timing"
    );
    assert!(again.samples.iter().all(|v| v.is_finite()));
    assert!(peak(&again.samples[26_000..46_000]) > 1e-4);
    assert!(peak(&again.samples[160_000..]) < peak(&held_output.samples[160_000..]));
    reopened.shutdown().unwrap();
}

/// A plug-in whose latency moves after READY (native AUs do so when their
/// state is restored or a mode changes): Legacy re-plans PDC in place when
/// health is polled; Music's prepared plan is immutable, so the Service
/// recompiles the unchanged project, reusing the live instance, and publishes
/// the re-planned graph. Nothing is written to project state or history.
#[test]
fn music_replans_moved_sandbox_latency_like_legacy() {
    let (base, media, _) = m1_self_clap_fixture();
    let track = &base.tracks()[0];
    let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xfa71));
    let multibus = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-multibus-test".into(),
        },
        "multibus",
        0,
    );
    let project = Project::new(
        base.meta().clone(),
        vec![
            Track::from_parts(
                track.id(),
                track.kind(),
                track.name(),
                track.clips().to_vec(),
                vec![multibus],
                vec![],
                TrackMixState::default(),
            ),
            base.tracks()[1].clone(),
        ],
        base.mixer().clone(),
        base.pool().to_vec(),
    )
    .unwrap();
    let id = track.id();
    const MOVED: u32 = 256;

    let legacy_dir = tempfile::tempdir().unwrap();
    let legacy = EngineService::new_with_plugin_exclusions(
        CommandBus::new(project.clone()),
        media.clone(),
        64,
        legacy_dir.path(),
        vec![],
    )
    .unwrap();
    let legacy_graph = legacy.runtime.published_graph_for_test();
    let (_, legacy_before) = legacy_graph.track_latency_plan(id).unwrap();
    assert!(legacy_graph.add_sandbox_child_delay_for_test(instance, MOVED));
    assert!(legacy_graph.plugin_health().iter().all(|h| !h.latency_replan_required));
    assert_eq!(
        legacy_graph.track_latency_plan(id).unwrap().1,
        legacy_before + MOVED,
        "Legacy re-plans in place"
    );
    drop(legacy_graph);
    legacy.shutdown().unwrap();

    let dir = tempfile::tempdir().unwrap();
    let mut service = music(project, media, dir.path());
    let revision = service.revision();
    let graph = service.runtime.published_graph_for_test();
    let generation = graph.generation();
    let (_, before) = graph.track_latency_plan(id).unwrap();
    assert_eq!(before, legacy_before, "both engines plan the READY latency");
    let chain_of = |graph: &CompiledGraph| {
        graph
            .offline_processors(None)
            .into_iter()
            .find(|(candidate, _)| *candidate == instance)
            .map(|(_, chain)| chain)
            .expect("the sandbox instance is compiled")
    };
    let live = chain_of(&graph);
    assert_eq!(service.replan_music_latency_if_needed().ok(), Some(false));
    assert!(graph.add_sandbox_child_delay_for_test(instance, MOVED));
    assert!(
        graph
            .plugin_health()
            .iter()
            .any(|h| h.instance_id == instance && h.latency_replan_required)
    );
    assert_eq!(graph.track_latency_plan(id).unwrap().1, before, "prepared plan is immutable");
    drop(graph);
    assert_eq!(service.replan_music_latency_if_needed().ok(), Some(true));
    let replanned = service.runtime.published_graph_for_test();
    assert!(replanned.generation() > generation);
    assert_eq!(replanned.track_latency_plan(id).unwrap().1, before + MOVED);
    assert!(replanned.plugin_health().iter().all(|h| !h.latency_replan_required));
    assert!(
        Arc::ptr_eq(&chain_of(&replanned), &live),
        "the live instance is reused, not replaced"
    );
    drop(replanned);
    assert_eq!(service.replan_music_latency_if_needed().ok(), Some(false));
    assert_eq!(service.revision(), revision, "a re-plan is not a project edit");
    service.shutdown().unwrap();
}

fn music(project: Project, media: PlaybackMedia, dir: &std::path::Path) -> EngineService {
    EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        media,
        64,
        dir,
        vec![],
    )
    .expect("Music must admit the actual prepared foreign capabilities")
}

#[test]
fn music_foreign_self_clap_public_render_and_callback() {
    let (project, media, instance) = m1_self_clap_fixture();
    let dir = tempfile::tempdir().unwrap();
    let mut service = music(project, media, dir.path());
    assert_eq!(service.live_clap_instances(), vec![instance]);
    let rendered = service
        .render_current(0, M1_SELF_CLAP_FRAMES as u64)
        .unwrap();
    assert!(rendered.warnings.is_empty(), "{:?}", rendered.warnings);
    let expected = m1_self_clap_reference(0, M1_SELF_CLAP_FRAMES);
    m1_self_clap_callback_check(&rendered.samples, &expected, M1_SELF_CLAP_FRAMES);
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut output = vec![0.0; M1_SELF_CLAP_FRAMES * 2];
    assert_no_alloc::assert_no_alloc(|| {
        for block in output.chunks_mut(74) {
            rt.process(block);
        }
    });
    m1_self_clap_callback_check(&output, &expected, M1_SELF_CLAP_FRAMES);
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
#[ignore = "requires owned float-plugin-host and native macOS Apple AU components"]
fn music_foreign_apple_au_effect_public_insert() {
    let (base, media, _) = m1_self_clap_fixture();
    let track = base.tracks()[0].clone();
    let audio = track.id();
    let project = Project::new(
        base.meta().clone(),
        vec![
            Track::from_parts(
                audio,
                track.kind(),
                track.name(),
                track.clips().to_vec(),
                vec![],
                vec![],
                TrackMixState::default(),
            ),
            base.tracks()[1].clone(),
        ],
        base.mixer().clone(),
        base.pool().to_vec(),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut service = music(project, media, dir.path());
    service
        .apply_batch(
            Batch::new(
                "native Apple AU",
                vec![Command::InsertEffect(float_core::InsertEffect {
                    track: audio,
                    instance: InstanceId::from_uuid(uuid::Uuid::from_u128(0xf011)),
                    plugin_id: "au:aufx:lpas:appl".into(),
                    at: 0,
                })],
            ),
            service_user_context(
                1,
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
            ),
        )
        .unwrap();
    let rendered = service
        .render_current(0, M1_SELF_CLAP_FRAMES as u64)
        .unwrap();
    assert!(rendered.samples.iter().all(|v| v.is_finite()));
    assert!(rendered.samples.iter().any(|v| v.abs() > 1e-5));
    assert!(
        rendered
            .warnings
            .iter()
            .all(|w| w.code == "plugin_load_readiness_unverified"),
        "{:?}",
        rendered.warnings
    );
    let live = service.runtime.published_graph_for_test();
    let foreign = live.offline_processors(None);
    assert_eq!(foreign.len(), 1);
    assert!(foreign[0].1.is_cross_process());
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut callback = [0.0; 256];
    let mut audible = false;
    for _ in 0..8 {
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut callback));
        audible |= callback.iter().any(|v| v.abs() > 1e-5);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(audible, "actual AU callback must sound");
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 16);
    service
        .apply_batch(
            Batch::new(
                "adopt actual AU",
                vec![Command::RenameTrack(float_core::RenameTrack {
                    track: audio,
                    name: "AU retained".into(),
                })],
            ),
            service_user_context(2, policy.clone()).with_confirmation(true),
        )
        .unwrap();
    service.undo(&policy, true).unwrap();
    service.redo(&policy, true).unwrap();
    let candidate = service.runtime.published_graph_for_test();
    assert!(Arc::ptr_eq(
        &foreign[0].1,
        &candidate.offline_processors(None)[0].1
    ));
    assert_no_alloc::assert_no_alloc(|| rt.process(&mut callback));
    assert!(!foreign[0].1.accepts_midi(), "Apple lowpass has no MIDI input");
    for enabled in [false, true] {
        let cursor = service.transport().position();
        service.apply_batch(
            Batch::new("native AU bypass", vec![Command::SetEffectEnabled(float_core::SetEffectEnabled {
                instance: foreign[0].0,
                enabled,
            })]),
            service_user_context(3, policy.clone()).with_confirmation(true),
        ).unwrap();
        let toggled = service.runtime.published_graph_for_test();
        assert!(Arc::ptr_eq(&foreign[0].1, &toggled.offline_processors(None)[0].1));
        assert!(live.retains_foreign_bypass_state_for_test(&toggled),
            "exact DSP, stage/FIFO, dry delay and rendering lease must be retained");
        assert_eq!(service.transport().position(), cursor);
        for _ in 0..12 {
            assert_no_alloc::reset_violation_count();
            assert_no_alloc::assert_no_alloc(|| rt.process(&mut callback));
            assert_eq!(assert_no_alloc::violation_count(), 0);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    drop(candidate);
    assert!(live.kill_sandbox_child_for_test(foreign[0].0));
    assert!(
        live.plugin_health()
            .iter()
            .any(|p| p.health == float_plugin_sandbox::PluginHealth::Crashed)
    );
    for _ in 0..4 {
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut callback));
        assert!(callback.iter().all(|v| v.is_finite()));
    }
    drop(rt);
    drop(foreign);
    drop(live);
    service.shutdown().unwrap();
}
