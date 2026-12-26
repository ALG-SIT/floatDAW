use super::*;

fn synth(rig: &Rig) -> EngineService {
    let mut s = rig.service((midi_project(audio(signal()).0), PlaybackMedia::new()), 128);
    apply(&mut s, vec![wet("clap:test.synth")]);
    s
}

fn check_saves(rig: &Rig, mut s: EngineService, incomplete: bool) {
    let dir = rig.dir.path();
    let original = s.project().clone();
    let save = s.save_project(dir, "test").unwrap();
    let auto = s.autosave_project_status(dir, "test", 1, 4).unwrap();
    let (svc, rt) = float_engine::EngineServiceThread::spawn(s).unwrap();
    let second = svc.save_project(dir, "test").unwrap();
    let recovery = svc.autosave_project_status(dir, "test", 2, 4).unwrap();
    drop(rt);
    svc.shutdown().unwrap();
    let manual = float_persist::load_project(dir).into_loaded().unwrap();
    let recovery_file = float_persist::latest_valid_autosave(dir).unwrap();
    for project in [manual.project(), recovery_file.loaded.project()] {
        assert_eq!(project.tracks().len(), original.tracks().len());
        for (saved, expected) in project.tracks().iter().zip(original.tracks()) {
            assert_eq!(saved.chain(), expected.chain());
        }
    }
    for result in [&auto, &recovery] {
        assert!(!result.plugin_state_capture_deferred && !result.recovery_ahead_of_manifest);
    }
    for result in [&save, &second] {
        assert!(!result.plugin_state_capture_deferred);
        assert_eq!(
            result.plugin_state_capture_failed_instances.is_empty(),
            !incomplete
        );
    }
    assert_eq!(
        [
            save.plugin_state_capture_incomplete,
            auto.plugin_state_capture_incomplete,
            second.plugin_state_capture_incomplete,
            recovery.plugin_state_capture_incomplete
        ],
        [incomplete; 4]
    );
}

#[test]
fn no_extension() {
    let rig = Rig::new();
    check_saves(&rig, synth(&rig), false);
}

#[test]
fn rejected() {
    let rig = Rig::new();
    std::fs::write(rig.dir.path().join("fail-save"), []).unwrap();
    check_saves(&rig, rig.service(existing("test.gain"), 128), true);
    assert!(rig.dir.path().join("saved").exists());
}

#[test]
fn existing_reference() {
    let rig = Rig::new();
    let marker = rig.dir.path().join("preset");
    std::fs::write(&marker, []).unwrap();
    let mut s = synth(&rig);
    assert!(
        !s.save_project(rig.dir.path(), "test")
            .unwrap()
            .plugin_state_capture_incomplete
    );
    assert!(s.project().tracks()[1].chain()[0].state_ref().is_some());
    std::fs::remove_file(marker).unwrap();
    assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Available);
    check_blocked(&mut s);
    check_saves(&rig, s, true);
}

#[test]
fn explicit_value_roundtrip() {
    let rig = Rig::new();
    std::fs::write(rig.dir.path().join("synth-param"), []).unwrap();
    let mut s = synth(&rig);
    apply(&mut s, vec![set("7", -12.)]);
    let before = s.render_current(0, 4096).unwrap().samples;
    assert!((peak(&before) - 0.25).abs() < 0.01);
    check_saves(&rig, s, false);
    let loaded = float_persist::load_project(rig.dir.path())
        .into_loaded()
        .unwrap();
    assert_eq!(loaded.project().tracks()[1].chain()[0].params()["7"], -12.);
    let reopened = rig.service((loaded.project().clone(), PlaybackMedia::new()), 128);
    assert!(before == reopened.render_current(0, 4096).unwrap().samples);
}

fn duplicate(s: &mut EngineService) -> Result<(), EngineServiceError> {
    let copy = Command::DuplicateTracks(float_core::DuplicateTracks {
        tracks: vec![TrackId::from_uuid(uid(WET))],
        seed: uid(777),
        include_clips: true,
    });
    s.apply_batch(Batch::new("copy", vec![copy]), context(2))
        .map(|_| ())
}

fn explicit_synth(rig: &Rig) -> EngineService {
    std::fs::write(rig.dir.path().join("synth-param"), []).unwrap();
    let mut s = synth(rig);
    apply(&mut s, vec![set("7", -12.)]);
    s
}

fn drain(s: &mut EngineService) {
    // test.synth has no params.flush; process the queued edit before capture.
    let mut rt = s.take_rt_processor().unwrap();
    for _ in 0..4 {
        process(&mut rt, 128);
    }
    assert_eq!(read(s), -12.);
}

#[test]
fn duplicate_without_state() {
    let rig = Rig::new();
    let mut s = explicit_synth(&rig);
    drain(&mut s);
    let before = s.render_current(0, 4096).unwrap().samples;
    assert!((peak(&before) - 0.25).abs() < 0.01);
    duplicate(&mut s).unwrap();
    let check = |s: &EngineService| {
        let copy = &s.project().tracks()[2];
        assert_ne!(copy.chain()[0].id(), iid(FIXTURE_INSTANCE));
        assert_eq!(copy.chain()[0].params()["7"], -12.);
        let render = s
            .render_project_target(s.project(), 0, 4096, Some(copy.id()))
            .unwrap();
        assert!(before == render.samples);
    };
    check(&s);
    let policy = CommandPolicy::for_level(
        float_core::PermissionLevel::ExecuteDestructiveRequiresConfirm,
        16,
    );
    assert!(matches!(
        s.undo(&policy, false),
        Err(EngineServiceError::Command(
            float_core::CommandError::ConfirmationRequired { .. }
        ))
    ));
    s.undo(&policy, true).unwrap();
    assert_eq!(s.project().tracks().len(), 2);
    s.redo(&policy, false).unwrap();
    check(&s);
}

#[test]
fn resample_without_state() {
    let rig = Rig::new();
    let mut s = explicit_synth(&rig);
    drain(&mut s);
    s.update_sample_rate(44100).unwrap();
    assert_eq!(s.project().meta().sample_rate(), 44100);
    assert_eq!(s.project().tracks()[1].chain()[0].params()["7"], -12.);
    assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Available);
    assert!((peak(&s.render_current(0, 4096).unwrap().samples) - 0.25).abs() < 0.01);
}

fn check_blocked(s: &mut EngineService) {
    let project = s.project().clone();
    let before = s.snapshot();
    for copy in [true, false] {
        let result = if copy {
            duplicate(s)
        } else {
            s.update_sample_rate(44100).map(|_| ())
        };
        assert!(
            matches!(result, Err(EngineServiceError::PluginStateCaptureRequired)),
            "{result:?}"
        );
        assert_eq!(s.project(), &project);
        assert_eq!(s.revision(), before.revision());
        assert_eq!(s.snapshot().history(), before.history());
        assert_eq!(s.snapshot().redo_history(), before.redo_history());
    }
}

#[test]
fn rejected_edits() {
    let rig = Rig::new();
    std::fs::write(rig.dir.path().join("fail-save"), []).unwrap();
    check_blocked(&mut rig.service(existing("test.gain"), 128));
}

#[test]
fn rejected_edits_with_stateless_peer() {
    let rig = Rig::new();
    std::fs::write(rig.dir.path().join("fail-save"), []).unwrap();
    let mut s = synth(&rig);
    apply(&mut s, vec![insert(WET, 902, "clap:test.gain", 1)]);
    assert_eq!(health(&s, 902), PluginHealth::Available);
    check_blocked(&mut s);
}

#[test]
fn undelivered_edit_blocks_copy_and_resample() {
    let rig = Rig::new();
    let mut s = explicit_synth(&rig);
    check_blocked(&mut s);
}
