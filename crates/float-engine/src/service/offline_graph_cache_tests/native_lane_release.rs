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

fn set(instance: InstanceId, key: &str, value: f64) -> Command {
    Command::SetEffectParam(float_core::SetEffectParam {
        instance,
        param_id: key.into(),
        value,
    })
}
fn fixture() -> (EngineService, InstanceId) {
    let (project, media, id) = offline_alignment_fixture(true);
    (
        EngineService::new_with_compiler(
            CommandBus::new(project),
            media,
            16,
            GraphCompiler::new().with_max_block_frames(128),
            false,
        )
        .unwrap(),
        id,
    )
}
fn apply(s: &mut EngineService, commands: Vec<Command>) {
    s.apply_batch(Batch::new("edit", commands), lane_context())
        .unwrap();
}
#[test]
fn native_lane_new_key_preserves_processor_through_history() {
    let (mut s, id) = fixture();
    apply(&mut s, vec![lane_command(id, "gain", Some(0.25))]);
    let editor = s.runtime.native_plugin_editor(id).unwrap();
    apply(
        &mut s,
        vec![lane_command(id, "gain", None), set(id, "gain", 0.25)],
    );
    let same =
        |s: &EngineService| editor.same_processor(&s.runtime.native_plugin_editor(id).unwrap());
    assert!(same(&s));
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 16);
    s.undo(&policy, false).unwrap();
    assert!(same(&s));
    s.redo(&policy, false).unwrap();
    assert!(same(&s));
}
#[test]
fn native_lane_release_partial_export_with_override() {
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
    {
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
    {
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
        "child={} base={} lane={}",
        old.chain.has_child_process(),
        expected.iter().copied().fold(0., f32::max),
        wet.iter().copied().fold(0., f32::max)
    );
    if child {
        assert!(old.chain.has_child_process());
    }
    let base_gain = 0.5;
    assert_eq!(expected.iter().copied().fold(0., f32::max), base_gain);
    assert_eq!(wet.iter().copied().fold(0., f32::max), 0.25);
    {
        // Cancel with a point still in the unpublished packet.
        let cancelled = AtomicBool::new(false);
        let result = with_offline_graph_cancellable(
            &cache,
            &compiler,
            bus.project(),
            &media,
            (1, 0..i64::MAX),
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
    let (after, new) = render(&cache, bus.project(), true);
    assert!(old.same_processor(&new));
    assert!(after == expected, "released gain differs from fresh");
    let (again, retained) = render(&cache, bus.project(), false);
    assert!(new.same_processor(&retained));
    assert!(again == expected);
}
#[test]
fn native_lane_clear_freezes_proposal_and_history() {
    let (mut s, id) = fixture();
    let mut end = lane_command(id, "gain", Some(0.9));
    if let Command::AddAutomationPoint(c) = &mut end {
        c.at = float_core::ClipPlacement::Musical {
            start: float_core::BeatTick::new(float_core::TICKS_PER_QUARTER).unwrap(),
        };
    }
    apply(
        &mut s,
        vec![set(id, "0", 0.6), lane_command(id, "gain", Some(0.25)), end],
    );
    let c = lane_context();
    let d = s
        .propose_batch(
            Batch::new("freeze", vec![lane_command(id, "gain", None)]),
            ApplyContext::propose(c.actor().clone(), c.timestamp(), c.policy().clone()),
        )
        .unwrap();
    let value = |p: &Project| {
        let e = clap_edit_effect(p, id).unwrap();
        assert_eq!(e.params().len(), 1);
        e.params()["0"]
    };
    assert_eq!(value(d.project()), 0.25);
    assert_eq!(value(s.project()), 0.6);
    assert_eq!(d.batch().commands.len(), 2);
    let mut rt = s.take_rt_processor().unwrap();
    s.transport().seek(96000);
    rt.process(&mut [0.; 256]);
    assert_eq!(s.transport().position(), 96000);
    apply(&mut s, d.batch().commands.clone());
    assert_eq!(value(s.project()), 0.25);
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 16);
    s.undo(&policy, false).unwrap();
    assert_eq!(value(s.project()), 0.6);
    s.redo(&policy, false).unwrap();
    assert_eq!(value(s.project()), 0.25);
}
#[test]
fn native_lane_delete_only_last_and_respect_later_edits() {
    let (mut s, id) = fixture();
    let point = lane_command(id, "gain", Some(0.25));
    let clear = lane_command(id, "gain", None);
    apply(&mut s, vec![point.clone()]);
    apply(&mut s, vec![clear.clone(), point]);
    assert!(
        clap_edit_effect(s.project(), id)
            .unwrap()
            .params()
            .is_empty()
    );
    let expected = s.project().tracks()[0].automation()[0].points()[0];
    apply(
        &mut s,
        vec![Command::DeleteAutomationPoint(
            float_core::DeleteAutomationPoint {
                target: format!("{}:gain", id.as_uuid()),
                point_index: 0,
                expected,
            },
        )],
    );
    assert_eq!(
        clap_edit_effect(s.project(), id).unwrap().params()["gain"],
        0.25
    );
    apply(
        &mut s,
        vec![
            lane_command(id, "gain", Some(0.1)),
            clear,
            set(id, "gain", 0.7),
        ],
    );
    assert_eq!(
        clap_edit_effect(s.project(), id).unwrap().params()["gain"],
        0.7
    );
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
        effect.set_param("51696".into(), 0.5);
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
        blocks(20);
        let reference = wav(&mut service, "reference");
        let mut end = lane_command(instance, "51696", Some(0.1));
        if let Command::AddAutomationPoint(c) = &mut end {
            c.at = float_core::ClipPlacement::Musical {
                start: float_core::BeatTick::new(float_core::TICKS_PER_QUARTER / 2).unwrap(),
            };
        }
        apply(
            &mut service,
            vec![lane_command(instance, "51696", Some(0.5)), end],
        );
        blocks(20);
        let automated = wav(&mut service, "automated");
        assert!(peak(&reference) > 0.07 && peak(&automated[30000..]) < 0.01);
        let before = service.runtime.native_plugin_editor(instance).unwrap();
        apply(&mut service, vec![lane_command(instance, "51696", None)]);
        blocks(20);
        assert!(before.same_processor(&service.runtime.native_plugin_editor(instance).unwrap()));
        let actual = wav(&mut service, "clear");
        assert_eq!(&actual[..256], &reference[..256]);
        assert!(actual == reference, "export differs from constant volume");
    }
}
#[test]
fn native_lane_transition_is_not_a_general_key_change() {
    let (mut s, id) = fixture();
    let before = s.project().clone();
    let chain = s.runtime.native_plugin_editor(id).unwrap().chain;
    apply(&mut s, vec![set(id, "gain", 0.5)]);
    let plan = |a: &Project, b: &Project| {
        plan_native_releases(a, |_| false, b, |_| Some(chain.clone())).native
    };
    assert!(plan(&before, s.project()).is_empty());
    assert!(plan(s.project(), &before).is_empty());
    apply(&mut s, vec![lane_command(id, "gain", Some(0.25))]);
    let automated = s.project().clone();
    apply(
        &mut s,
        vec![lane_command(id, "gain", None), set(id, "1", 0.4)],
    );
    assert!(plan(&automated, s.project()).is_empty());
}
#[test]
fn native_lane_multiple_deletes_freeze_last_point_and_fail_atomically() {
    let (mut s, id) = fixture();
    let mut end = lane_command(id, "gain", Some(0.7));
    if let Command::AddAutomationPoint(c) = &mut end {
        c.at = float_core::ClipPlacement::Musical {
            start: float_core::BeatTick::new(480).unwrap(),
        };
    }
    apply(&mut s, vec![lane_command(id, "gain", Some(0.25)), end]);
    let deletes = s.project().tracks()[0].automation()[0]
        .points()
        .iter()
        .map(|&expected| {
            Command::DeleteAutomationPoint(float_core::DeleteAutomationPoint {
                target: format!("{}:gain", id.as_uuid()),
                point_index: 0,
                expected,
            })
        })
        .collect::<Vec<_>>();
    let mut bad = deletes.clone();
    bad.push(deletes[0].clone());
    assert!(
        s.apply_batch(Batch::new("bad", bad), lane_context())
            .is_err()
    );
    assert_eq!(s.project().tracks()[0].automation()[0].points().len(), 2);
    apply(&mut s, deletes);
    assert_eq!(
        clap_edit_effect(s.project(), id).unwrap().params()["gain"],
        0.7
    );
}
#[test]
fn native_lane_capture_crosses_generated_alias_only() {
    for (explicit, initial) in [
        (false, None),
        (false, Some(0.6)),
        (false, Some(0.25)),
        (true, Some(0.25)),
    ] {
        let (mut s, id) = fixture();
        if let Some(v) = initial {
            apply(&mut s, vec![set(id, "0", v)]);
        }
        apply(&mut s, vec![lane_command(id, "gain", Some(0.25))]);
        let mut commands = vec![lane_command(id, "gain", None)];
        if explicit {
            commands.push(set(id, "0", 0.25));
        }
        if !explicit && initial.is_none() {
            let batch = s
                .freeze_lanes(Batch::new("approve", commands), &lane_context())
                .unwrap();
            let ctx = lane_context().frozen(batch.commands[1..].to_vec());
            s.apply_batch(batch, ctx).unwrap();
        } else {
            apply(&mut s, commands);
        }
        s.bus
            .apply_plugin_state_maintenance(
                Batch::new(
                    "capture",
                    vec![Command::LoadPluginPreset(LoadPluginPreset {
                        instance: id,
                        preset_ref: "vendor-state".into(),
                        clear_parameter_overrides: true,
                    })],
                ),
                lane_context(),
            )
            .unwrap();
        s.bus
            .undo(
                &CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
                false,
            )
            .unwrap();
        assert_eq!(
            clap_edit_effect(s.project(), id)
                .unwrap()
                .state_ref()
                .is_some(),
            !explicit
        );
        if initial.is_some() && !explicit {
            let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
            s.bus.undo(&policy, false).unwrap(); // before adding the lane
            assert!(
                clap_edit_effect(s.project(), id)
                    .unwrap()
                    .state_ref()
                    .is_some()
            );
            s.bus.undo(&policy, false).unwrap(); // before the user's own write
            assert!(
                clap_edit_effect(s.project(), id)
                    .unwrap()
                    .state_ref()
                    .is_none()
            );
        }
    }
}
#[test]
fn native_lane_frozen_preview_and_invalid_commit() {
    let (mut s, id) = fixture();
    apply(&mut s, vec![lane_command(id, "gain", Some(0.4))]);
    let batch = Batch::new("clear", vec![lane_command(id, "gain", None)]);
    assert_eq!(
        s.freeze_lanes(batch.clone(), &lane_context().frozen(vec![]))
            .unwrap()
            .commands
            .len(),
        1
    );
    let mut bad = batch;
    let write = set(id, "gain", 7.);
    bad.commands.push(write.clone());
    let ctx = lane_context().frozen(vec![write]);
    assert!(matches!(
        s.apply_batch(bad, ctx),
        Err(EngineServiceError::GraphPublicationConflict)
    ));
    assert_eq!(s.project().tracks()[0].automation()[0].points().len(), 1);
}
#[test]
fn native_lane_bypass_retains_child() {
    let (mut s, id) = fixture();
    apply(&mut s, vec![lane_command(id, "gain", Some(0.25))]);
    let old = s.runtime.native_plugin_editor(id).unwrap();
    apply(
        &mut s,
        vec![
            lane_command(id, "gain", None),
            Command::SetEffectEnabled(float_core::SetEffectEnabled {
                instance: id,
                enabled: false,
            }),
        ],
    );
    assert!(old.same_processor(&s.runtime.native_plugin_editor(id).unwrap()));
}
#[test]
fn native_lane_preset_cancels_write() {
    let (mut s, id) = fixture();
    apply(&mut s, vec![lane_command(id, "gain", Some(0.25))]);
    let b = s
        .freeze_lanes(
            Batch::new(
                "preset",
                vec![
                    lane_command(id, "gain", None),
                    Command::LoadPluginPreset(LoadPluginPreset {
                        instance: id,
                        preset_ref: "vendor-state".into(),
                        clear_parameter_overrides: true,
                    }),
                ],
            ),
            &lane_context(),
        )
        .unwrap();
    assert_eq!(b.commands.len(), 2);
}
#[test]
fn native_lane_missing_child_clears_without_writing() {
    let (project, media, id) = offline_alignment_fixture(true);
    let compiler =
        GraphCompiler::new().with_disabled_plugins(["vst3:dev.floatdaw.sandbox-gain-test".into()]);
    let mut s =
        EngineService::new_with_compiler(CommandBus::new(project), media, 16, compiler, false)
            .unwrap();
    assert!(s.runtime.native_plugin_editor(id).is_none());
    apply(&mut s, vec![lane_command(id, "gain", Some(0.25))]);
    // The same clear, reviewed while the processor was present, must fail atomically.
    let write = set(id, "gain", 0.25);
    let shown = Batch::new("shown", vec![lane_command(id, "gain", None), write.clone()]);
    let ctx = lane_context().frozen(vec![write]);
    assert!(matches!(
        s.apply_batch(shown, ctx),
        Err(EngineServiceError::GraphPublicationConflict)
    ));
    assert_eq!(s.project().tracks()[0].automation()[0].points().len(), 1);
    apply(&mut s, vec![lane_command(id, "gain", None)]);
    assert!(
        clap_edit_effect(s.project(), id)
            .unwrap()
            .params()
            .is_empty()
    );
}
#[test]
fn native_lane_invalid_value_not_written() {
    let (s, id) = fixture();
    let b = s
        .freeze_lanes(
            Batch::new(
                "invalid",
                vec![
                    lane_command(id, "gain", Some(7.)),
                    lane_command(id, "gain", None),
                ],
            ),
            &lane_context(),
        )
        .unwrap();
    assert_eq!(b.commands.len(), 2);
}
#[test]
fn native_lane_delivered_once_including_history() {
    let (mut s, id) = fixture();
    apply(
        &mut s,
        vec![set(id, "gain", 0.6), lane_command(id, "gain", Some(0.25))],
    );
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
    FOREIGN_WRITES.set(0);
    apply(&mut s, vec![lane_command(id, "gain", None)]);
    assert_eq!(FOREIGN_WRITES.get(), 0, "clear");
    s.undo(&policy, false).unwrap();
    assert_eq!(FOREIGN_WRITES.get(), 0, "undo");
    s.redo(&policy, false).unwrap();
    assert_eq!(FOREIGN_WRITES.get(), 0, "redo");
}
#[test]
fn grouped_history_does_not_carry_its_own_write_over_capture() {
    let (mut s, id) = fixture();
    let track = s.project().tracks()[0].id();
    let turn = || {
        lane_context().with_undo_group(Some(float_core::UndoGroup {
            id: uuid::Uuid::from_u128(7),
            label: "turn".into(),
        }))
    };
    apply(&mut s, vec![set(id, "gain", 0.3)]);
    s.bus
        .apply_batch(
            Batch::new(
                "mix",
                vec![Command::SetTrackParam(float_core::SetTrackParam {
                    track,
                    value: float_core::TrackParam::Volume(float_core::Db::new(-1.).unwrap()),
                })],
            ),
            turn(),
        )
        .unwrap();
    s.bus
        .apply_plugin_state_maintenance(
            Batch::new(
                "capture",
                vec![Command::LoadPluginPreset(LoadPluginPreset {
                    instance: id,
                    preset_ref: "captured".into(),
                    clear_parameter_overrides: true,
                })],
            ),
            lane_context(),
        )
        .unwrap();
    s.bus
        .apply_batch(Batch::new("edit", vec![set(id, "gain", 0.7)]), turn())
        .unwrap();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
    for undo in [true, false] {
        let result = if undo {
            s.bus.undo(&policy, true)
        } else {
            s.bus.redo(&policy, true)
        }
        .unwrap();
        let actual = clap_edit_effect(s.project(), id)
            .unwrap()
            .params()
            .get("gain")
            .copied();
        assert_eq!(actual, (!undo).then_some(0.7));
        let changes = result.structured_diff().changes();
        assert_eq!(changes.len(), 2);
        assert_eq!(
            changes[usize::from(!undo)].after,
            actual.map(float_core::DiffValue::EffectParam)
        );
    }
}
fn capture_knob(s: &mut EngineService, id: InstanceId, path: &Path) {
    let simulate_failure = clap_edit_effect(s.project(), id)
        .unwrap()
        .params()
        .contains_key("6");
    let chain = s.runtime.native_plugin_editor(id).unwrap().chain;
    assert!(chain.acknowledge_editor_external_state_change(0));
    let token = chain.editor_capture_token_after_settlement().unwrap();
    assert!(token.requires_authoritative_commit());
    let captured = crate::graph::ExternalPluginStateCapture {
        states: vec![(id, 0.8f64.to_le_bytes().to_vec())],
        failed_instances: vec![],
        no_clap_state: Vec::new(),
        sandbox_boundaries: vec![crate::graph::CapturedSandboxBoundary {
            instance: id,
            chain,
            token,
            readings: [
                (0, Ok(Some(0.8))),
                (1, Ok(Some(0.7))),
                (2, Ok(Some(f64::from(0.3_f32)))),
                (3, Ok(None)),
                (4, Ok(Some(1e100))),
                (5, Ok(Some(f64::NAN))),
            ]
            .into_iter()
            .chain(simulate_failure.then_some((6, Err(()))))
            .collect(),
        }],
    };
    let failed = s
        .persist_captured_live_plugin_states(path, &captured)
        .unwrap();
    assert_eq!(failed, if simulate_failure { vec![id] } else { vec![] });
    float_persist::save_project(path, s.project(), s.bus.revision(), "capture").unwrap();
}
#[test]
fn native_lane_unreadable_override_keeps_child_across_history() {
    for unrelated in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (project, media, id) = offline_alignment_fixture(true);
        let track = project.tracks()[0].id();
        let mut s = EngineService::new_with_compiler(
            CommandBus::new(project),
            media,
            16,
            GraphCompiler::with_project_dir(dir.path()).with_max_block_frames(128),
            false,
        )
        .unwrap();
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
        if !unrelated {
            apply(&mut s, vec![set(id, "3", 0.6)]);
        }
        apply(&mut s, vec![lane_command(id, "3", Some(0.25))]);
        apply(&mut s, vec![lane_command(id, "3", None)]);
        if unrelated {
            apply(
                &mut s,
                vec![Command::SetTrackParam(float_core::SetTrackParam {
                    track,
                    value: float_core::TrackParam::Volume(float_core::Db::new(-1.).unwrap()),
                })],
            );
        }
        let mut rt = s.take_rt_processor().unwrap();
        let editor = s.runtime.native_plugin_editor(id).unwrap();
        let mut pump = || {
            for _ in 0..20 {
                rt.process(&mut [0.; 256]);
                thread::sleep(Duration::from_millis(3));
            }
        };
        pump();
        capture_knob(&mut s, id, dir.path());
        assert!(
            !clap_edit_effect(s.project(), id)
                .unwrap()
                .params()
                .contains_key("3")
        );
        for undo in if unrelated {
            vec![true, true, false, false]
        } else {
            vec![true, false]
        } {
            if undo {
                s.undo(&policy, false).unwrap();
            } else {
                s.redo(&policy, false).unwrap();
            }
            pump();
            assert!(
                s.runtime
                    .native_plugin_editor(id)
                    .is_some_and(|now| editor.same_processor(&now)),
                "unrelated={unrelated} undo={undo}"
            );
        }
        assert_eq!(
            clap_edit_effect(s.project(), id).unwrap().params()["3"],
            0.25
        );
    }
}
#[test]
fn native_lane_editor_readback() {
    let (mut s, id) = fixture();
    let dir = tempfile::tempdir().unwrap();
    let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
    apply(
        &mut s,
        (0..8).map(|i| set(id, &i.to_string(), 0.3)).collect(),
    );
    apply(&mut s, vec![lane_command(id, "gain", Some(0.25))]);
    let mut rt = s.take_rt_processor().unwrap();
    for _ in 0..20 {
        rt.process(&mut [0.; 256]);
        thread::sleep(Duration::from_millis(3));
    }
    capture_knob(&mut s, id, dir.path());
    let check = |s: &EngineService| {
        let p = clap_edit_effect(s.project(), id).unwrap().params();
        assert_eq!(p["0"], 0.3, "active lane alias");
        assert_eq!(p["1"], 0.7, "edited");
        assert!(!p.contains_key("3"), "unknown parameter must defer to blob");
        for key in ["2", "4", "5", "6", "7"] {
            assert_eq!(p[key], 0.3, "unchanged, invalid or non-finite: {key}");
        }
    };
    check(&s);
    s.bus.undo(&policy, false).unwrap();
    check(&s);
    s.bus.redo(&policy, false).unwrap();
    check(&s);
}
#[test]
fn native_lane_edit_read_deadline_and_autosave_do_not_consume_live_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let (project, media, id) = offline_alignment_fixture(true);
    let mut s = EngineService::new_with_compiler(
        CommandBus::new(project),
        media,
        16,
        GraphCompiler::with_project_dir(dir.path()).with_max_block_frames(128),
        false,
    )
    .unwrap();
    apply(&mut s, vec![set(id, "gain", 0.35)]);
    let mut rt = s.take_rt_processor().unwrap();
    let c = s.runtime.native_plugin_editor(id).unwrap().chain;
    if !c.is_cross_process() {
        return;
    }
    for _ in 0..20 {
        rt.process(&mut [0.; 256]);
        thread::sleep(Duration::from_millis(3));
    }
    assert!(c.acknowledge_editor_external_state_change(0));
    {
        let (_guard, _control, cap) = s
            .runtime
            .capture_plugin_states_for_edit(
                s.project(),
                &[],
                &[id],
                Some(Instant::now() + Duration::from_millis(500)),
            )
            .unwrap();
        assert_eq!(cap.sandbox_boundaries[0].readings[&0], Err(()));
        s.persist_captured_live_plugin_states(dir.path(), &cap)
            .unwrap();
        s.finish_edit_capture(&cap);
        assert!(
            c.editor_capture_token_after_settlement()
                .unwrap()
                .requires_authoritative_commit()
        );
    }
    s.autosave_project(dir.path(), "auto", 1, 2).unwrap();
    assert_eq!(
        clap_edit_effect(s.project(), id).unwrap().params()["gain"],
        0.35
    );
    s.save_project(dir.path(), "manual").unwrap();
    assert!(
        clap_edit_effect(s.project(), id)
            .unwrap()
            .params()
            .is_empty()
    );
}
#[test]
fn native_lane_duplicate_keeps_pending_editor_mark() {
    let dir = tempfile::tempdir().unwrap();
    let (project, media, id) = offline_alignment_fixture(true);
    let track = project.tracks()[0].id();
    let mut s = EngineService::new_with_compiler(
        CommandBus::new(project),
        media,
        16,
        GraphCompiler::with_project_dir(dir.path()).with_max_block_frames(128),
        false,
    )
    .unwrap();
    apply(
        &mut s,
        vec![set(id, "1", 0.3), lane_command(id, "gain", Some(0.25))],
    );
    let mut rt = s.take_rt_processor().unwrap();
    for _ in 0..20 {
        rt.process(&mut [0.; 256]);
        thread::sleep(Duration::from_millis(3));
    }
    let chain = s.runtime.native_plugin_editor(id).unwrap().chain;
    assert!(chain.acknowledge_editor_external_state_change(0));
    apply(&mut s, vec![lane_command(id, "gain", None)]);
    apply(
        &mut s,
        vec![Command::DuplicateTracks(float_core::DuplicateTracks {
            tracks: vec![track],
            seed: uuid::Uuid::from_u128(77),
            include_clips: false,
        })],
    );
    let token = chain.editor_capture_token_after_settlement().unwrap();
    assert!(token.native_restore_pending());
    assert!(token.requires_authoritative_commit());
}
#[test]
fn native_lane_pending_capture() {
    for later in [false, true] {
        let (mut s, id) = fixture();
        let dir = tempfile::tempdir().unwrap();
        apply(&mut s, vec![lane_command(id, "gain", Some(0.25))]);
        let mut rt = s.take_rt_processor().unwrap();
        for _ in 0..20 {
            rt.process(&mut [0.; 256]);
            thread::sleep(Duration::from_millis(3));
        }
        let mut commands = vec![lane_command(id, "gain", None)];
        if later {
            commands.push(set(id, "gain", 0.6));
        }
        apply(&mut s, commands);
        capture_knob(&mut s, id, dir.path());
        let saved = float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap();
        assert_eq!(
            clap_edit_effect(saved.project(), id)
                .unwrap()
                .params()
                .get("gain"),
            Some(&if later { 0.6 } else { 0.25 })
        );
    }
}
#[test]
fn native_lane_window_capture_history() {
    for (undo_first, extra) in [(false, false), (true, false), (false, true), (true, true)] {
        let (mut s, id) = fixture();
        let dir = tempfile::tempdir().unwrap();
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
        apply(&mut s, vec![set(id, "gain", 0.6)]);
        apply(&mut s, vec![lane_command(id, "gain", Some(0.25))]);
        apply(&mut s, vec![lane_command(id, "gain", None)]);
        if extra {
            apply(&mut s, vec![lane_command(id, "1", Some(0.2))]);
        }
        if undo_first {
            s.undo(&policy, false).unwrap();
        }
        let mut rt = s.take_rt_processor().unwrap();
        for _ in 0..20 {
            rt.process(&mut [0.; 256]);
            thread::sleep(Duration::from_millis(3));
        }
        capture_knob(&mut s, id, dir.path());
        let saved = float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap();
        let e = clap_edit_effect(saved.project(), id).unwrap();
        assert_eq!(
            e.params()["gain"],
            if undo_first && !extra { 0.6 } else { 0.8 }
        );
        assert_eq!(
            float_persist::load_plugin_state(dir.path(), e.state_ref().unwrap()).unwrap(),
            0.8f64.to_le_bytes()
        );
        if extra {
            if undo_first {
                s.bus.redo(&policy, false).unwrap();
                assert_eq!(
                    clap_edit_effect(s.project(), id).unwrap().params()["gain"],
                    0.8
                );
            }
            s.bus.undo(&policy, false).unwrap();
            assert_eq!(
                clap_edit_effect(s.project(), id).unwrap().params()["gain"],
                0.8
            );
        }
        if !undo_first || extra {
            s.bus.undo(&policy, false).unwrap();
            assert_eq!(
                s.project().tracks()[0].automation()[0].points()[0].value,
                0.25
            );
            assert_eq!(
                clap_edit_effect(s.project(), id).unwrap().params()["gain"],
                0.6
            );
            s.bus.redo(&policy, false).unwrap();
            assert_eq!(
                clap_edit_effect(s.project(), id).unwrap().params()["gain"],
                0.25
            );
            s.bus.undo(&policy, false).unwrap();
            s.bus.undo(&policy, false).unwrap();
            assert_eq!(
                clap_edit_effect(s.project(), id).unwrap().params()["gain"],
                0.6
            );
            s.bus.redo(&policy, false).unwrap();
        }
        s.bus.redo(&policy, false).unwrap();
        assert_eq!(
            clap_edit_effect(s.project(), id).unwrap().params()["gain"],
            0.25
        );
    }
}
