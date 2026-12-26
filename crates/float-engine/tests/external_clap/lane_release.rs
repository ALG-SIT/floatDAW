use super::*;

#[test]
fn skipped_lane_preserves_audio_and_history() {
    let rig = Rig::new();
    let policy = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 16);
    let control = rig
        .service(automated("7", 6.), 128)
        .render_current(0, 4097)
        .unwrap()
        .samples;
    assert!(peak(&control) > 0.1);
    assert_ne!(
        control,
        rig.service(existing("test.gain"), 128)
            .render_current(0, 4097)
            .unwrap()
            .samples
    );
    for key in ["4294967294", "8"] {
        let (project, media) = automated("7", 6.);
        let mut bus = CommandBus::new(project);
        bus.apply_batch(Batch::new("old", vec![point(key, 1.)]), context(1))
            .unwrap();
        let mut s = rig.service((bus.project().clone(), media), 128);
        let mut rt = start(&mut s);
        let verify = |s: &EngineService, count| {
            let reported = s
                .snapshot()
                .plugin_health()
                .iter()
                .any(|h| h.reason.as_deref() == Some("plugin_automation_skipped"));
            assert_eq!(reported, count > 0);
            let rendered = s.render_current(0, 4097).unwrap();
            assert_eq!(rendered.samples, control);
            assert_eq!(
                rendered
                    .warnings
                    .iter()
                    .filter(|w| w.code == "plugin_automation_skipped")
                    .count(),
                count
            );
            assert_eq!(
                s.project().tracks()[2]
                    .automation()
                    .iter()
                    .filter(|l| !l.points().is_empty())
                    .count(),
                1 + count
            );
        };
        verify(&s, 1);
        apply(&mut s, vec![set("7", 2.)]);
        blocks(&mut rt, 12);
        verify(&s, 1);
        assert!(
            s.apply_batch(Batch::new("change", vec![point(key, 2.)]), context(1))
                .is_err()
        );
        apply(
            &mut s,
            vec![Command::ClearAutomation(float_core::ClearAutomation {
                target: format!("{}:{key}", uid(FIXTURE_INSTANCE)),
                range: None,
            })],
        );
        blocks(&mut rt, 12);
        verify(&s, 0);
        s.undo(&policy, false).unwrap();
        blocks(&mut rt, 12);
        verify(&s, 1);
        s.redo(&policy, false).unwrap();
        verify(&s, 0);
    }
}
#[test]
fn skipped_lane_cannot_be_added() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    for (key, value) in [("4294967294", 1.), ("8", 1.), ("7", 999.)] {
        let revision = s.revision();
        assert!(
            s.apply_batch(Batch::new("invalid", vec![point(key, value)]), context(1))
                .is_err()
        );
        assert_eq!(s.revision(), revision);
    }
}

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
fn check(s: &EngineService, rt: &mut RtProcessor, expected: f32) -> f32 {
    s.transport().play();
    // The worker can miss a callback. Require consecutive matching blocks,
    // not a reply on one particular callback or a silent block.
    let gain = 10f32.powf(expected / 20.);
    let mut consecutive = 0;
    let mut pcm = Vec::new();
    wait_for(|| {
        pcm = process(rt, 128);
        if peak(&pcm) > 0.1
            && pcm
                .chunks_exact(2)
                .all(|x| (x[1] - x[0] * gain).abs() < 1e-6)
        {
            consecutive += 1;
        } else {
            consecutive = 0;
        }
        consecutive == 3
    });
    assert_eq!(read(s), f64::from(expected));
    db(&pcm)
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
#[test]
fn updated_binary_rejects_live_missing_key_undo_until_stopped() {
    let rig = Rig::new();
    // A constant source lets us compare entire settled PCM blocks bit for bit
    // without a seek (and its unrelated reset) between the Undo attempts.
    let mut s = rig.service(audio(vec![0.25; 32768]), 128);
    apply(&mut s, vec![wet("clap:test.gain")]);
    let mut rt = start(&mut s);
    apply(&mut s, vec![set("7", 3.)]);
    let pcm = |s: &EngineService, rt: &mut RtProcessor| {
        check(s, rt, 3.);
        let mut block = Vec::new();
        wait_for(|| {
            block = process(rt, 128);
            assert_eq!(block.len(), 256);
            block
                .chunks_exact(2)
                .all(|x| x[0] > 0.1 && (x[1] - x[0] * 10f32.powf(3. / 20.)).abs() < 1e-6)
        });
        block
    };
    let before_pcm = pcm(&s, &mut rt);
    let before = s.snapshot();
    let pids = rig.pids("test.gain");
    assert_eq!(pids.len(), 1);
    touch_binary(&rig);
    for _ in 0..2 {
        let error = s.undo(&policy(), false).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("Stop playback, then try the same operation again."),
            "{message}"
        );
        assert!(message.contains("may still be unavailable"), "{message}");
        let after = s.snapshot();
        assert_eq!(after.project(), before.project());
        assert_eq!(after.revision(), before.revision());
        assert_eq!(after.history(), before.history());
        assert_eq!(after.redo_history(), before.redo_history());
        assert_eq!(after.graph_generation(), before.graph_generation());
        assert_eq!(rig.pids("test.gain"), pids);
        assert_eq!(read(&s), 3.);
        assert_eq!(pcm(&s, &mut rt), before_pcm);
    }
    s.transport().stop();
    blocks(&mut rt, 6);
    s.undo(&policy(), false).unwrap();
    assert!(
        !s.project().tracks()[2].chain()[0]
            .params()
            .contains_key("7")
    );
    assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Unavailable);
    assert!(s.snapshot().plugin_health().iter().any(|entry| {
        entry.instance_id == iid(FIXTURE_INSTANCE)
            && entry.reason.as_deref() == Some("plugin_instantiate_failed")
    }));
    drop(rt);
    s.shutdown().unwrap();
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
                let live = check(&s, &mut rt, expected);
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
                let reopen = check(&s, &mut rt, expected);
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
fn pending_release(rig: &Rig, flush: bool) -> (EngineService, RtProcessor) {
    if flush {
        std::fs::write(rig.dir.path().join("state"), []).unwrap();
    }
    let mut s = rig.service(audio(signal()), 128);
    apply(
        &mut s,
        vec![wet(if flush {
            "clap:test.flush"
        } else {
            "clap:test.gain"
        })],
    );
    apply(&mut s, vec![point("7", 4.)]);
    let mut rt = start(&mut s);
    blocks(&mut rt, 14);
    assert_eq!(read(&s), 4.);
    if !flush {
        s.transport().stop();
        blocks(&mut rt, 6);
    }
    s.undo(&policy(), false).unwrap();
    s.transport().stop();
    assert_eq!(read(&s), 4.);
    (s, rt)
}
fn duplicate_pending(flush: bool) {
    let rig = if flush { flush_rig() } else { Rig::new() };
    let (mut s, rt) = pending_release(&rig, flush);
    apply(
        &mut s,
        vec![Command::DuplicateTracks(float_core::DuplicateTracks {
            tracks: vec![TrackId::from_uuid(uid(WET))],
            seed: uid(0x77),
            include_clips: true,
        })],
    );
    let copy = &s.project().tracks()[3].chain()[0];
    assert!(copy.state_ref().is_none());
    assert_eq!(
        s.external_clap_value(copy.id(), 7),
        Some(if flush { 0. } else { -6. })
    );
    drop(rt);
    s.shutdown().unwrap();
}
#[test]
fn pending_release_duplicate_stopped() {
    duplicate_pending(false);
}
#[test]
fn pending_release_duplicate_live_flush() {
    duplicate_pending(true);
}
#[test]
fn pending_release_sample_rate() {
    let rig = Rig::new();
    let (mut s, rt) = pending_release(&rig, false);
    s.update_sample_rate(44100).unwrap();
    assert!(s.project().tracks()[2].chain()[0].state_ref().is_none());
    drop(rt);
    s.shutdown().unwrap();
}
#[test]
fn pending_release_direct_autosave() {
    let rig = Rig::new();
    let (mut s, rt) = pending_release(&rig, false);
    let saved = s
        .autosave_project_status(rig.dir.path(), "test", 1, 4)
        .unwrap();
    assert!(!saved.plugin_state_capture_incomplete);
    drop(rt);
    s.shutdown().unwrap();
}
fn pending_worker(rig: &Rig) -> (float_engine::EngineServiceThread, RtProcessor) {
    let mut s = rig.service(existing("test.gain"), 128);
    apply(&mut s, vec![point("7", 4.)]);
    let (svc, mut rt) = float_engine::EngineServiceThread::spawn(s).unwrap();
    let tr = svc.transport();
    tr.play();
    blocks(&mut rt, 14);
    tr.stop();
    blocks(&mut rt, 6);
    svc.undo(policy(), false).unwrap();
    (svc, rt)
}
#[test]
fn pending_release_worker_save() {
    let rig = Rig::new();
    let (svc, rt) = pending_worker(&rig);
    let result = svc.save_project(rig.dir.path(), "test").unwrap();
    assert!(!result.plugin_state_capture_incomplete);
    let p = float_persist::load_project(rig.dir.path())
        .into_loaded()
        .unwrap();
    assert!(p.project().tracks()[2].chain()[0].state_ref().is_none());
    drop(rt);
    svc.shutdown().unwrap();
}
#[test]
fn pending_release_worker_autosave() {
    let rig = Rig::new();
    let (svc, rt) = pending_worker(&rig);
    let result = svc
        .autosave_project_status(rig.dir.path(), "test", 1, 4)
        .unwrap();
    assert!(!result.plugin_state_capture_incomplete);
    let p = float_persist::latest_valid_autosave(rig.dir.path()).unwrap();
    assert!(
        p.loaded.project().tracks()[2].chain()[0]
            .state_ref()
            .is_none()
    );
    drop(rt);
    svc.shutdown().unwrap();
}
fn mixed_context() -> ApplyContext {
    ApplyContext::execute(Actor::User, Timestamp::new(2), mixed_policy())
}

fn mixed_policy() -> CommandPolicy {
    CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 650)
}

fn mixed_lanes(count: u32) -> impl Iterator<Item = Command> {
    (10..10 + count).map(|id| point(&id.to_string(), 4.))
}

fn mixed_clear(count: u32) -> impl Iterator<Item = Command> {
    (10..10 + count).map(|id| {
        Command::ClearAutomation(float_core::ClearAutomation {
            target: format!("{}:{id}", uid(FIXTURE_INSTANCE)),
            range: None,
        })
    })
}

fn mixed_release_and_parameters(playing: bool, edits: u32, pending: Option<u32>) {
    let rig = Rig::new();
    mark(&rig, &["mixed-budget"]);
    let mut s = rig.service(existing("test.gain"), 128);
    apply(&mut s, vec![set("9", 2.)]); // Unchanged during the mixed batch.
    s.apply_batch(
        Batch::new("lanes", mixed_lanes(200).collect()),
        mixed_context(),
    )
    .unwrap();
    let mut rt = start(&mut s);
    check_mixed_gain(&s, &mut rt, -6., 2.);
    if !playing {
        s.transport().stop();
        blocks(&mut rt, 6);
    }
    let old = rig.pids("test.gain");
    if let Some(pending) = pending {
        // Leave a queued override without running another callback.
        apply(&mut s, vec![set(&pending.to_string(), 1.)]);
    }
    let before = s.snapshot();
    let mut updates: Vec<_> = mixed_clear(200)
        .chain((210..210 + edits - 1).map(|id| set(&id.to_string(), 1.)))
        .collect();
    updates.push(set("7", 3.));
    updates.push(set("7", 5.)); // One ID; final value only.
    let result = s.apply_batch(Batch::new("mixed", updates), mixed_context());
    if pending == Some(290) {
        assert!(result.is_err());
        let after = s.snapshot();
        assert_eq!(before.project(), after.project());
        assert_eq!(before.history(), after.history());
        assert_eq!(before.revision(), after.revision());
        assert_eq!(old, rig.pids("test.gain"));
        drop(rt);
        s.shutdown().unwrap();
        return;
    }
    result.unwrap();
    assert_eq!(old != rig.pids("test.gain"), edits > 56);
    check_mixed_gain(&s, &mut rt, 5., 2.);
    if playing && edits == 60 {
        let rebuilt = rig.pids("test.gain");
        s.undo(&mixed_policy(), false).unwrap();
        check_mixed_gain(&s, &mut rt, -6., 2.);
        assert_eq!(rebuilt, rig.pids("test.gain"));
        s.redo(&mixed_policy(), false).unwrap();
        check_mixed_gain(&s, &mut rt, 5., 2.);
        assert_ne!(rebuilt, rig.pids("test.gain"));
    }
    for id in 10..210 + edits - 1 {
        assert_eq!(
            s.external_clap_value(iid(FIXTURE_INSTANCE), id),
            Some(if id < 210 { 0. } else { 1. }),
            "ID {id}"
        );
    }
    drop(rt);
    s.shutdown().unwrap();
}

fn check_mixed_gain(s: &EngineService, rt: &mut RtProcessor, main: f64, trim: f64) {
    s.transport().play();
    let dry_db = s.project().tracks()[1].volume().get();
    let gain = 10f32.powf((main + trim - dry_db) as f32 / 20.);
    wait_for(|| {
        let pcm = process(rt, 128);
        peak(&pcm) > 0.1
            && pcm
                .chunks_exact(2)
                .all(|x| (x[1] - x[0] * gain).abs() < 1e-6)
    });
    assert_eq!(read(s), main);
    assert_eq!(s.external_clap_value(iid(FIXTURE_INSTANCE), 9), Some(trim));
}

#[test]
fn mixed_budget_release_200_edit_60_playing() {
    mixed_release_and_parameters(true, 60, None);
}

#[test]
fn mixed_budget_release_200_edit_60_stopped() {
    mixed_release_and_parameters(false, 60, None);
}

#[test]
fn mixed_budget_release_200_edit_56_and_57() {
    mixed_release_and_parameters(true, 56, None);
    mixed_release_and_parameters(true, 57, None);
}

#[test]
fn mixed_budget_preserves_pending_capacity_check() {
    mixed_release_and_parameters(true, 56, Some(7));
    mixed_release_and_parameters(true, 56, Some(290));
}

#[test]
fn mixed_budget_lane_only_255_256_257() {
    for lanes in [255, 256, 257] {
        let rig = Rig::new();
        mark(&rig, &["mixed-budget"]);
        let mut s = rig.service(existing("test.gain"), 128);
        let mut rt = start(&mut s);
        s.apply_batch(
            Batch::new("lanes", mixed_lanes(lanes).collect()),
            mixed_context(),
        )
        .unwrap();
        blocks(&mut rt, 8);
        let old = rig.pids("test.gain");
        s.undo(&mixed_policy(), false).unwrap();
        assert_eq!(old != rig.pids("test.gain"), lanes > 256);
        blocks(&mut rt, 8);
        for id in 10..10 + lanes {
            assert_eq!(
                s.external_clap_value(iid(FIXTURE_INSTANCE), id),
                Some(0.),
                "ID {id}"
            );
        }
        drop(rt);
        s.shutdown().unwrap();
    }
}

fn mixed_missing_key(playing: bool, failure: Option<&str>) {
    let rig = Rig::new();
    mark(&rig, &["mixed-budget"]);
    let mut s = rig.service(seed_blob(&rig, "test.gain", &(-9f64).to_le_bytes()), 128);
    apply(&mut s, vec![set("9", 2.)]);
    let mut rt = start(&mut s);
    if failure == Some("capacity") {
        // The live child accepts two edits across separate publications; a new
        // no-flush child would have to queue all 257 surviving explicit values.
        for first in [10, 138] {
            s.apply_batch(
                Batch::new(
                    "explicit",
                    (first..first + 128)
                        .map(|id| set(&id.to_string(), 1.))
                        .collect(),
                ),
                mixed_context(),
            )
            .unwrap();
            blocks(&mut rt, 8);
        }
    }
    let mut updates: Vec<_> = mixed_lanes(257).collect();
    updates.push(set("7", 3.));
    updates.push(Command::SetTrackParam(float_core::SetTrackParam {
        track: TrackId::from_uuid(uid(DRY)),
        value: float_core::TrackParam::Volume(Db::new(-1.).unwrap()),
    }));
    s.apply_batch(Batch::new("lanes and first edit", updates), mixed_context())
        .unwrap();
    check_mixed_gain(&s, &mut rt, 3., 2.);
    if !playing {
        s.transport().stop();
        blocks(&mut rt, 6);
    }
    let before = s.snapshot();
    let old = rig.pids("test.gain");
    match failure {
        Some("binary") => touch_binary(&rig),
        Some("capacity") => (),
        Some(marker) => mark(&rig, &[marker]),
        None => (),
    }
    let result = s.undo(&mixed_policy(), false);
    if failure.is_some() {
        assert!(
            matches!(result, Err(EngineServiceError::ClapRestoreUnavailable)),
            "{result:?}"
        );
        let after = s.snapshot();
        assert_eq!(before.project(), after.project());
        assert_eq!(before.revision(), after.revision());
        assert_eq!(before.history(), after.history());
        assert_eq!(before.redo_history(), after.redo_history());
        assert_eq!(before.graph_generation(), after.graph_generation());
        check_mixed_gain(&s, &mut rt, 3., 2.);
    } else {
        result.unwrap();
        assert_ne!(old, rig.pids("test.gain"));
        assert!(
            s.project().tracks()[2].chain()[0]
                .params()
                .get("7")
                .is_none()
        );
        check_mixed_gain(&s, &mut rt, -9., 2.);
        if playing {
            let rebuilt = rig.pids("test.gain");
            s.redo(&mixed_policy(), false).unwrap();
            check_mixed_gain(&s, &mut rt, 3., 2.);
            assert_eq!(rebuilt, rig.pids("test.gain"));
            s.undo(&mixed_policy(), false).unwrap();
            check_mixed_gain(&s, &mut rt, -9., 2.);
        }
        s.transport().stop();
        blocks(&mut rt, 6);
        assert!(
            !s.save_project(rig.dir.path(), "test")
                .unwrap()
                .plugin_state_capture_incomplete
        );
        let project = float_persist::load_project(rig.dir.path())
            .into_loaded()
            .unwrap()
            .project()
            .clone();
        drop(rt);
        s.shutdown().unwrap();
        let mut reopened = rig.service((project, audio(signal()).1), 128);
        let mut player = start(&mut reopened);
        check_mixed_gain(&reopened, &mut player, -9., 2.);
        drop(player);
        reopened.shutdown().unwrap();
        return;
    }
    drop(rt);
    s.shutdown().unwrap();
}

#[test]
fn mixed_budget_undo_257_lanes_and_first_edit_live() {
    mixed_missing_key(true, None);
}

#[test]
fn mixed_budget_undo_257_lanes_and_first_edit_stopped() {
    mixed_missing_key(false, None);
}

#[test]
fn mixed_budget_proposal_replaces_only_private_child() {
    let rig = Rig::new();
    mark(&rig, &["mixed-budget"]);
    let mut s = rig.service(existing("test.gain"), 128);
    s.apply_batch(
        Batch::new("lanes", mixed_lanes(257).collect()),
        mixed_context(),
    )
    .unwrap();
    let mut rt = start(&mut s);
    check_mixed_gain(&s, &mut rt, -6., 0.);
    let old = rig.pids("test.gain");
    assert_eq!(old.len(), 1);
    let before = s.snapshot();
    let batch = Batch::new("proposal", mixed_clear(257).chain([set("7", 3.)]).collect());
    s.propose_batch(
        batch,
        ApplyContext::propose(Actor::User, Timestamp::new(3), mixed_policy()),
    )
    .unwrap();
    let after = s.snapshot();
    assert_eq!(after.project(), before.project());
    assert_eq!(after.revision(), before.revision());
    assert_eq!(after.history(), before.history());
    assert_eq!(after.graph_generation(), before.graph_generation());
    let pids = rig.pids("test.gain");
    assert_eq!(pids.len(), 2);
    assert!(alive(old[0]));
    wait_for(|| !alive(pids[1]));
    check_mixed_gain(&s, &mut rt, -6., 0.);
    drop(rt);
    s.shutdown().unwrap();
}

#[test]
fn mixed_budget_changed_release_id_still_triggers_replacement() {
    let rig = Rig::new();
    mark(&rig, &["mixed-budget"]);
    let mut s = rig.service(existing("test.gain"), 128);
    apply(&mut s, mixed_lanes(1).collect());
    let mut rt = start(&mut s);
    check_mixed_gain(&s, &mut rt, -6., 0.);
    let old = rig.pids("test.gain");
    let commands = mixed_clear(1)
        .chain([set("10", 0.)]) // Restored initial value; no pending event in the new child.
        .chain((11..267).map(|id| set(&id.to_string(), 1.)))
        .collect();
    s.apply_batch(
        Batch::new("release and change same ID", commands),
        mixed_context(),
    )
    .unwrap();
    assert_eq!(rig.pids("test.gain").len(), old.len() + 1);
    blocks(&mut rt, 8);
    assert_eq!(s.external_clap_value(iid(FIXTURE_INSTANCE), 10), Some(0.));
    assert_eq!(s.external_clap_value(iid(FIXTURE_INSTANCE), 266), Some(1.));
    drop(rt);
    s.shutdown().unwrap();
}

#[cfg(feature = "test-activation-publisher")]
#[test]
fn mixed_budget_late_refusal_reopens_other_child() {
    let rig = Rig::new();
    mark(&rig, &["mixed-budget"]);
    let mut s = rig.service(existing("test.gain"), 128);
    let other = 0x4113_0199;
    apply(
        &mut s,
        vec![
            insert(DRY, other, "clap:test.gain", 0),
            Command::SetEffectParam(float_core::SetEffectParam {
                instance: iid(other),
                param_id: "7".into(),
                value: 0.,
            }),
        ],
    );
    s.apply_batch(
        Batch::new("lanes", mixed_lanes(257).collect()),
        mixed_context(),
    )
    .unwrap();
    let mut rt = start(&mut s);
    check_mixed_gain(&s, &mut rt, -6., 0.);
    let old = rt
        .adopted_sandbox_chain_for_test(iid(FIXTURE_INSTANCE))
        .unwrap();
    let dry = rt.adopted_sandbox_chain_for_test(iid(other)).unwrap();
    let old_at_probe = old.clone();
    let dry_at_probe = dry.clone();
    EngineService::set_clap_recheck_probe_for_test(move || {
        assert!(dry_at_probe.quiesce_watermark_for_test().is_some());
        old_at_probe.set_reflected_state(Some("changed after activation".into()));
    });
    let batch = || {
        Batch::new(
            "release and write",
            mixed_clear(257).chain([set("7", 3.)]).collect(),
        )
    };
    let before = s.snapshot();
    assert_eq!(
        rt.active_generation_for_test(),
        Some(before.graph_generation())
    );
    let dry_sequence = dry.input_submission_sequence_for_test();
    assert!(matches!(
        s.apply_batch(batch(), mixed_context()),
        Err(EngineServiceError::ClapRestoreUnavailable)
    ));
    assert_eq!(s.revision(), before.revision());
    assert_eq!(s.snapshot().history(), before.history());
    blocks(&mut rt, 4);
    assert!(
        dry.input_submission_sequence_for_test() > dry_sequence,
        "the rejected edit left the shared child frozen"
    );
    check_mixed_gain(&s, &mut rt, -6., 0.);
    old.set_reflected_state(None);
    s.apply_batch(batch(), mixed_context()).unwrap();
    check_mixed_gain(&s, &mut rt, 3., 0.);
    assert!(Arc::ptr_eq(
        &dry,
        &rt.adopted_sandbox_chain_for_test(iid(other)).unwrap()
    ));
    drop((dry, old, rt));
    s.shutdown().unwrap();
}

fn lane_only_release() -> Batch {
    Batch::new("clear lanes", mixed_clear(257).collect())
}

#[test]
fn lane_start_failure_in_proposal_retries_on_commit() {
    let rig = Rig::new();
    mark(&rig, &["mixed-budget"]);
    let mut s = rig.service(existing("test.gain"), 128);
    s.apply_batch(
        Batch::new("lanes", mixed_lanes(257).collect()),
        mixed_context(),
    )
    .unwrap();
    let before = s.snapshot();
    let old = rig.pids("test.gain");
    mark(&rig, &["fail-mixed-start"]);
    s.propose_batch(
        lane_only_release(),
        ApplyContext::propose(Actor::User, Timestamp::new(3), mixed_policy()),
    )
    .unwrap();
    assert_eq!(rig.pids("test.gain").len(), old.len() + 1);
    assert_eq!(s.project(), before.project());
    assert_eq!(s.snapshot().graph_generation(), before.graph_generation());
    assert!(alive(old[0]));
    std::fs::remove_file(rig.dir.path().join("fail-mixed-start")).unwrap();
    s.apply_batch(lane_only_release(), mixed_context()).unwrap();
    assert_eq!(rig.pids("test.gain").len(), old.len() + 2);
    assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Available);
    s.shutdown().unwrap();
}

#[test]
fn lane_start_failure_on_commit_survives_proposal() {
    let rig = Rig::new();
    mark(&rig, &["mixed-budget"]);
    let mut s = rig.service(existing("test.gain"), 128);
    s.apply_batch(
        Batch::new("lanes", mixed_lanes(257).collect()),
        mixed_context(),
    )
    .unwrap();
    mark(&rig, &["fail-mixed-start"]);
    s.apply_batch(lane_only_release(), mixed_context()).unwrap();
    assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Unavailable);
    let failed = rig.pids("test.gain");
    std::fs::remove_file(rig.dir.path().join("fail-mixed-start")).unwrap();
    s.propose_batch(
        Batch::new(
            "other track",
            vec![insert(DRY, 0x4113_0199, "clap:test.delay", 0)],
        ),
        ApplyContext::propose(Actor::User, Timestamp::new(3), mixed_policy()),
    )
    .unwrap();
    s.set_plugin_block_frames(64).unwrap();
    assert_eq!(rig.pids("test.gain"), failed);
    assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Unavailable);
    s.shutdown().unwrap();
}

#[test]
fn lane_start_failure_on_load_requires_explicit_retry() {
    let rig = Rig::new();
    mark(&rig, &["fail-mixed-start"]);
    let mut s = rig.service(existing("test.gain"), 128);
    std::fs::remove_file(rig.dir.path().join("fail-mixed-start")).unwrap();
    s.set_plugin_block_frames(64).unwrap();
    assert_eq!(rig.pids("test.gain").len(), 1);
    assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Unavailable);
    s.reinstantiate_plugin(Some(iid(FIXTURE_INSTANCE))).unwrap();
    assert_eq!(rig.pids("test.gain").len(), 2);
    assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Available);
    s.shutdown().unwrap();
}

#[test]
fn mixed_budget_rejected_start_does_not_poison_proposal_or_edit() {
    let rig = Rig::new();
    mark(&rig, &["mixed-budget"]);
    let mut s = rig.service(existing("test.gain"), 128);
    s.apply_batch(
        Batch::new("lanes", mixed_lanes(257).collect()),
        mixed_context(),
    )
    .unwrap();
    let mut rt = start(&mut s);
    check_mixed_gain(&s, &mut rt, -6., 0.);
    let old = rig.pids("test.gain");
    let before = s.snapshot();
    let batch = || {
        Batch::new(
            "release and write",
            mixed_clear(257).chain([set("7", 3.)]).collect(),
        )
    };
    let proposal = || ApplyContext::propose(Actor::User, Timestamp::new(3), mixed_policy());
    mark(&rig, &["fail-mixed-start"]);
    assert!(matches!(
        s.propose_batch(batch(), proposal()),
        Err(EngineServiceError::ClapRestoreUnavailable)
    ));
    assert_eq!(rig.pids("test.gain").len(), old.len() + 1);
    assert!(matches!(
        s.apply_batch(batch(), mixed_context()),
        Err(EngineServiceError::ClapRestoreUnavailable)
    ));
    assert_eq!(
        rig.pids("test.gain").len(),
        old.len() + 2,
        "the retry must try to start a child"
    );
    std::fs::remove_file(rig.dir.path().join("fail-mixed-start")).unwrap();
    assert_eq!(before.project(), s.project());
    s.apply_batch(batch(), mixed_context()).unwrap();
    check_mixed_gain(&s, &mut rt, 3., 0.);
    drop(rt);
    s.shutdown().unwrap();
}

#[test]
fn mixed_budget_undo_rejects_failed_state_restore() {
    mixed_missing_key(true, Some("reject-mixed-load"));
}

#[test]
fn mixed_budget_undo_rejects_changed_binary() {
    mixed_missing_key(true, Some("binary"));
}

#[test]
fn mixed_budget_undo_rejects_binary_changed_during_load() {
    mixed_missing_key(true, Some("touch-during-mixed-load"));
}

#[test]
fn mixed_budget_undo_rejects_candidate_pending_overflow() {
    mixed_missing_key(true, Some("capacity"));
}

#[test]
fn pending_release_large_batch() {
    let rig = Rig::new();
    mark(&rig, &["many"]);
    let mut s = rig.service(existing("test.gain"), 128);
    let pol = CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 600);
    let mut rt = start(&mut s);
    blocks(&mut rt, 6);
    let points = (7u32..)
        .filter(|i| !matches!(*i, 8 | 9))
        .take(258)
        .map(|id| point(&id.to_string(), 4.))
        .collect();
    s.apply_batch(
        Batch::new("lanes", points),
        ApplyContext::execute(Actor::User, Timestamp::new(1), pol.clone()),
    )
    .unwrap();
    blocks(&mut rt, 8);
    let before = rig.pids("test.gain");
    s.undo(&pol, false).unwrap();
    assert_ne!(before, rig.pids("test.gain"));
    blocks(&mut rt, 8);
    assert_eq!(read(&s), -6.);
    drop(rt);
    s.shutdown().unwrap();
}
