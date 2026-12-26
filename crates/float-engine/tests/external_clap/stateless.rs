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
