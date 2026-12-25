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
    let (after, new) = render(&cache, bus.project(), true);
    assert!(old.same_processor(&new));
    assert!(after == expected, "released gain differs from fresh");
    let (again, retained) = render(&cache, bus.project(), false);
    assert!(new.same_processor(&retained));
    assert!(again == expected);
}
