use super::*;
use std::sync::Barrier;

fn id(value: u128) -> uuid::Uuid {
    uuid::Uuid::from_u128(value)
}

/// Deterministic shared-media sources with stateful insert/send/master DSP.
fn fixture(count: usize, frames: i64) -> (Project, PlaybackMedia) {
    let meta = float_core::ProjectMeta::new(
        1,
        float_core::ProjectId::from_uuid(id(1)),
        48_000,
        float_core::TempoMap::constant(48_000, 120.0).unwrap(),
        float_core::TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let media_id = MediaId::from_uuid(id(2));
    let delay = |value, mix| {
        let mut effect = float_core::EffectInstance::new(
            InstanceId::from_uuid(id(value)),
            float_core::PluginId {
                backend: float_core::PluginBackendKind::BuiltIn,
                id: "float.delay".into(),
            },
            "delay",
            0,
        );
        effect.set_param("time_ms".into(), 3.0);
        effect.set_param("feedback".into(), 0.25);
        effect.set_param("mix".into(), mix);
        effect
    };
    let mut tracks = (0..count)
        .map(|index| {
            let clip = float_core::Clip::new(
                float_core::ClipId::from_uuid(id(100 + index as u128)),
                float_core::ClipPlacement::Absolute {
                    start: float_core::SampleTime::ZERO,
                },
                float_core::ClipExtent::samples(frames).unwrap(),
                float_core::ClipContent::Audio(
                    float_core::AudioClipContent::new(
                        media_id,
                        float_core::SampleTime::ZERO,
                        frames,
                        float_core::StretchMode::None,
                    )
                    .unwrap(),
                ),
                float_core::ClipFades::default(),
                float_core::Db::UNITY,
            )
            .unwrap();
            float_core::Track::from_parts(
                TrackId::from_uuid(id(200 + index as u128)),
                float_core::TrackKind::Audio,
                format!("Source{index}"),
                vec![clip],
                vec![delay(300 + index as u128, 0.3)],
                Vec::new(),
                float_core::TrackMixState {
                    volume: float_core::Db::new(-(index as f64) * 0.5).unwrap(),
                    ..Default::default()
                },
            )
        })
        .collect::<Vec<_>>();
    let bus = float_core::Track::from_parts(
        TrackId::from_uuid(id(400)),
        float_core::TrackKind::Bus,
        "Return",
        Vec::new(),
        vec![delay(401, 0.5)],
        Vec::new(),
        float_core::TrackMixState::default(),
    );
    let master = float_core::Track::from_parts(
        TrackId::from_uuid(id(500)),
        float_core::TrackKind::Master,
        "Master",
        Vec::new(),
        vec![delay(501, 0.2)],
        Vec::new(),
        float_core::TrackMixState::default(),
    );
    let sends = tracks
        .iter()
        .map(|track| float_core::SendRoute {
            source: track.id(),
            destination: bus.id(),
            gain: float_core::Db::UNITY,
            enabled: true,
            pre_fader: false,
            source_output: None,
            destination_input: None,
        })
        .collect();
    let mixer = float_core::MixerState::with_sends(Some(master.id()), sends);
    tracks.extend([bus, master]);
    let project = Project::new(
        meta,
        tracks,
        mixer,
        vec![float_core::MediaAsset::new(
            media_id,
            None,
            "media/offline-fixture.wav",
            "offline-fixture",
            float_core::MediaStorageMode::CopiedOriginal,
        )],
    )
    .unwrap();
    let samples = (0..frames)
        .map(|frame| ((frame as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin()) * 0.025)
        .collect::<Vec<_>>();
    let media = PlaybackMedia::from([(
        media_id,
        float_media::MediaBuffer::new(Arc::<[f32]>::from(samples), 1, 48_000).unwrap(),
    )]);
    (project, media)
}

fn jobs(project: &Project) -> Vec<(Project, Option<TrackId>)> {
    project
        .tracks()
        .iter()
        .filter(|track| track.kind() != float_core::TrackKind::Master)
        .map(|track| stem_render_project(project, track))
        .collect()
}

#[test]
fn offline_batch_permit_rejects_overlap_and_releases_on_error() {
    let (project, media) = fixture(1, 256);
    let service = EngineService::new(float_core::CommandBus::new(project), media, 32).unwrap();
    let (service, rt) = EngineServiceThread::spawn(service).unwrap();
    drop(rt);
    let (_, renderer) = service.offline_snapshot().unwrap();
    assert!(matches!(
        service.offline_snapshot(),
        Err(EngineServiceThreadError::Service(
            EngineServiceError::OfflineRenderBusy
        ))
    ));
    // Other Service requests and the original single-render lane still work.
    let snapshot = service.snapshot().unwrap();
    service
        .render_project(snapshot.project().clone(), 0, 128)
        .unwrap();
    assert!(
        renderer
            .render_project_target(snapshot.project(), 256, 0, None)
            .is_err()
    );
    drop(renderer);
    let (_, next) = service.offline_snapshot().unwrap();
    drop(next);
    assert!(service.offline_snapshot().is_ok());
}

#[test]
fn parallel_source_send_bus_and_master_pcm_matches_serial_exactly() {
    let (project, media) = fixture(2, 4096);
    let renderer = OfflineSnapshotRenderer {
        compiler: GraphCompiler::new(),
        media,
        generation: 1,
        batch_active: Arc::new(AtomicBool::new(true)),
        preroll_start: 0,
        cancelled: None,
    };
    let jobs = jobs(&project);
    let render = |_: usize, (project, target): &(Project, Option<TrackId>)| {
        renderer.render_project_target(project, 1024, 4096, *target)
    };
    let cancelled = AtomicBool::new(false);
    let (serial, _) = offline_batch::ordered_map(&jobs, 1, &cancelled, render).unwrap();
    let (parallel, _) = offline_batch::ordered_map(&jobs, 2, &cancelled, render).unwrap();
    for (serial, parallel) in serial.iter().zip(&parallel) {
        assert!(serial.samples.iter().any(|sample| sample.abs() > 1e-5));
        assert_eq!(serial.samples, parallel.samples);
        assert_eq!(serial.warnings, parallel.warnings);
    }
    assert_ne!(serial[0].samples, serial[1].samples);
    assert_ne!(serial[0].samples, serial[2].samples);

    let directory = tempfile::tempdir().unwrap();
    let export = |workers, prefix: &str| {
        offline_batch::ordered_map(&jobs, workers, &cancelled, |index, (project, target)| {
            let path = directory.path().join(format!("{prefix}-{index}.wav"));
            let config = ExportConfig {
                output_path: path.clone(),
                target_hz: 48_000,
                bits_per_sample: 24,
                range_kind: "loop".into(),
                is_stem: true,
                tail_seconds: 0.0,
            };
            render_export_graph(
                &Mutex::new(None),
                &renderer.compiler,
                project,
                &renderer.media,
                1,
                export_render_request(1024, 4096, 0)?,
                &config,
                &path,
                0.0,
                1.0,
                None,
                *target,
                &|_| {},
                &cancelled,
            )?;
            Ok::<_, EngineServiceError>(std::fs::read(path).unwrap())
        })
        .unwrap()
        .0
    };
    assert_eq!(export(1, "serial"), export(2, "parallel"));
}

#[test]
fn independent_prepared_graphs_really_overlap_without_sleep() {
    let (project, media) = fixture(2, 256);
    let jobs = jobs(&project);
    let gate = Barrier::new(2);
    let compiler = GraphCompiler::new();
    let (_, peak) = offline_batch::ordered_map(
        &jobs[..2],
        2,
        &AtomicBool::new(false),
        |_, (project, target)| {
            with_offline_graph_cancellable(
                &Mutex::new(None),
                &compiler,
                project,
                &media,
                (1, 0..i64::MAX),
                OfflineGraphRenderContext {
                    export: false,
                    cancelled: &AtomicBool::new(false),
                    master_sum_target: *target,
                },
                |graph| {
                    // Both graph/cache locks are held here. Sharing a cached session
                    // would deadlock this rendezvous instead of demonstrating overlap.
                    gate.wait();
                    let mut samples = [0.0; 256];
                    graph.start_processing();
                    graph.render_offline_block_checked(0, &mut samples).unwrap();
                    graph.stop_processing();
                    Ok(())
                },
            )
        },
    )
    .unwrap();
    assert_eq!(peak, 2);
}

#[test]
fn parallel_failure_and_cancel_join_before_staging_cleanup() {
    for cancel in [false, true] {
        let (project, media) = fixture(2, 256);
        let jobs = jobs(&project);
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("first.wav");
        std::fs::write(&destination, b"protected original").unwrap();
        let cancelled = AtomicBool::new(false);
        {
            let mut publication =
                StemExportPublication::new(&directory.path().join("stems.wav")).unwrap();
            let paths = [
                publication.stage(destination.clone()),
                publication.stage(directory.path().join("second.wav")),
            ];
            let gate = Barrier::new(2);
            let compiler = GraphCompiler::new();
            let config = ExportConfig {
                output_path: directory.path().join("stems.wav"),
                target_hz: 48_000,
                bits_per_sample: 24,
                range_kind: "loop".into(),
                is_stem: true,
                tail_seconds: 0.0,
            };
            let result = offline_batch::ordered_map(
                &jobs[..2],
                2,
                &cancelled,
                |index, (project, target)| {
                    render_export_graph(
                        &Mutex::new(None),
                        &compiler,
                        project,
                        &media,
                        1,
                        export_render_request(0, 256, 0)?,
                        &config,
                        &paths[index],
                        0.0,
                        1.0,
                        None,
                        *target,
                        &|_| {},
                        &AtomicBool::new(false),
                    )?;
                    gate.wait(); // Both staged WAV writers have closed before failure/cancel.
                    if index == 0 {
                        if cancel {
                            cancelled.store(true, Ordering::Release);
                        } else {
                            return Err(EngineServiceError::OfflineRenderWorkerUnavailable);
                        }
                    }
                    Ok(())
                },
            );
            assert!(result.is_err());
            assert!(paths.iter().all(|path| path.is_file()));
            assert_eq!(std::fs::read(&destination).unwrap(), b"protected original");
            assert!(!directory.path().join("second.wav").exists());
        }
        assert_eq!(std::fs::read(destination).unwrap(), b"protected original");
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }
}

/// Run only via scripts/benchmark_offline_batch.py, in a release executable.
#[test]
#[ignore = "release performance measurement; explicit resource budget required"]
#[allow(
    clippy::assertions_on_constants,
    reason = "Ignored fixture must compile in debug but reject debug execution"
)]
fn offline_batch_release_benchmark() {
    assert!(!cfg!(debug_assertions), "benchmark requires --release");
    let count: usize = std::env::var("FLOAT_BENCH_TRACKS")
        .unwrap()
        .parse()
        .unwrap();
    let workers: usize = std::env::var("FLOAT_BENCH_WORKERS")
        .unwrap()
        .parse()
        .unwrap();
    let phase = std::env::var("FLOAT_BENCH_PHASE").unwrap();
    assert!([8, 32].contains(&count));
    assert!([1, 2].contains(&workers));
    let (project, media) = fixture(count, 384_000);
    let jobs = project
        .tracks()
        .iter()
        .filter(|track| track.kind() != float_core::TrackKind::Master)
        .collect::<Vec<_>>();
    let compiler = GraphCompiler::new();
    let kind = std::env::var("FLOAT_BENCH_KIND").unwrap();
    let run = || {
        if kind == "analysis" {
            let (results, peak) =
                offline_batch::ordered_map(&jobs, workers, &AtomicBool::new(false), |_, track| {
                    let (project, target) = stem_render_project(&project, track);
                    let render = render_project_snapshot(
                        &Mutex::new(None),
                        &compiler,
                        &project,
                        &media,
                        1,
                        48_000,
                        384_000,
                        target,
                    )?;
                    Ok::<_, EngineServiceError>(float_dsp::analyze_interleaved(
                        &render.samples,
                        2,
                        render.sample_rate,
                        float_dsp::AnalysisKind::Full,
                    ))
                })
                .unwrap();
            let bytes = serde_json::to_vec(&results).unwrap();
            (
                results.len(),
                peak,
                blake3::hash(&bytes).to_hex().to_string(),
            )
        } else {
            assert_eq!(kind, "stems");
            let directory = tempfile::tempdir().unwrap();
            let output = directory.path().join("stems.wav");
            let mut publication = StemExportPublication::new(&output).unwrap();
            let paths = (0..jobs.len())
                .map(|index| publication.stage(directory.path().join(format!("{index}.wav"))))
                .collect::<Vec<_>>();
            let config = ExportConfig {
                output_path: output,
                target_hz: 48_000,
                bits_per_sample: 24,
                range_kind: "loop".into(),
                is_stem: true,
                tail_seconds: 0.0,
            };
            let cancelled = AtomicBool::new(false);
            let (results, peak) =
                offline_batch::ordered_map(&jobs, workers, &cancelled, |index, track| {
                    let (project, target) = stem_render_project(&project, track);
                    render_export_graph(
                        &Mutex::new(None),
                        &compiler,
                        &project,
                        &media,
                        1,
                        export_render_request(48_000, 384_000, 0)?,
                        &config,
                        &paths[index],
                        0.0,
                        1.0,
                        None,
                        target,
                        &|_| {},
                        &cancelled,
                    )
                })
                .unwrap();
            publication.publish(&cancelled).unwrap();
            let mut hash = blake3::Hasher::new();
            for index in 0..jobs.len() {
                let bytes = std::fs::read(directory.path().join(format!("{index}.wav"))).unwrap();
                hash.update(&(bytes.len() as u64).to_le_bytes());
                hash.update(&bytes);
            }
            (results.len(), peak, hash.finalize().to_hex().to_string())
        }
    };
    if phase == "warm" {
        run();
    }
    let started = Instant::now();
    let (result_count, peak, output_blake3) = run();
    let elapsed = started.elapsed().as_secs_f64();
    assert_eq!(result_count, count + 1);
    println!(
        "OFFLINE_BENCH {{\"kind\":\"{kind}\",\"source_tracks\":{count},\"sample_rate\":48000,\"start_sample\":48000,\"end_sample\":384000,\"workers\":{workers},\"peak_active_items\":{peak},\"phase\":\"{phase}\",\"seconds\":{elapsed},\"output_blake3\":\"{output_blake3}\"}}"
    );
}

fn with_insert(track: &float_core::Track, plugin: &str, latency: u32) -> float_core::Track {
    let backend = if plugin.starts_with("float.") {
        PluginBackendKind::BuiltIn
    } else {
        PluginBackendKind::Vst3
    };
    float_core::Track::from_parts(
        track.id(),
        track.kind(),
        track.name(),
        track.clips().to_vec(),
        vec![float_core::EffectInstance::new(
            track.chain()[0].id(),
            float_core::PluginId {
                backend,
                id: plugin.into(),
            },
            plugin,
            latency,
        )],
        vec![],
        Default::default(),
    )
}

fn with_other_bus(
    base: &Project,
    mut tracks: Vec<float_core::Track>,
    mut sends: Vec<float_core::SendRoute>,
) -> Project {
    let other = TrackId::from_uuid(id(410));
    tracks.insert(
        4,
        float_core::Track::from_parts(
            other,
            float_core::TrackKind::Bus,
            "Other",
            vec![],
            vec![],
            vec![],
            Default::default(),
        ),
    );
    // Only the first source also feeds Other.
    let mut send = sends[0].clone();
    send.destination = other;
    sends.push(send);
    Project::new(
        base.meta().clone(),
        tracks,
        float_core::MixerState::with_sends(Some(base.tracks()[4].id()), sends),
        vec![base.media_asset(MediaId::from_uuid(id(2))).unwrap().clone()],
    )
    .unwrap()
}

#[test]
fn stem_skips_unreachable_post_send_child_but_retains_latency_and_warnings() {
    let (base, media) = fixture(3, 4097);
    let mut tracks = base.tracks().to_vec();
    tracks[1] = with_insert(&tracks[1], "dev.floatdaw.sandbox-gain-test", 2048);
    tracks[2] = with_insert(&tracks[2], "dev.floatdaw.sandbox-gain", 0);
    let project = with_other_bus(&base, tracks, base.mixer().sends()[..2].to_vec());
    // Source, unrelated bus, shared return.
    for (index, skip) in [(0, true), (4, true), (3, false)] {
        compare_post_send_stem(&project, &media, index, skip);
    }
}

fn compare_post_send_stem(project: &Project, media: &PlaybackMedia, index: usize, skip: bool) {
    let (solo, target) = stem_render_project(project, &project.tracks()[index]);
    let directory = tempfile::tempdir().unwrap();
    let render = |is_stem: bool| {
        let path = directory.path().join(format!("{is_stem}.wav"));
        let cache = Mutex::new(None);
        let config = ExportConfig {
            output_path: path.clone(),
            target_hz: 44100,
            bits_per_sample: 24,
            range_kind: "loop".into(),
            is_stem,
            tail_seconds: 2.0,
        };
        let result = render_export_graph(
            &cache,
            &GraphCompiler::new(),
            &solo,
            media,
            1,
            export_render_request(1024, 4097, 96000).unwrap(),
            &config,
            &path,
            0.,
            1.,
            None,
            target,
            &|_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
        let calls = cache
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .graph
            .sandbox_submission_sequence_for_test(InstanceId::from_uuid(id(301)))
            .unwrap();
        (calls, result, std::fs::read(path).unwrap())
    };
    // Same solo or bus target, without pruning.
    let (before, reference, wav) = render(false);
    let (after, stem, actual) = render(true);
    assert!(before > 0, "reference must submit real sandbox blocks");
    // The active child also receives a variable number of readiness probes.
    if skip {
        assert_eq!(after, 0, "stem {index}");
    } else {
        assert!(after > 0);
    }
    assert!(reference.rendered_frames >= 4097 + 96000 + 2048);
    assert_eq!(reference.rendered_frames, stem.rendered_frames);
    assert_eq!(reference.written_frames, stem.written_frames);
    assert!(
        reference
            .warnings
            .iter()
            .any(|w| w.contains(&id(302).to_string()))
    );
    assert_eq!(reference.warnings, stem.warnings);
    assert_eq!(reference.readiness_notes, stem.readiness_notes);
    assert!(
        wav == actual,
        "resampled stem changed relative to the full render"
    );
}

#[test]
fn stem_retains_pre_fader_source_even_for_an_unrelated_bus() {
    let (base, media) = fixture(3, 512);
    let mut sends = base.mixer().sends().to_vec();
    sends[1].pre_fader = true;
    let project = with_other_bus(&base, base.tracks().to_vec(), sends);
    let other = project.tracks()[4].id();
    let mut graph = GraphCompiler::new()
        .with_offline_rendering()
        .compile(&project, &media, 1)
        .unwrap();
    graph.select_stem_sources(Some(graph.output_index_for_track(other).unwrap()));
    assert!(!graph.stem_source_skipped(0));
    assert!(!graph.stem_source_skipped(1));
    assert!(graph.stem_source_skipped(2));
}

#[test]
fn stem_routed_sources_preserve_pcm_through_master() {
    let (base, media) = fixture(3, 4097);
    for mode in ["direct", "return", "group", "sidechain"] {
        let mut tracks = base.tracks().to_vec();
        tracks[4] = with_insert(&tracks[4], "float.limiter", 0);
        let mut sends = base.mixer().sends()[..2].to_vec();
        match mode {
            "group" => {
                sends.clear();
                tracks[3] = with_insert(&tracks[3], "float.comp", 0);
            }
            "sidechain" => {
                for track in &mut tracks[..2] {
                    *track = with_insert(track, "dev.floatdaw.sandbox-multibus-test", 0);
                }
                sends.truncate(1);
                sends[0].destination = tracks[1].id();
                sends[0].source_output = Some(float_core::PluginBusPort {
                    instance: tracks[0].chain()[0].id(),
                    bus: 1,
                });
                sends[0].destination_input = Some(float_core::PluginBusPort {
                    instance: tracks[1].chain()[0].id(),
                    bus: 1,
                });
            }
            "return" => sends[0].pre_fader = true,
            _ => sends.clear(),
        }
        tracks[0].set_mute(mode != "group");
        tracks[0].set_solo(true);
        tracks[2].set_solo(true);
        let mixer = float_core::MixerState::with_sends(Some(tracks[4].id()), sends);
        let mut project = Project::new(
            base.meta().clone(),
            tracks,
            mixer,
            vec![base.media_asset(MediaId::from_uuid(id(2))).unwrap().clone()],
        )
        .unwrap();
        if mode == "group" {
            project = project
                .with_track_groups(vec![float_core::TrackOutputGroup {
                    bus: TrackId::from_uuid(id(400)),
                    members: vec![TrackId::from_uuid(id(200)), TrackId::from_uuid(id(201))],
                    collapsed: false,
                }])
                .unwrap();
        }
        for index in [0, 1, 2, 3] {
            if index == 2 && !matches!(mode, "sidechain" | "return") {
                continue;
            }
            if index == 0 && mode != "direct" {
                continue;
            }
            if matches!(mode, "sidechain" | "direct") && index == 3 {
                continue;
            }
            let (solo, target) = stem_render_project(&project, &project.tracks()[index]);
            let render = |select: bool| {
                let mut graph = GraphCompiler::new()
                    .with_offline_rendering()
                    .compile(&solo, &media, 1)
                    .unwrap();
                assert!(graph.warnings().is_empty(), "{:?}", graph.warnings());
                let target = target.map(|id| graph.output_index_for_track(id).unwrap());
                graph.set_offline_source_end(4097);
                if select {
                    graph.select_stem_sources(target);
                    // Retain the pre-fader source and both plugin bus endpoints.
                    if index == 2 {
                        assert!(!graph.stem_source_skipped(0), "{mode} source");
                        assert_eq!(
                            graph.stem_source_skipped(1),
                            mode == "return",
                            "{mode} destination"
                        );
                    }
                    if mode == "group" {
                        // A sibling is silent for a member stem, not for the bus stem.
                        assert_eq!(graph.stem_source_skipped(0), index == 1);
                        assert!(!graph.stem_source_skipped(1));
                    }
                }
                let mut pcm = vec![0f32; 2 * 8193];
                graph.start_processing();
                for (i, block) in pcm.chunks_mut(256).enumerate() {
                    graph
                        .render_offline_block_checked_with_target(i as u64 * 128, block, target)
                        .unwrap();
                }
                graph.stop_processing();
                assert_eq!(
                    pcm.iter().any(|v| v.abs() > 1e-5),
                    index != 0,
                    "{mode} {index}"
                );
                pcm.into_iter().map(f32::to_bits).collect::<Vec<_>>()
            };
            assert!(render(false) == render(true), "{mode} {index}");
        }
    }
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "only once")]
fn stem_selection_rejects_second_selection_even_without_skips() {
    let (project, media) = fixture(2, 512);
    let mut graph = GraphCompiler::new()
        .with_offline_rendering()
        .compile(&project, &media, 1)
        .unwrap();
    graph.select_stem_sources(None);
    graph.select_stem_sources(None);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "before rendering")]
fn stem_selection_rejects_used_graph() {
    let (project, media) = fixture(2, 512);
    let mut graph = GraphCompiler::new()
        .with_offline_rendering()
        .compile(&project, &media, 1)
        .unwrap();
    graph.render_offline_block(0, &mut [0.; 256]);
    graph.select_stem_sources(None);
}
