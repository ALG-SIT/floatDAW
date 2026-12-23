use super::*;
fn touch_binary(rig: &Rig) {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // A loaded DLL denies data writes. SetFileTime only needs FILE_WRITE_ATTRIBUTES.
        options.access_mode(0x100);
    }
    #[cfg(not(windows))]
    options.write(true);
    options
        .open(rig.dir.path().join("fixture.clap"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() + Duration::from_secs(60))
        .unwrap();
}
fn blocks(rt: &mut RtProcessor, n: usize) {
    for _ in 0..n {
        process(rt, 128);
    }
}
fn check(s: &EngineService, rt: &mut RtProcessor, expected: f32) {
    s.transport().play();
    check_blob_gain(rt, expected);
    assert_eq!(read(s), f64::from(expected));
}
#[test]
fn no_callback_retire_and_save() {
    let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
    for flush in [false, true] {
        let rig = if flush { flush_rig() } else { Rig::new() };
        if flush {
            std::fs::write(rig.dir.path().join("state"), []).unwrap();
        }
        for playing in [false, true] {
            for explicit in [false, true] {
                for mode in ["undo", "remove", "save", "drained"] {
                    eprintln!("CASE flush={flush} playing={playing} explicit={explicit} {mode}");
                    let mut s = rig.service(audio(signal()), 128);
                    let mut insert = vec![wet(if flush {
                        "clap:test.flush"
                    } else {
                        "clap:test.gain"
                    })];
                    if explicit {
                        insert.push(set("7", 1.));
                    }
                    apply(&mut s, insert);
                    apply(&mut s, vec![point("7", 4.)]);
                    let mut rt = start(&mut s);
                    check(&s, &mut rt, 4.);
                    if !playing {
                        s.transport().stop();
                        blocks(&mut rt, 6);
                    }
                    s.undo(&policy, false).unwrap();
                    let expected = if explicit {
                        1.
                    } else if flush {
                        0.
                    } else {
                        -6.
                    };
                    if flush && !playing {
                        assert_eq!(read(&s), f64::from(expected));
                    }
                    match mode {
                        "undo" => {
                            s.undo(&policy, false).unwrap();
                            s.redo(&policy, false).unwrap();
                            check(&s, &mut rt, expected);
                            s.redo(&policy, false).unwrap();
                            check(&s, &mut rt, 4.);
                            s.undo(&policy, false).unwrap();
                            check(&s, &mut rt, expected);
                        }
                        "remove" => {
                            apply(&mut s, vec![remove_gain()]);
                            s.undo(&policy, false).unwrap();
                            check(&s, &mut rt, expected);
                        }
                        _ => {
                            if mode == "drained" {
                                blocks(&mut rt, 6);
                                s.transport().stop();
                                blocks(&mut rt, 6);
                            }
                            for _ in 0..3 {
                                let res = s.save_project(rig.dir.path(), "test").unwrap();
                                assert!(!res.plugin_state_capture_incomplete);
                                let p = float_persist::load_project(rig.dir.path())
                                    .into_loaded()
                                    .unwrap()
                                    .project()
                                    .clone();
                                let mut reopened = rig.service((p, audio(signal()).1), 128);
                                let mut player = start(&mut reopened);
                                check(&reopened, &mut player, expected);
                            }
                            if mode == "drained" {
                                apply(&mut s, vec![remove_gain()]);
                            }
                        }
                    }
                }
            }
        }
    }
}
#[test]
fn lane_release_updated_binary() {
    for undo in [true, false] {
        for playing in [false, true] {
            for explicit in [false, true] {
                let rig = Rig::new();
                let mut s = rig.service(existing("test.gain"), 128);
                if explicit {
                    apply(&mut s, vec![set("7", 1.)]);
                }
                apply(&mut s, vec![point("7", 4.)]);
                let mut rt = start(&mut s);
                blocks(&mut rt, 14);
                assert_eq!(read(&s), 4.);
                if !playing {
                    s.transport().stop();
                    blocks(&mut rt, 6);
                }
                touch_binary(&rig);
                let result = if undo {
                    s.undo(
                        &CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16),
                        false,
                    )
                    .map(|_| ())
                } else {
                    s.apply_batch(
                        Batch::new(
                            "clear",
                            vec![Command::ClearAutomation(float_core::ClearAutomation {
                                target: format!("{}:7", uid(FIXTURE_INSTANCE)),
                                range: None,
                            })],
                        ),
                        context(1),
                    )
                    .map(|_| ())
                };
                blocks(&mut rt, 6);
                result.unwrap();
                assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Unavailable);
                assert!(
                    s.project().tracks()[2]
                        .automation()
                        .iter()
                        .all(|l| l.points().is_empty())
                );
                s.transport().stop();
                blocks(&mut rt, 6);
                rig.scan();
                let project = s.project().clone();
                drop(rt);
                drop(s);
                let mut reopened = rig.service((project, audio(signal()).1), 128);
                let mut player = start(&mut reopened);
                check(&reopened, &mut player, if explicit { 1. } else { -6. });
            }
        }
    }
}
// Replace this expectation when fixing #189, not when releasing a lane.
#[test]
fn updated_binary_still_rejects_missing_key_undo() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    let mut rt = start(&mut s);
    apply(&mut s, vec![set("7", 3.)]);
    check(&s, &mut rt, 3.);
    touch_binary(&rig);
    assert!(matches!(
        s.undo(
            &CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16),
            false
        ),
        Err(EngineServiceError::GraphActivationNotAdmissible)
    ));
    check(&s, &mut rt, 3.);
}
use super::offline::{config, export, mark};
fn db(pcm: &[f32]) -> f32 {
    let (l, r) = pcm.chunks_exact(2).fold((0f32, 0f32), |a, x| {
        (a.0.max(x[0].abs()), a.1.max(x[1].abs()))
    });
    20. * (r / l).log10()
}
fn exported(rig: &Rig, s: &mut EngineService) -> f32 {
    let _ = std::fs::remove_file(config(rig).output_path);
    db(&export(rig, s).unwrap()[2048..])
}
fn policy() -> CommandPolicy {
    CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16)
}
#[test]
fn release_matches_export_and_reopen() {
    for undo in [true, false] {
        for explicit in [false, true] {
            for playing in [true, false] {
                let rig = Rig::new();
                let mut s = rig.service(existing("test.gain"), 128);
                if explicit {
                    apply(&mut s, vec![set("7", 1.)]);
                }
                apply(&mut s, vec![point("7", 4.)]);
                let mut rt = start(&mut s);
                blocks(&mut rt, 14);
                assert_eq!(read(&s), 4.);
                if !playing {
                    s.transport().stop();
                    blocks(&mut rt, 6);
                }
                let t = Instant::now();
                if undo {
                    s.undo(
                        &CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16),
                        false,
                    )
                    .unwrap();
                } else {
                    apply(
                        &mut s,
                        vec![Command::ClearAutomation(float_core::ClearAutomation {
                            target: format!("{}:7", uid(FIXTURE_INSTANCE)),
                            range: None,
                        })],
                    );
                }
                let elapsed = t.elapsed();
                if !playing {
                    s.transport().play();
                }
                let expected = if explicit { 1. } else { -6. };
                check(&s, &mut rt, expected);
                let live = db(&process(&mut rt, 128));
                let v = read(&s);
                s.transport().stop();
                blocks(&mut rt, 6);
                let ex = exported(&rig, &mut s);
                let a = s.save_project(rig.dir.path(), "test").unwrap();
                let after = exported(&rig, &mut s);
                let p = float_persist::load_project(rig.dir.path())
                    .into_loaded()
                    .unwrap()
                    .project()
                    .clone();
                drop(rt);
                drop(s);
                let mut s = rig.service((p, audio(signal()).1), 128);
                let mut rt = start(&mut s);
                check(&s, &mut rt, expected);
                let reopen = db(&process(&mut rt, 128));
                eprintln!(
                    "TABLE undo={undo} explicit={explicit} playing={playing} elapsed={elapsed:?} live={live:.3} value={v} export={ex} saved={after} incomplete={} reopen={reopen:.3}",
                    a.plugin_state_capture_incomplete
                );
                assert!(!a.plugin_state_capture_incomplete);
                for actual in [live, ex, after, reopen] {
                    assert!((actual - expected).abs() < 0.001);
                }
            }
        }
    }
}
#[test]
fn missing_baseline_replaces_only_without_override() {
    for mode in ["reject", "explicit", "saved"] {
        let rig = Rig::new();
        if mode != "saved" {
            mark(&rig, &["reject-value"]);
        }
        let mut s = rig.service(existing("test.gain"), 128);
        if mode == "explicit" {
            apply(&mut s, vec![set("7", 1.)]);
        }
        apply(&mut s, vec![point("7", 4.)]);
        let mut rt = start(&mut s);
        check(&s, &mut rt, 4.);
        if mode == "saved" {
            s.transport().stop();
            blocks(&mut rt, 6);
            assert!(
                !s.save_project(rig.dir.path(), "test")
                    .unwrap()
                    .plugin_state_capture_incomplete
            );
            check(&s, &mut rt, 4.);
        }
        let before = rig.pids("test.gain");
        s.undo(&policy(), false).unwrap();
        assert_eq!(before == rig.pids("test.gain"), mode == "explicit");
        s.transport().stop();
        assert!(
            !s.save_project(rig.dir.path(), "test")
                .unwrap()
                .plugin_state_capture_incomplete
        );
        let expected = match mode {
            "explicit" => 1.,
            "saved" => 4.,
            _ => -6.,
        };
        check(&s, &mut rt, expected);
        s.transport().stop();
        blocks(&mut rt, 6);
        assert!((exported(&rig, &mut s) - expected).abs() < 0.001);
    }
}
#[test]
fn pending_lane_with_another_edit_or_missing_key() {
    for undo in [true, false] {
        let rig = Rig::new();
        let mut s = rig.service(existing("test.gain"), 128);
        apply(&mut s, vec![point("7", 4.)]);
        let mut rt = start(&mut s);
        check(&s, &mut rt, 4.);
        if undo {
            apply(&mut s, vec![set("9", 1.)]);
            blocks(&mut rt, 6);
            s.undo(&policy(), false).unwrap();
        }
        s.undo(&policy(), false).unwrap();
        if !undo {
            apply(&mut s, vec![set("9", 1.)]);
        }
        s.transport().stop();
        let saved = s.save_project(rig.dir.path(), "test").unwrap();
        assert_eq!(saved.plugin_state_capture_incomplete, undo);
        if undo {
            assert!(matches!(
                s.apply_batch(Batch::new("remove", vec![remove_gain()]), context(1)),
                Err(EngineServiceError::Command(
                    float_core::CommandError::ConfirmationRequired { .. }
                ))
            ));
        } else {
            let p = float_persist::load_project(rig.dir.path())
                .into_loaded()
                .unwrap()
                .project()
                .clone();
            assert_eq!(p.tracks()[2].chain()[0].params().get("9"), Some(&1.));
            let mut reopened = rig.service((p, audio(signal()).1), 128);
            let mut player = start(&mut reopened);
            // The fixture maps both 7 and 9 to one gain; the persisted explicit 9 wins.
            check(&reopened, &mut player, 1.);
        }
    }
}
#[test]
fn delivered_lane_does_not_hide_a_later_save_failure() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    apply(&mut s, vec![point("7", 4.)]);
    let mut rt = start(&mut s);
    check(&s, &mut rt, 4.);
    s.undo(&policy(), false).unwrap();
    check(&s, &mut rt, -6.);
    s.transport().stop();
    blocks(&mut rt, 6);
    apply(&mut s, vec![set("7", 1.)]);
    mark(&rig, &["fail-save"]);
    assert!(
        s.save_project(rig.dir.path(), "test")
            .unwrap()
            .plugin_state_capture_incomplete
    );
}
#[test]
fn same_child_returns_to_blob_before_capture() {
    let rig = Rig::new();
    let mut s = rig.service(seed_blob(&rig, "test.gain", &(-9f64).to_le_bytes()), 128);
    apply(&mut s, vec![point("7", 4.)]);
    let mut rt = start(&mut s);
    check(&s, &mut rt, 4.);
    let pids = rig.pids("test.gain");
    s.undo(&policy(), false).unwrap();
    check(&s, &mut rt, -9.);
    assert_eq!(pids, rig.pids("test.gain"));
}
