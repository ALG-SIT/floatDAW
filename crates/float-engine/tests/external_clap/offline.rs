use super::*;
use float_engine::ExportConfig;
use std::sync::mpsc;

pub(super) fn config(rig: &Rig) -> ExportConfig {
    ExportConfig {
        output_path: rig.dir.path().join("mix.wav"),
        target_hz: 48000,
        bits_per_sample: 24,
        range_kind: "loop".into(),
        is_stem: false,
        tail_seconds: 0.,
    }
}
pub(super) fn export(rig: &Rig, s: &mut EngineService) -> Result<Vec<f32>, String> {
    range(rig, s, 0)
}
fn range(rig: &Rig, s: &mut EngineService, start: u64) -> Result<Vec<f32>, String> {
    s.set_export_manifest_dir(rig.dir.path().join("manifests"));
    let mut config = config(rig);
    let tail = if start == 0 { 0 } else { 127 };
    config.tail_seconds = tail as f32 / 48000.;
    assert!(s.transport().set_loop(true, start, start + 4097 - tail));
    let path = config.output_path.clone();
    let (tx, rx) = mpsc::channel();
    s.export_audio(
        config,
        Box::new(move |p| {
            if p.done {
                tx.send(p.error).unwrap()
            }
        }),
    )
    .map_err(|e| e.to_string())?;
    if let Some(err) = rx.recv_timeout(Duration::from_secs(60)).unwrap() {
        return Err(err);
    }
    let mut reader = hound::WavReader::open(path).unwrap();
    assert_eq!(reader.duration(), 4097);
    Ok(reader
        .samples::<i32>()
        .map(|x| x.unwrap() as f32 / 8388608.)
        .collect())
}
#[test]
fn clap_stems_match_solo_exports_and_reap_private_children() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    let live = *rig.pids("test.gain").last().unwrap();
    s.set_export_manifest_dir(rig.dir.path().join("manifests"));
    assert!(s.transport().set_loop(true, 0, 4097));
    let (tx, rx) = mpsc::channel();
    s.export_audio(
        ExportConfig {
            is_stem: true,
            ..config(&rig)
        },
        Box::new(move |p| {
            if p.done {
                tx.send(p).unwrap();
            }
        }),
    )
    .unwrap();
    let done = rx.recv_timeout(Duration::from_secs(60)).unwrap();
    assert_eq!(done.error, None);
    private_exited(&rig, "test.gain", live);
    let files = done.artifact.unwrap().files;
    assert_eq!(files.len(), 2);
    for id in [DRY, WET] {
        let track = TrackId::from_uuid(uid(id));
        let file = files.iter().find(|f| f.track_id == Some(track)).unwrap();
        let solo = |enabled| {
            Command::SetTrackParam(float_core::SetTrackParam {
                track,
                value: float_core::TrackParam::Solo(enabled),
            })
        };
        apply(&mut s, vec![solo(true)]);
        let mix = export(&rig, &mut s).unwrap();
        assert!(peak(&mix) > 0.);
        assert!(
            std::fs::read(&file.path).unwrap() == std::fs::read(config(&rig).output_path).unwrap()
        );
        std::fs::remove_file(config(&rig).output_path).unwrap();
        apply(&mut s, vec![solo(false)]);
    }
}

#[test]
fn committed_state_without_live_save() {
    for case in ["stateless", "save-rejected", "lane", "savehang"] {
        let rig = Rig::new();
        let (mut s, id) = match case {
            "stateless" => {
                let mut s =
                    rig.service((midi_project(audio(signal()).0), PlaybackMedia::new()), 128);
                apply(&mut s, vec![wet("clap:test.synth")]);
                (s, "test.synth")
            }
            "savehang" => (rig.service(existing("test.savehang"), 128), "test.savehang"),
            "lane" => (rig.service(automated("7", 6.), 128), "test.gain"),
            _ => {
                std::fs::write(rig.dir.path().join("fail-save"), []).unwrap();
                (
                    rig.service(seed_blob(&rig, "test.gain", &(-9f64).to_le_bytes()), 128),
                    "test.gain",
                )
            }
        };
        let before = s.project().clone();
        let live = rig.pids(id)[0];
        let pcm = export(&rig, &mut s).unwrap();
        assert!(peak(&pcm) > 0.1);
        assert!(!rig.dir.path().join("saved").exists());
        assert_eq!(s.project(), &before);
        assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Available);
        assert_ne!(rig.pids(id).last(), Some(&live));
    }
}
#[test]
fn mixed_capture_only_saves_vst3() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    apply(
        &mut s,
        vec![insert(DRY, 805, "vst3:dev.floatdaw.sandbox-gain-test", 0)],
    );
    std::fs::write(rig.dir.path().join("fail-save"), []).unwrap();
    export(&rig, &mut s).unwrap();
    let saved = |id| {
        s.project()
            .tracks()
            .iter()
            .flat_map(|t| t.chain())
            .find(|x| x.id() == iid(id))
            .unwrap()
            .state_ref()
            .is_some()
    };
    assert!(saved(805));
    assert!(!saved(FIXTURE_INSTANCE));
    // The Service thread uses the asynchronous capture worker, unlike the
    // direct API above. Neither path may ask the live CLAP child to save.
    std::fs::remove_file(config(&rig).output_path).unwrap();
    let (service, rt) = float_engine::EngineServiceThread::spawn(s).unwrap();
    let (tx, rx) = mpsc::channel();
    service
        .export_audio(
            config(&rig),
            Box::new(move |p| {
                if p.done {
                    tx.send(p.error).unwrap()
                }
            }),
        )
        .unwrap();
    assert_eq!(rx.recv_timeout(Duration::from_secs(60)).unwrap(), None);
    assert!(!rig.dir.path().join("saved").exists());
    drop(rt);
    service.shutdown().unwrap();
}
#[test]
fn save_and_export_cannot_share_capture() {
    let rig = Rig::new();
    let s = rig.service(existing("test.gain"), 128);
    let (service, rt) = float_engine::EngineServiceThread::spawn(s).unwrap();
    let root = rig.dir.path();
    let hold = root.join("hold-save");
    std::fs::write(&hold, []).unwrap();
    std::thread::scope(|scope| {
        let save = scope.spawn(|| service.save_project(root, "test"));
        wait_for(|| root.join("saved").exists());
        let at = Instant::now();
        let err = service
            .export_audio(config(&rig), Box::new(|_| {}))
            .unwrap_err();
        eprintln!("export during save: {err:?} {:?}", at.elapsed());
        std::fs::remove_file(hold).unwrap();
        assert!(matches!(
            err,
            float_engine::EngineServiceThreadError::Service(EngineServiceError::PluginCaptureBusy)
        ));
        assert!(
            !save
                .join()
                .unwrap()
                .unwrap()
                .plugin_state_capture_incomplete
        );
    });
    drop(rt);
    service.shutdown().unwrap();
}
pub(super) fn mark(rig: &Rig, names: &[&str]) {
    for name in names {
        std::fs::write(rig.dir.path().join(name), []).unwrap();
    }
}
fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .output()
            .unwrap()
            .status
            .success()
    }
    #[cfg(windows)]
    {
        let out = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).contains(&format!("\"{pid}\""))
    }
}
fn private_exited(rig: &Rig, id: &str, live: u32) {
    let pids = rig.pids(id);
    eprintln!("{id} {pids:?}");
    assert!(alive(live));
    assert!(pids.last().is_some_and(|id| *id != live));
    for pid in pids.into_iter().filter(|&p| p != live) {
        assert!(!alive(pid), "child {pid} still alive")
    }
}
#[test]
fn unavailable_slots_warn_in_preview() {
    check_unavailable(true);
}
#[test]
fn unavailable_slots_stop_export_before_writing() {
    check_unavailable(false);
}
fn check_unavailable(preview: bool) {
    for case in ["hard", "reject", "unknown", "blob", "param"] {
        let rig = Rig::new();
        let input = match case {
            "unknown" => existing("test.missing"),
            "blob" => seed_blob(&rig, "test.gain", &[0]),
            "param" => {
                let (p, m) = existing("test.gain");
                let mut b = CommandBus::new(p);
                b.apply_batch(Batch::new("invalid", vec![set("999", 1.)]), context(1))
                    .unwrap();
                (b.project().clone(), m)
            }
            _ => existing("test.gain"),
        };
        let mut s = rig.service(input, 128);
        mark(&rig, &["render", case]);
        if preview {
            let out = s.render_current(0, 4097).unwrap();
            assert!(peak(&out.samples) > 0.);
            assert!(
                out.warnings
                    .iter()
                    .any(|w| w.instance_id == iid(FIXTURE_INSTANCE)
                        && matches!(
                            w.code,
                            "plugin_instantiate_failed"
                                | "plugin_unavailable"
                                | "plugin_state_load_failed"
                                | "plugin_parameter_invalid"
                        )),
                "{case}: {:?}",
                out.warnings
            );
        } else {
            assert_eq!(
                export(&rig, &mut s).unwrap_err(),
                format!(
                    "export_plugins_unavailable: \"old\" [{}]",
                    uid(FIXTURE_INSTANCE)
                ),
                "{case}"
            );
            assert!(!config(&rig).output_path.exists());
        }
    }
}
#[test]
fn unavailable_lane_stops_rendering() {
    let rig = Rig::new();
    let mut s = rig.service(automated("7", 6.), 128);
    mark(&rig, &["render", "lose-lane"]);
    assert!(
        matches!(s.render_current(0, 4097), Err(EngineServiceError::OfflinePluginProcessingFailed(id)) if id == iid(FIXTURE_INSTANCE))
    );
    assert!(
        export(&rig, &mut s)
            .unwrap_err()
            .contains("offline plug-in")
    );
    assert!(!config(&rig).output_path.exists());
}
#[test]
fn lane_lost_during_audio_stops_export() {
    let rig = Rig::new();
    let mut s = rig.service(automated("7", 6.), 128);
    mark(&rig, &["render", "lose-in-audio"]);
    let error = export(&rig, &mut s).err();
    assert!(rig.dir.path().join("restarted-in-audio").exists());
    assert!(error.is_some_and(|err| err.contains("offline plug-in")));
    assert!(!config(&rig).output_path.exists());
}
fn mute_wet() -> Command {
    Command::SetTrackParam(float_core::SetTrackParam {
        track: TrackId::from_uuid(uid(WET)),
        value: float_core::TrackParam::Mute(true),
    })
}
#[test]
fn unavailable_slots_outside_output_do_not_block_export() {
    for cmd in [mute_wet(), toggle(false)] {
        let rig = Rig::new();
        let (p, m) = existing("test.missing");
        let mut b = CommandBus::new(p);
        b.apply_batch(Batch::new("exclude", vec![cmd]), context(1))
            .unwrap();
        let mut s = rig.service((b.project().clone(), m), 128);
        assert!(peak(&export(&rig, &mut s).unwrap()) > 0.);
    }
}
#[test]
fn preview_reaps_muted_and_bypassed_children() {
    for cmd in [mute_wet(), toggle(false)] {
        let rig = Rig::new();
        let mut s = rig.service(existing("test.gain"), 128);
        apply(&mut s, vec![cmd]);
        let live = *rig.pids("test.gain").last().unwrap();
        s.render_current(0, 1024).unwrap();
        private_exited(&rig, "test.gain", live);
    }
}
#[test]
fn failures_do_not_publish_or_leak() {
    for fault in ["crash", "hang", "cancel"] {
        let rig = Rig::new();
        let mut s = rig.service(existing("test.gain"), 128);
        let live = *rig.pids("test.gain").last().unwrap();
        mark(&rig, &["render", "fault", fault]);
        let at = Instant::now();
        let err = if fault == "cancel" {
            s.set_export_manifest_dir(rig.dir.path().join("manifests"));
            assert!(s.transport().set_loop(true, 0, 4097));
            let (tx, rx) = mpsc::channel();
            s.export_audio(
                config(&rig),
                Box::new(move |p| {
                    if p.done {
                        tx.send(p.error).unwrap()
                    }
                }),
            )
            .unwrap();
            while !rig.dir.path().join("in-audio").exists() {
                assert!(at.elapsed() < Duration::from_secs(45));
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(s.cancel_export());
            std::fs::remove_file(rig.dir.path().join("fault")).unwrap();
            rx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap()
        } else {
            export(&rig, &mut s).unwrap_err()
        };
        eprintln!("{fault} {err} {:?}", at.elapsed());
        if fault == "cancel" {
            assert!(err.contains("cancel"));
        } else {
            assert!(err.contains("offline plug-in"), "{err}");
        }
        assert!(rig.dir.path().join("in-audio").exists());
        assert!(!config(&rig).output_path.exists());
        private_exited(&rig, "test.gain", live);
        assert_eq!(read(&s), -6.);
    }
}
fn compare(a: &[f32], b: &[f32]) {
    assert_eq!(a.len(), b.len());
    let delta = a
        .iter()
        .zip(b)
        .map(|(x, y)| (x - y).abs())
        .collect::<Vec<_>>();
    eprintln!(
        "peak={} vs {} null={} rms={}",
        peak(a),
        peak(b),
        peak(&delta),
        rms(&delta)
    );
    assert!(
        peak(&delta) < 0.000001,
        "first mismatch {:?}",
        delta.iter().position(|x| *x >= 0.000001)
    );
}
#[test]
fn first_note_uses_committed_preset() {
    aligned("preset")
}
#[test]
fn partial_block_tail_and_pdc() {
    aligned("delay")
}
#[test]
fn lane_does_not_leak_to_next_preview() {
    aligned("lane")
}
#[test]
fn override_wins_and_live_is_unchanged() {
    aligned("override")
}
fn aligned(case: &str) {
    let rig = Rig::new();
    let mut s = match case {
        "lane" => rig.service(automated("7", 6.), 128),
        "delay" => rig.service(existing("test.delay"), 128),
        "preset" => {
            mark(&rig, &["preset"]);
            let mut bus = CommandBus::new(midi_project(audio(signal()).0));
            let state = float_persist::store_plugin_state(rig.dir.path(), &[42]).unwrap();
            bus.apply_batch(
                Batch::new(
                    "preset",
                    vec![
                        wet("clap:test.synth"),
                        Command::LoadPluginPreset(float_core::LoadPluginPreset {
                            instance: iid(FIXTURE_INSTANCE),
                            preset_ref: state.hash,
                            clear_parameter_overrides: false,
                        }),
                    ],
                ),
                context(1),
            )
            .unwrap();
            rig.service((bus.project().clone(), PlaybackMedia::new()), 128)
        }
        _ => {
            let mut s = rig.service(seed_blob(&rig, "test.gain", &(-9f64).to_le_bytes()), 128);
            apply(&mut s, vec![set("7", -3.)]);
            s
        }
    };
    let id = match case {
        "preset" => "test.synth",
        "delay" => "test.delay",
        _ => "test.gain",
    };
    let offset = if case == "delay" { 137 } else { 0 };
    let lag = plan(&s, FIXTURE_INSTANCE) as usize;
    let live = *rig.pids(id).last().unwrap();
    let mut rt = start(&mut s);
    let play = |rt: &mut RtProcessor| (0..36).flat_map(|_| process(rt, 128)).collect::<Vec<_>>();
    let pcm = play(&mut rt);
    let i = (lag + offset as usize) * 2;
    let mut expected = pcm[i..i + 8194].to_vec();
    if case == "delay" {
        expected[2 * 3970..].fill(0.);
    }
    let expected = &expected[..];
    eprintln!("case={case} lag={lag}");
    assert!(peak(expected) > 0.1);
    if case == "preset" {
        assert_eq!(expected[0], 0.25);
        assert_eq!(peak(&expected[2000..]), 0.);
    }
    if case == "delay" {
        assert_eq!(lag, 165);
        assert!(expected.chunks_exact(2).all(|x| x[0] == x[1]));
    }
    if case == "override" {
        assert_eq!(read(&s), -3.);
        mark(&rig, &["render"]);
    }
    let before = s.project().clone();
    let preview = s.render_current(0, 4608).unwrap();
    compare(&pcm[i..i + 8194], &preview.samples[i..i + 8194]);
    private_exited(&rig, id, live);
    let first = range(&rig, &mut s, offset).unwrap();
    private_exited(&rig, id, live);
    compare(expected, &first);
    std::fs::remove_file(config(&rig).output_path).unwrap();
    let second = range(&rig, &mut s, offset).unwrap();
    assert_eq!(first, second);
    private_exited(&rig, id, live);
    assert_eq!(s.project(), &before);
    assert_eq!(health(&s, FIXTURE_INSTANCE), PluginHealth::Available);
    if case == "override" {
        assert!(rig.dir.path().join("offline").exists());
        assert_eq!(read(&s), -3.);
        assert!(s.transport().set_loop(false, 0, 4097));
        assert!(s.transport().seek(0));
        for _ in 0..5 {
            process(&mut rt, 128);
        }
        s.transport().play();
        let after = play(&mut rt);
        compare(&expected[4096..], &after[i + 4096..i + 8194]);
    }
    if case == "lane" {
        let without = s.render_project(&existing("test.gain").0, 0, 4097).unwrap();
        let pair = &without.samples[5000..5002];
        assert!((pair[1] - pair[0] * 10f32.powf(-6. / 20.)).abs() < 1e-6);
    }
}
#[test]
fn unresponsive_live_child_is_not_an_export_dependency() {
    let rig = Rig::new();
    let mut s = rig.service(existing("test.gain"), 128);
    mark(&rig, &["live-hang", "render"]);
    let mut rt = start(&mut s);
    wait_for(|| {
        process(&mut rt, 128);
        health(&s, FIXTURE_INSTANCE) == PluginHealth::BypassedUnhealthy
    });
    let at = Instant::now();
    let output = export(&rig, &mut s).unwrap();
    eprintln!(
        "live stalled {:?} {:?}",
        at.elapsed(),
        health(&s, FIXTURE_INSTANCE)
    );
    assert!(peak(&output) > 0.);
    assert!(!rig.dir.path().join("saved").exists());
}
