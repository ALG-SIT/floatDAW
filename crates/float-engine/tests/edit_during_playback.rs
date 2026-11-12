//! Playback edit regressions with real subprocess ownership.
use float_core::*;
use float_engine::{EngineService, PlaybackMedia};
use float_plugin_sandbox::{SandboxGainChain, SandboxQuiescenceTestGate};
use std::time::Duration;

fn context() -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(1),
        CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 256),
    )
    .with_confirmation(true)
}

#[test]
fn invalid_final_helper_receipt_rejects_edit_without_stranding_playback() {
    assert!(
        std::path::Path::new(
            &std::env::var("FLOAT_PLUGIN_HOST")
                .expect("build float-plugin-host and set FLOAT_PLUGIN_HOST")
        )
        .is_file()
    );
    let dir = tempfile::tempdir().unwrap();
    let gate = SandboxQuiescenceTestGate::new().unwrap();
    gate.release();
    SandboxGainChain::set_quiescence_test_gate_path_for_test(Some(gate.path()));
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            SandboxGainChain::set_quiescence_test_gate_path_for_test(None);
        }
    }
    let reset = Reset;
    let track = TrackId::from_uuid(uuid::Uuid::from_u128(1));
    let master = TrackId::from_uuid(uuid::Uuid::from_u128(2));
    let effect = EffectInstance::new(
        InstanceId::from_uuid(uuid::Uuid::from_u128(3)),
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-quiescence-test".into(),
        },
        "fixture",
        0,
    );
    let project = Project::new(
        ProjectMeta::new(
            12,
            ProjectId::from_uuid(uuid::Uuid::new_v4()),
            48000,
            TempoMap::constant(48000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![
            Track::from_parts(
                track,
                TrackKind::Audio,
                "Source",
                vec![],
                vec![effect],
                vec![],
                TrackMixState::default(),
            ),
            Track::new(master, TrackKind::Master, "Master"),
        ],
        MixerState::new(Some(master)),
        vec![],
    )
    .unwrap();
    let mut service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        PlaybackMedia::new(),
        64,
        dir.path(),
        vec![],
    )
    .unwrap();
    drop(reset);
    assert_eq!(
        service.snapshot().plugin_health().len(),
        1,
        "fixture must not degrade"
    );
    let mut rt = service.take_rt_processor().unwrap();
    let transport = service.transport();
    assert!(transport.play());
    for _ in 0..10 {
        rt.process(&mut [0.0; 256]);
        std::thread::sleep(Duration::from_millis(20));
    }
    gate.corrupt_next_output_stream_epoch_for_test();
    rt.process(&mut [0.0; 256]);
    std::thread::sleep(Duration::from_millis(20));
    let before = service.project().clone();
    let revision = service.revision();
    let generation = service.activation_status().published_generation;
    let result = service.apply_batch(
        Batch::new(
            "structural edit",
            vec![Command::AddTrack(AddTrack {
                id: TrackId::from_uuid(uuid::Uuid::from_u128(4)),
                kind: TrackKind::Audio,
                name: "New".into(),
            })],
        ),
        context(),
    );
    assert!(
        matches!(
            result,
            Err(float_engine::EngineServiceError::GraphActivationRecoveryRequired)
        ),
        "an invalid final receipt must be rejected before committing: {result:?}"
    );
    assert_eq!(service.project(), &before);
    assert_eq!(service.revision(), revision);
    assert_eq!(service.activation_status().published_generation, generation);
    let position = transport.position();
    for _ in 0..5 {
        rt.process(&mut [0.0; 256]);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        transport.position() > position,
        "rejected edit must reopen the old helper"
    );
    // A subsequent healthy structural edit must still commit and adopt.
    service
        .apply_batch(
            Batch::new(
                "retry",
                vec![Command::AddTrack(AddTrack {
                    id: TrackId::from_uuid(uuid::Uuid::from_u128(4)),
                    kind: TrackKind::Audio,
                    name: "New".into(),
                })],
            ),
            context(),
        )
        .unwrap();
    rt.process(&mut [0.0; 256]);
    assert_eq!(
        service.activation_status().callback_active_generation,
        Some(service.activation_status().published_generation)
    );
    let policy = context().policy().clone();
    service.undo(&policy, true).unwrap();
    rt.process(&mut [0.0; 256]);
    std::thread::sleep(Duration::from_millis(20));
    service.redo(&policy, true).unwrap();
    rt.process(&mut [0.0; 256]);
    transport.stop();
    service.save_project(dir.path(), "edit-rejection").unwrap();
    service.render_current(0, 256).unwrap();
    assert!(!transport.plugin_state_capture_active());
    assert!(transport.play());
    let position = transport.position();
    rt.process(&mut [0.0; 256]);
    assert!(transport.position() > position);
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
#[ignore = "requires a disposable FLOAT_EDIT_PROJECT copy and native plug-ins"]
fn real_project_edit_keeps_transport_usable() {
    let path = std::path::PathBuf::from(std::env::var("FLOAT_EDIT_PROJECT").unwrap());
    let loaded = float_persist::load_project(&path).into_loaded().unwrap();
    let mut service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(loaded.project().clone()),
        PlaybackMedia::new(),
        256,
        &path,
        vec![],
    )
    .unwrap();
    let bus = service.project().track_groups()[0].bus;
    let mut rt = service.take_rt_processor().unwrap();
    let transport = service.transport();
    assert!(transport.play());
    for _ in 0..30 {
        rt.process(&mut [0.0; 512]);
        std::thread::sleep(Duration::from_millis(10));
    }
    for collapsed in [true, false] {
        let generation = service.activation_status().published_generation;
        service
            .apply_batch(
                Batch::new(
                    "group visibility",
                    vec![Command::SetTrackGroupCollapsed(SetTrackGroupCollapsed {
                        bus,
                        collapsed,
                    })],
                ),
                context(),
            )
            .unwrap();
        assert_eq!(service.activation_status().published_generation, generation);
        let before = transport.position();
        for _ in 0..10 {
            rt.process(&mut [0.0; 512]);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            transport.position() > before,
            "transport stalled after edit"
        );
    }
    let project_before_structural = service.project().clone();
    let revision_before_structural = service.revision();
    let result = service.apply_batch(
        Batch::new(
            "add track",
            vec![Command::AddTrack(AddTrack {
                id: TrackId::from_uuid(uuid::Uuid::new_v4()),
                kind: TrackKind::Audio,
                name: "Playback edit test".into(),
            })],
        ),
        context(),
    );
    if let Err(error) = &result {
        assert!(
            matches!(
                error,
                float_engine::EngineServiceError::GraphActivationNotAdmissible
                    | float_engine::EngineServiceError::GraphActivationRecoveryRequired
            ),
            "unexpected rejection: {error}"
        );
        assert_eq!(service.project(), &project_before_structural);
        assert_eq!(service.revision(), revision_before_structural);
    }
    eprintln!(
        "structural edit: {}",
        if result.is_ok() {
            "accepted"
        } else {
            "rejected cleanly"
        }
    );
    let before = transport.position();
    for _ in 0..20 {
        rt.process(&mut [0.0; 512]);
        std::thread::sleep(Duration::from_millis(10));
    }
    eprintln!(
        "activation={:?}; position {before}->{}",
        service.activation_status(),
        transport.position()
    );
    assert!(transport.position() > before);
    transport.stop();
    service.save_project(&path, "native-edit-test").unwrap();
    assert!(transport.play());
    let before = transport.position();
    rt.process(&mut [0.0; 512]);
    assert!(transport.position() > before);
    drop(rt);
    service.shutdown().unwrap();
}
