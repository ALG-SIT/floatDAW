use super::*;
use float_core::*;

fn fixture(
    start: i64,
    samples: Vec<f32>,
    effect: Option<EffectInstance>,
) -> (Project, PlaybackMedia) {
    let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xe001));
    let clip = Clip::new(
        ClipId::from_uuid(uuid::Uuid::from_u128(0xe002)),
        ClipPlacement::Absolute {
            start: SampleTime::new(start).unwrap(),
        },
        ClipExtent::samples(samples.len() as i64).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(
                media_id,
                SampleTime::ZERO,
                samples.len() as i64,
                StretchMode::None,
            )
            .unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let track = Track::from_parts(
        TrackId::from_uuid(uuid::Uuid::from_u128(0xe003)),
        TrackKind::Audio,
        "Source",
        vec![clip],
        effect.into_iter().collect(),
        vec![],
        TrackMixState::default(),
    );
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(uuid::Uuid::from_u128(0xe004)),
        48000,
        TempoMap::constant(48000, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let project = Project::new(
        meta,
        vec![track],
        MixerState::default(),
        vec![MediaAsset::new(
            media_id,
            None,
            "media/source.wav",
            "fixture",
            MediaStorageMode::CopiedOriginal,
        )],
    )
    .unwrap();
    let media = PlaybackMedia::from([(
        media_id,
        float_media::MediaBuffer::new(Arc::<[f32]>::from(samples), 1, 48000).unwrap(),
    )]);
    (project, media)
}

fn effect(id: &str) -> EffectInstance {
    EffectInstance::new(
        InstanceId::from_uuid(uuid::Uuid::from_u128(0xe005)),
        PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: id.into(),
        },
        id,
        0,
    )
}

fn bounce(project: &Project, media: &PlaybackMedia, end: u64, tail: u64, stem: bool) -> Vec<i32> {
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("bounce.wav");
    let config = ExportConfig {
        output_path: output.clone(),
        target_hz: 48000,
        bits_per_sample: 24,
        range_kind: "loop".into(),
        is_stem: stem,
        tail_seconds: 0.0,
    };
    let (project, target) = if stem {
        stem_render_project(project, &project.tracks()[0])
    } else {
        (project.clone(), None)
    };
    render_export_graph(
        &Mutex::new(None),
        &GraphCompiler::new(),
        &project,
        media,
        1,
        export_render_request(0, end, tail).unwrap(),
        &config,
        &output,
        0.0,
        1.0,
        None,
        target,
        &|_| {},
        &AtomicBool::new(false),
    )
    .unwrap();
    let reader = hound::WavReader::open(output).unwrap();
    assert_eq!(u64::from(reader.duration()), end + tail);
    reader.into_samples::<i32>().map(Result::unwrap).collect()
}

#[test]
fn export_tail_excludes_later_and_crossing_audio_sources() {
    for stem in [false, true] {
        for start in [0, 64] {
            let (project, media) = fixture(start, vec![0.25; 128], None);
            let audio = bounce(&project, &media, 64, 64, stem);
            assert_eq!(audio.len(), 256);
            assert!(
                audio[128..].iter().all(|sample| *sample == 0),
                "later arrangement leaked into tail (stem={stem}, start={start})"
            );
        }
    }
}

#[test]
fn export_tail_stops_midi_notes_but_preserves_instrument_release() {
    for stem in [false, true] {
        for late in [false, true] {
            let (base, _) = fixture(0, vec![0.0; 1], None);
            let clip = Clip::new(
                ClipId::from_uuid(uuid::Uuid::from_u128(0xe010)),
                ClipPlacement::Musical {
                    start: BeatTick::ZERO,
                },
                ClipExtent::Musical {
                    len: BeatTick::new(3 * TICKS_PER_QUARTER).unwrap(),
                },
                ClipContent::Midi(MidiClipContent {
                    notes: vec![Note::new(
                        BeatTick::new(if late { TICKS_PER_QUARTER } else { 0 }).unwrap(),
                        BeatTick::new(2 * TICKS_PER_QUARTER).unwrap(),
                        69,
                        100,
                    )],
                    events: vec![],
                    local_start: BeatTick::ZERO,
                    local_len: BeatTick::new(3 * TICKS_PER_QUARTER).unwrap(),
                }),
                ClipFades::default(),
                Db::UNITY,
            )
            .unwrap();
            let mut synth = effect("float.synth");
            synth.set_param("release_ms".into(), 10.0);
            let track = Track::from_parts(
                base.tracks()[0].id(),
                TrackKind::Midi,
                "Notes",
                vec![clip],
                vec![synth],
                vec![],
                TrackMixState::default(),
            );
            let project = Project::new(
                base.meta().clone(),
                vec![track],
                MixerState::default(),
                vec![],
            )
            .unwrap();
            let audio = bounce(&project, &PlaybackMedia::new(), 24_000, 48_000, stem);
            if late {
                assert!(
                    audio.iter().all(|sample| *sample == 0),
                    "post-range note-on leaked"
                );
            } else {
                assert!(
                    audio[48_000..60_000].iter().any(|sample| *sample != 0),
                    "instrument release was reset"
                );
                assert!(
                    audio[120_000..].iter().all(|sample| *sample == 0),
                    "crossing note was not released at range end"
                );
            }
        }
    }
}

#[test]
fn export_tail_preserves_delay_decay_after_source_cutoff() {
    let mut delay = effect("float.delay");
    delay.set_param("time_ms".into(), 1.0);
    delay.set_param("feedback".into(), 0.5);
    delay.set_param("mix".into(), 1.0);
    let mut samples = vec![0.0; 128];
    samples[0] = 0.25;
    let (project, media) = fixture(0, samples, Some(delay));
    for stem in [false, true] {
        let audio = bounce(&project, &media, 32, 128, stem);
        assert!(audio[64..].iter().any(|sample| *sample != 0));
    }
}

fn native_fixture() -> (EngineService, RtProcessor, tempfile::TempDir) {
    let mut native = effect("dev.floatdaw.sandbox-gain-test");
    // Build the same effect as an external instance, with no Project overrides.
    native = EffectInstance::new(
        native.id(),
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-gain-test".into(),
        },
        "Native state",
        0,
    );
    let (project, media) = fixture(0, vec![0.25; 1024], Some(native));
    let directory = tempfile::tempdir().unwrap();
    let mut service =
        EngineService::new_with_project_dir(CommandBus::new(project), media, 16, directory.path())
            .unwrap();
    let mut rt = service.take_rt_processor().unwrap();
    let targets = service.runtime.sandbox_capture_targets(service.project());
    assert_eq!(targets.len(), 1);
    let chain = &targets[0].chain;
    assert!(chain.has_child_process(), "same-worktree helper required");
    rt.process(&mut [0.0; 256]);
    let deadline = Instant::now() + Duration::from_secs(5);
    while !chain.input_submission_completed_for_test() {
        assert!(Instant::now() < deadline);
        thread::yield_now();
    }
    // Simulate a vendor-only preset change: update the actual native opaque
    // state, not CommandBus parameters, then immediately bounce without Save.
    let mut bytes = b"FDGS".to_vec();
    bytes.extend_from_slice(&0.75_f64.to_le_bytes());
    chain.load_state(&bytes).unwrap();
    assert_eq!(chain.save_state().unwrap(), bytes);
    assert!(
        service.project().tracks()[0].chain()[0]
            .state_ref()
            .is_none()
    );
    (service, rt, directory)
}

#[test]
fn export_captures_current_opaque_vendor_state_before_snapshot() {
    let (mut service, rt, directory) = native_fixture();
    let output = directory.path().join("native.wav");
    let (tx, rx) = mpsc::channel();
    service
        .export_audio(
            ExportConfig {
                output_path: output.clone(),
                target_hz: 48000,
                bits_per_sample: 24,
                range_kind: "all".into(),
                is_stem: false,
                tail_seconds: 0.0,
            },
            Box::new(move |progress| {
                if progress.done {
                    tx.send(progress).unwrap();
                }
            }),
        )
        .unwrap();
    let done = rx.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(done.error.is_none(), "{:?}", done.error);
    let samples: Vec<i32> = hound::WavReader::open(output)
        .unwrap()
        .into_samples::<i32>()
        .map(Result::unwrap)
        .collect();
    assert_eq!(samples.len(), 2048);
    assert!(
        (samples[512] - 1_572_864).abs() <= 2,
        "export used stale native state: {}",
        samples[512]
    );
    drop(rt);
    service.shutdown().unwrap();
}

#[test]
fn export_waits_for_pending_save_capture_and_fails_closed_on_capture_error() {
    for fail in [false, true] {
        let (mut service, rt, directory) = native_fixture();
        let targets = service.runtime.sandbox_capture_targets(service.project());
        let ids: Vec<_> = targets.iter().map(|target| target.effect.id()).collect();
        let (entered_tx, entered_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::sync_channel(1);
        service.capture_job_override = Some(Box::new(move || {
            entered_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
            if fail {
                crate::graph::ExternalPluginStateCapture {
                    states: vec![],
                    failed_instances: ids,
                    no_clap_state: Vec::new(),
                    sandbox_boundaries: vec![],
                }
            } else {
                crate::plugin_capture::capture_sandbox_targets(&targets, &AtomicBool::new(false))
            }
        }));
        let mut worker = crate::plugin_capture::PluginCaptureWorker::spawn().unwrap();
        let mut pending = None;
        let (save_tx, save_rx) = mpsc::sync_channel(1);
        dispatch_plugin_capture(
            &mut service,
            &mut worker,
            &mut pending,
            PendingSaveIntent::Save {
                project_dir: directory.path().to_path_buf(),
                app_version: "test".into(),
                context: None,
                expected_revision: None,
                response: save_tx,
            },
        );
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let output = directory.path().join("queued.wav");
        let (done_tx, done_rx) = mpsc::channel();
        let (export_tx, export_rx) = mpsc::sync_channel(1);
        dispatch_plugin_capture(
            &mut service,
            &mut worker,
            &mut pending,
            PendingSaveIntent::Export {
                config: ExportConfig {
                    output_path: output.clone(),
                    target_hz: 48000,
                    bits_per_sample: 24,
                    range_kind: "all".into(),
                    is_stem: false,
                    tail_seconds: 0.0,
                },
                strict_override: None,
                progress_callback: Box::new(move |progress| {
                    if progress.done {
                        done_tx.send(progress).unwrap();
                    }
                }),
                response: export_tx,
            },
        );
        assert!(matches!(
            export_rx.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        assert!(!output.exists());
        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let result = loop {
            if let Some(result) = worker.poll() {
                break result;
            }
            assert!(Instant::now() < deadline);
            thread::yield_now();
        };
        finish_plugin_capture(&mut service, pending.take().unwrap(), result);
        save_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        let result = export_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        if fail {
            assert!(matches!(
                result,
                Err(EngineServiceError::ExportPluginStateCaptureFailed(_))
            ));
            assert!(!output.exists());
            assert!(!service.export_active.load(Ordering::Acquire));
        } else {
            result.unwrap();
            let done = done_rx.recv_timeout(Duration::from_secs(30)).unwrap();
            assert!(done.error.is_none(), "{:?}", done.error);
            let samples: Vec<i32> = hound::WavReader::open(output)
                .unwrap()
                .into_samples::<i32>()
                .map(Result::unwrap)
                .collect();
            assert_eq!(samples.len(), 2048);
            assert!((samples[512] - 1_572_864).abs() <= 2);
        }
        // Both successful and failed capture release callback and transport gates.
        drop(
            service
                .runtime
                .begin_plugin_control_capture()
                .expect("capture control guard leaked"),
        );
        service.transport().play();
        assert!(
            service.transport().is_playing(),
            "transport capture guard leaked"
        );
        service.transport().stop();
        drop(rt);
        service.shutdown().unwrap();
    }
}

#[test]
fn export_latency_aligns_differently_latent_stems_through_master() {
    let mut samples = vec![0.0; 256];
    samples[0] = 0.125;
    samples[255] = 0.25;
    let (base, media) = fixture(0, samples, None);
    let tracks: Vec<_> = (0..2)
        .map(|index| {
            let mut clip = base.tracks()[0].clips()[0].clone();
            clip.id = ClipId::from_uuid(uuid::Uuid::from_u128(0xe100 + index));
            let mut limiter = EffectInstance::new(
                InstanceId::from_uuid(uuid::Uuid::from_u128(0xe110 + index)),
                PluginId {
                    backend: PluginBackendKind::BuiltIn,
                    id: "float.limiter".into(),
                },
                "Latency",
                0,
            );
            limiter.set_param("lookahead_ms".into(), (index + 1) as f64);
            Track::from_parts(
                TrackId::from_uuid(uuid::Uuid::from_u128(0xe120 + index)),
                TrackKind::Audio,
                "Stem",
                vec![clip],
                vec![limiter],
                vec![],
                TrackMixState::default(),
            )
        })
        .collect();
    let mut master_limiter = effect("float.limiter");
    master_limiter.set_param("lookahead_ms".into(), 3.0);
    let master = Track::from_parts(
        TrackId::from_uuid(uuid::Uuid::from_u128(0xe130)),
        TrackKind::Master,
        "Master",
        vec![],
        vec![master_limiter],
        vec![],
        TrackMixState::default(),
    );
    for first in 0..2 {
        let project = Project::new(
            base.meta().clone(),
            vec![
                tracks[first].clone(),
                tracks[1 - first].clone(),
                master.clone(),
            ],
            MixerState::default(),
            base.pool().to_vec(),
        )
        .unwrap();
        for stem in [false, true] {
            let audio = bounce(&project, &media, 256, 0, stem);
            assert_eq!(audio.len(), 512);
            let scale = if stem { 1 } else { 2 };
            for channel in 0..2 {
                assert!((audio[channel] - scale * 1_048_576).abs() <= 2);
                assert!((audio[510 + channel] - scale * 2_097_152).abs() <= 2);
            }
            assert!(audio[2..510].iter().all(|sample| *sample == 0));
        }
    }
}

#[test]
fn export_latency_trims_startup_and_retains_final_impulse() {
    for stem in [false, true] {
        for lookahead in [0.0, 1.0, 2.0] {
            let limiter = (lookahead != 0.0).then(|| {
                let mut limiter = effect("float.limiter");
                limiter.set_param("lookahead_ms".into(), lookahead);
                limiter
            });
            let mut samples = vec![0.0; 256];
            samples[0] = 0.125;
            samples[255] = 0.25;
            let (project, media) = fixture(0, samples, limiter);
            let audio = bounce(&project, &media, 256, 0, stem);
            assert_eq!(audio.len(), 512);
            for channel in 0..2 {
                assert!(
                    (audio[channel] - 1_048_576).abs() <= 2,
                    "onset shifted (stem={stem}, lookahead={lookahead})"
                );
                assert!(
                    (audio[510 + channel] - 2_097_152).abs() <= 2,
                    "final impulse lost"
                );
                assert!(audio[2..510].iter().all(|sample| *sample == 0));
            }
        }
    }
}
