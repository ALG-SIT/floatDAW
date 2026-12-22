use super::*;
use float_engine::ExportConfig;
use std::sync::mpsc;

fn config(rig: &Rig) -> ExportConfig {
    ExportConfig {
        output_path: rig.dir.path().join("mix.wav"),
        target_hz: 48000,
        bits_per_sample: 24,
        range_kind: "loop".into(),
        is_stem: false,
        tail_seconds: 0.,
    }
}
fn export(rig: &Rig, s: &mut EngineService) -> Result<Vec<f32>, String> {
    s.set_export_manifest_dir(rig.dir.path().join("manifests"));
    assert!(s.transport().set_loop(true, 0, 4097));
    let (tx, rx) = mpsc::channel();
    s.export_audio(
        config(rig),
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
    let mut reader = hound::WavReader::open(config(rig).output_path).unwrap();
    assert_eq!(reader.duration(), 4097);
    Ok(reader
        .samples::<i32>()
        .map(|x| x.unwrap() as f32 / 8388608.)
        .collect())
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
        assert!(format!("{err:?}").contains("PluginCaptureBusy"));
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
