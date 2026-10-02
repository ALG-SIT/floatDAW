//! End-to-end WAV import, CommandBus registration/edit, save, and NullBackend playback.

use std::collections::HashMap;

use float_core::{
    Actor, AddClip, AddTrack, ApplyContext, AudioClipContent, Batch, ClipContent, ClipExtent,
    ClipId, ClipPlacement, Command, CommandBus, CommandPolicy, Db, DeleteClip, DurationValue, Edge,
    EffectInstance, Fade, FadeCurve, InstanceId, MediaId, MixerState, MoveClip, PermissionLevel,
    PluginBackendKind, PluginId, Project, ProjectId, ProjectMeta, SampleTime, SetClipGain,
    SetClipMuted, SetClipReversed, SetFade, SplitClip, StretchMode, TimeSignature, Timestamp,
    Track, TrackId, TrackKind, TrackMixState, TrimClip,
};
use float_engine::{
    AudioBackendAdapter, AudioOutputStream, CallbackTimingSummary, EngineService,
    EngineServiceThread, NullBackend, StreamRequest, WorkerPoolConfig,
};
use float_media::MediaImportService;
use tempfile::tempdir;
use uuid::Uuid;

fn id(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

#[test]
fn committed_audio_edits_are_reflected_offline_and_in_the_worker_pool_rt_graph() {
    let project_dir = tempdir().unwrap();
    let source_path = project_dir.path().join("edit-ramp.wav");
    let source = [0.1_f32, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8];
    let mut writer = hound::WavWriter::create(
        &source_path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    for sample in source {
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();

    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(id(100)),
            48_000,
            float_core::TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        Vec::new(),
        MixerState::default(),
        Vec::new(),
    )
    .unwrap();
    let mut service = EngineService::new(CommandBus::new(project), HashMap::new(), 16).unwrap();
    let media = MediaId::from_uuid(id(101));
    let imported = service
        .import_wav(
            &MediaImportService::new(project_dir.path(), 48_000),
            &source_path,
            media,
            context(1),
        )
        .unwrap();
    let track = TrackId::from_uuid(id(102));
    let clip = ClipId::from_uuid(id(103));
    let right = ClipId::from_uuid(id(104));
    service
        .apply_batch(
            Batch::new(
                "fixture",
                vec![
                    Command::AddTrack(AddTrack {
                        id: track,
                        kind: TrackKind::Audio,
                        name: "ramp".into(),
                    }),
                    Command::AddClip(AddClip {
                        track,
                        clip,
                        placement: ClipPlacement::Absolute {
                            start: SampleTime::ZERO,
                        },
                        extent: ClipExtent::samples(8).unwrap(),
                        content: ClipContent::Audio(
                            AudioClipContent::new(
                                media,
                                SampleTime::ZERO,
                                imported.buffer().frames() as i64,
                                StretchMode::None,
                            )
                            .unwrap(),
                        ),
                    }),
                ],
            ),
            context(2),
        )
        .unwrap();

    service.transport().play();
    let rt = service
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 16, 8, 1_000_000))
        .unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(48_000, 16), rt.into_callback())
        .unwrap();
    let mut timestamp = 3;
    let mut verify = |service: &mut EngineService, command: Command| {
        let edit_context = ApplyContext::execute(
            Actor::User,
            Timestamp::new(timestamp),
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 16),
        )
        .with_confirmation(true);
        service
            .apply_batch(Batch::new("audio edit", vec![command]), edit_context)
            .unwrap();
        timestamp += 1;
        let offline = service.render_current(0, 16).unwrap();
        service.transport().seek(0);
        let mut live = [0.0_f32; 32];
        stream.process_block(&mut live).unwrap();
        assert_eq!(live.as_slice(), offline.samples.as_slice());
        offline.samples
    };

    let reversed = verify(
        &mut service,
        Command::SetClipReversed(SetClipReversed {
            clip_id: clip,
            reversed: true,
        }),
    );
    assert_eq!(&reversed[..8], &[0.8, 0.8, 0.7, 0.7, 0.6, 0.6, 0.5, 0.5]);
    let muted = verify(
        &mut service,
        Command::SetClipMuted(SetClipMuted {
            clip_id: clip,
            muted: true,
        }),
    );
    assert!(muted.iter().all(|sample| *sample == 0.0));
    verify(
        &mut service,
        Command::SetClipMuted(SetClipMuted {
            clip_id: clip,
            muted: false,
        }),
    );
    verify(
        &mut service,
        Command::SetClipReversed(SetClipReversed {
            clip_id: clip,
            reversed: false,
        }),
    );

    let moved = verify(
        &mut service,
        Command::MoveClip(MoveClip {
            clip,
            to: ClipPlacement::Absolute {
                start: SampleTime::new(2).unwrap(),
            },
            track: None,
        }),
    );
    assert_eq!(&moved[..6], &[0.0, 0.0, 0.0, 0.0, 0.1, 0.1]);
    let split = verify(
        &mut service,
        Command::SplitClip(SplitClip {
            clip,
            right_clip: right,
            at: DurationValue::Samples(4),
        }),
    );
    assert_eq!(
        &split[4..20],
        &[
            0.1, 0.1, 0.2, 0.2, 0.3, 0.3, 0.4, 0.4, 0.5, 0.5, 0.6, 0.6, 0.7, 0.7, 0.8, 0.8
        ]
    );
    verify(
        &mut service,
        Command::TrimClip(TrimClip {
            clip,
            edge: Edge::Start,
            new_length: DurationValue::Samples(2),
        }),
    );
    verify(
        &mut service,
        Command::TrimClip(TrimClip {
            clip: right,
            edge: Edge::End,
            new_length: DurationValue::Samples(2),
        }),
    );
    let faded = verify(
        &mut service,
        Command::SetFade(SetFade {
            clip,
            edge: Edge::Start,
            fade: Some(Fade::new(DurationValue::Samples(2), FadeCurve::Linear).unwrap()),
        }),
    );
    assert!(faded[8] < faded[10]);
    let gained = verify(
        &mut service,
        Command::SetClipGain(SetClipGain {
            clip,
            gain: Db::new(-6.0).unwrap(),
        }),
    );
    assert!(gained[10] < 0.4);
    let deleted = verify(
        &mut service,
        Command::DeleteClip(DeleteClip { clip: right }),
    );
    assert!(deleted[12..].iter().all(|sample| *sample == 0.0));
    drop(stream);
    service.shutdown().unwrap();
}

fn context(timestamp: i64) -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(timestamp),
        CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
    )
}

#[test]
fn save_captures_live_opaque_plugin_state_once_and_reload_accepts_the_blob() {
    let project_dir = tempdir().unwrap();
    let instance = InstanceId::from_uuid(id(9_001));
    let mut effect = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: "dev.floatdaw.sandbox-gain-test".to_owned(),
        },
        "opaque-state",
        0,
    );
    effect.set_param("gain".to_owned(), 0.25);
    let track = Track::from_parts(
        TrackId::from_uuid(id(9_002)),
        TrackKind::Audio,
        "stateful",
        Vec::new(),
        vec![effect],
        Vec::new(),
        TrackMixState::default(),
    );
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(id(9_003)),
            48_000,
            float_core::TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![track],
        MixerState::default(),
        Vec::new(),
    )
    .unwrap();
    let mut service = EngineService::new_with_project_dir(
        CommandBus::new(project),
        HashMap::new(),
        16,
        project_dir.path(),
    )
    .unwrap();

    let first = service
        .save_project(project_dir.path(), env!("CARGO_PKG_VERSION"))
        .unwrap();
    let first_revision = first.manifest().project_revision();
    let state_ref = service.project().tracks()[0].chain()[0]
        .state_ref()
        .cloned()
        .expect("save must attach the captured state through CommandBus");
    assert!(
        !float_persist::load_plugin_state(project_dir.path(), &state_ref)
            .unwrap()
            .is_empty()
    );

    let second = service
        .save_project(project_dir.path(), env!("CARGO_PKG_VERSION"))
        .unwrap();
    assert_eq!(second.manifest().project_revision(), first_revision);
    service.shutdown().unwrap();

    let loaded = float_persist::load_project(project_dir.path())
        .into_loaded()
        .unwrap();
    let reloaded = EngineService::new_with_project_dir(
        CommandBus::with_revision(loaded.into_project(), first_revision),
        HashMap::new(),
        16,
        project_dir.path(),
    )
    .unwrap();
    assert_eq!(
        reloaded.render_current(0, 1).unwrap().warnings,
        vec![float_engine::GraphCompileWarning {
            code: "plugin_load_readiness_unverified",
            instance_id: instance,
        }]
    );
    reloaded.shutdown().unwrap();
}

#[test]
fn import_edit_save_and_play_runs_as_one_service_flow() {
    let project_dir = tempdir().unwrap();
    let source_dir = tempdir().unwrap();
    let source_path = source_dir.path().join("source.wav");
    let samples = [0.25, -0.5, 0.75, -1.0];
    let mut writer = hound::WavWriter::create(
        &source_path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    for sample in samples {
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();

    let tempo_map = float_core::TempoMap::constant(48_000, 120.0).unwrap();
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(id(1)),
            48_000,
            tempo_map,
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        Vec::new(),
        MixerState::default(),
        Vec::new(),
    )
    .unwrap();
    let mut service = EngineService::new(CommandBus::new(project), HashMap::new(), 32).unwrap();
    let media_id = MediaId::from_uuid(id(2));
    let imported = service
        .import_wav(
            &MediaImportService::new(project_dir.path(), 48_000),
            &source_path,
            media_id,
            context(1),
        )
        .unwrap();
    let track_id = TrackId::from_uuid(id(3));
    service
        .apply_batch(
            Batch::new(
                "Create imported clip",
                vec![
                    Command::AddTrack(AddTrack {
                        id: track_id,
                        kind: TrackKind::Audio,
                        name: "Imported audio".to_owned(),
                    }),
                    Command::AddClip(AddClip {
                        track: track_id,
                        clip: ClipId::from_uuid(id(4)),
                        placement: ClipPlacement::Absolute {
                            start: SampleTime::ZERO,
                        },
                        extent: ClipExtent::samples(imported.buffer().frames() as i64).unwrap(),
                        content: ClipContent::Audio(
                            AudioClipContent::new(
                                media_id,
                                SampleTime::ZERO,
                                imported.buffer().frames() as i64,
                                StretchMode::None,
                            )
                            .unwrap(),
                        ),
                    }),
                ],
            ),
            context(2),
        )
        .unwrap();
    service
        .save_project(project_dir.path(), env!("CARGO_PKG_VERSION"))
        .unwrap();
    assert!(project_dir.path().join("project.json").is_file());
    assert!(project_dir.path().join("manifests/current.json").is_file());

    service.transport().play();
    let rt = service.take_rt_processor().unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(48_000, 4), rt.into_callback())
        .unwrap();
    let mut output = [0.0; 8];
    stream.process_block(&mut output).unwrap();
    assert_eq!(output, [0.25, 0.25, -0.5, -0.5, 0.75, 0.75, -1.0, -1.0]);
    drop(stream);
    service.shutdown().unwrap();
}

#[test]
fn thirty_second_wav_peak_query_returns_requested_bins_across_full_range() {
    let project_dir = tempdir().unwrap();
    let source_dir = tempdir().unwrap();
    let source_path = source_dir.path().join("thirty-seconds.wav");
    let frames = 48_000usize * 30;
    let mut writer = hound::WavWriter::create(
        &source_path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    for frame in 0..frames {
        // A changing envelope makes missing/zero-filled tail ranges observable.
        let value = ((frame as f32 * 0.017).sin() * (0.2 + 0.8 * frame as f32 / frames as f32))
            .clamp(-1.0, 1.0);
        writer.write_sample(value).unwrap();
    }
    writer.finalize().unwrap();
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(id(101)),
            48_000,
            float_core::TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        Vec::new(),
        MixerState::default(),
        Vec::new(),
    )
    .unwrap();
    let mut service = EngineService::new(CommandBus::new(project), HashMap::new(), 16).unwrap();
    let media_id = MediaId::from_uuid(id(102));
    service
        .import_wav(
            &MediaImportService::new(project_dir.path(), 48_000),
            &source_path,
            media_id,
            context(1),
        )
        .unwrap();
    for bins in [4, 512, 8_192] {
        let started = std::time::Instant::now();
        let bytes = service
            .query_peaks(media_id, 0, 0, frames as u64, bins)
            .unwrap();
        eprintln!(
            "peak_harness frames={frames} requested_bins={bins} returned_bins={} elapsed_us={}",
            bytes.len() / 8,
            started.elapsed().as_micros()
        );
        assert_eq!(bytes.len(), bins as usize * 8);
        let pairs: Vec<f32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        let active = pairs
            .as_chunks::<2>()
            .0
            .iter()
            .filter(|pair| pair[1] - pair[0] > 1e-4)
            .count();
        eprintln!("peak_harness active_bins={active}/{bins}");
        assert_eq!(
            active, bins as usize,
            "every requested range must contain waveform data"
        );
    }
}

#[test]
fn resident_transport_play_reaches_first_callback_without_rebuild() {
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(id(103)),
            48_000,
            float_core::TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        Vec::new(),
        MixerState::default(),
        Vec::new(),
    )
    .unwrap();
    let mut service = EngineService::new(CommandBus::new(project), HashMap::new(), 16).unwrap();
    let transport = service.transport();
    let mut stream = NullBackend::new()
        .open_output(
            StreamRequest::stereo(48_000, 256),
            service.take_rt_processor().unwrap().into_callback(),
        )
        .unwrap();
    let received = std::time::Instant::now();
    transport.play();
    let engine_us = received.elapsed().as_micros();
    let mut output = [0.0; 512];
    stream.process_block(&mut output).unwrap();
    let callback_us = received.elapsed().as_micros();
    eprintln!("transport_harness engine_reflected_us={engine_us} first_callback_us={callback_us}");
    assert!(transport.position() > 0);
}

#[test]
fn dedicated_service_thread_commits_and_publishes_before_rt_continues() {
    let tempo_map = float_core::TempoMap::constant(48_000, 120.0).unwrap();
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(id(10)),
            48_000,
            tempo_map,
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        Vec::new(),
        MixerState::default(),
        Vec::new(),
    )
    .unwrap();
    let service = EngineService::new(CommandBus::new(project), HashMap::new(), 16).unwrap();
    let (service_thread, rt) = EngineServiceThread::spawn(service).unwrap();
    assert!(service_thread.query_plugin_health().unwrap().is_empty());
    service_thread
        .apply_batch(
            Batch::new(
                "Add threaded track",
                vec![Command::AddTrack(AddTrack {
                    id: TrackId::from_uuid(id(11)),
                    kind: TrackKind::Audio,
                    name: "Threaded".to_owned(),
                })],
            ),
            context(3),
        )
        .unwrap();

    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(48_000, 4), rt.into_callback())
        .unwrap();
    service_thread.transport().play();
    let mut output = [1.0; 8];
    stream.process_block(&mut output).unwrap();
    assert_eq!(output, [0.0; 8]);
    drop(stream);
    let metrics = service_thread.shutdown().unwrap();
    assert_eq!(metrics.graph_swaps, 1);
    assert_eq!(metrics.graphs_retired, 2);
}

#[test]
fn resident_service_thread_accepts_backend_timing_summaries() {
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(id(20)),
            48_000,
            float_core::TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        Vec::new(),
        MixerState::default(),
        Vec::new(),
    )
    .unwrap();
    let service = EngineService::new(CommandBus::new(project), HashMap::new(), 16).unwrap();
    let (service_thread, rt) = EngineServiceThread::spawn(service).unwrap();
    drop(rt);
    service_thread
        .record_callback_timing(CallbackTimingSummary {
            kind: float_engine::CallbackTimingKind::ArrivalInterval,
            total_measurement_count: 128,
            median_ns: 2_600_000,
            p99_ns: 2_750_000,
            max_ns: 3_000_000,
            xrun_count: 2,
            sample_count: 128,
        })
        .unwrap();
    let metrics = service_thread.shutdown().unwrap();
    assert_eq!(metrics.callback_median_ns, 2_600_000);
    assert_eq!(metrics.callback_p99_ns, 2_750_000);
    assert_eq!(metrics.callback_worst_ns, 3_000_000);
    assert_eq!(
        metrics.callback_timing_kind,
        float_engine::CallbackTimingKind::ArrivalInterval
    );
    assert_eq!(metrics.xrun_count, 2);
}

#[test]
fn null_backend_callbacks_update_live_service_runtime_metrics() {
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(id(21)),
            48_000,
            float_core::TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        Vec::new(),
        MixerState::default(),
        Vec::new(),
    )
    .unwrap();
    let service = EngineService::new(CommandBus::new(project), HashMap::new(), 16).unwrap();
    let (service_thread, rt) = EngineServiceThread::spawn(service).unwrap();
    let mut stream = NullBackend::new()
        .open_output(StreamRequest::stereo(48_000, 256), rt.into_callback())
        .unwrap();
    service_thread.transport().play();

    let mut output = [0.0_f32; 512];
    for _ in 0..3 {
        stream.process_block(&mut output).unwrap();
    }

    let live = service_thread.runtime_metrics().unwrap();
    assert_eq!(live.processed_blocks, 3);
    assert!(live.callback_median_ns > 0);
    assert!(live.callback_p99_ns > 0);
    assert!(live.callback_worst_ns > 0);

    stream.process_block_at(&mut output, 1_000_000).unwrap();
    // One full 48 kHz / 256-frame period was skipped (interval > 2 periods).
    stream.process_block_at(&mut output, 12_000_000).unwrap();
    let timing = stream
        .poll_events()
        .into_iter()
        .find_map(|event| match event {
            float_engine::BackendEvent::CallbackTiming(timing) => Some(timing),
            _ => None,
        })
        .expect("NullBackend timing event");
    assert_eq!(timing.xrun_count, 1);
    service_thread.record_callback_timing(timing).unwrap();

    let live = service_thread.runtime_metrics().unwrap();
    assert_eq!(live.processed_blocks, 5);
    assert_eq!(live.xrun_count, 1);
    assert_eq!(live.callback_worst_ns, 11_000_000);

    drop(stream);
    let shutdown = service_thread.shutdown().unwrap();
    assert_eq!(shutdown.processed_blocks, 5);
    assert_eq!(shutdown.xrun_count, 1);
}

/// Committing no longer `fsync`s `history.jsonl` on the Service thread, so the log is
/// written by a background thread. Every committed line must still reach disk, in
/// order, by the time an explicit save returns.
#[test]
fn background_history_log_retains_every_committed_line_through_an_explicit_save() {
    const COMMITS: usize = 200;

    let project_dir = tempdir().unwrap();
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(id(900)),
            48_000,
            float_core::TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        Vec::new(),
        MixerState::default(),
        Vec::new(),
    )
    .unwrap();
    let mut service = EngineService::new(CommandBus::new(project), HashMap::new(), 16).unwrap();
    service.enable_history_log(project_dir.path());

    let track = TrackId::from_uuid(id(901));
    service
        .apply_batch(
            Batch::new(
                "fixture",
                vec![Command::AddTrack(AddTrack {
                    id: track,
                    kind: TrackKind::Audio,
                    name: "meter".into(),
                })],
            ),
            context(1),
        )
        .unwrap();

    for step in 0..COMMITS {
        let gain = -24.0 + (step as f64) * 0.1;
        service
            .apply_batch(
                Batch::new(
                    "gain",
                    vec![Command::SetTrackParam(float_core::SetTrackParam {
                        track,
                        value: float_core::TrackParam::Volume(Db::new(gain).unwrap()),
                    })],
                ),
                context(1_000 + step as i64),
            )
            .unwrap();
    }

    service.save_project(project_dir.path(), "test").unwrap();

    let log = float_persist::read_history_log(project_dir.path());
    assert!(
        !log.truncated,
        "history log ended on a torn or corrupt line"
    );
    assert_eq!(
        log.records.len(),
        COMMITS + 1,
        "every committed batch must survive the background writer"
    );
    let revisions = log
        .records
        .iter()
        .map(|record| record.revision)
        .collect::<Vec<_>>();
    let mut sorted = revisions.clone();
    sorted.sort_unstable();
    assert_eq!(revisions, sorted, "history lines must stay in commit order");

    service.shutdown().unwrap();
}

#[test]
fn sample_rate_change_prepares_media_and_graph_before_atomic_publish() {
    let project_dir = tempdir().unwrap();
    let source_path = project_dir.path().join("rate.wav");
    let mut writer = hound::WavWriter::create(
        &source_path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    for frame in 0..4_800 {
        writer
            .write_sample((frame as f32 / 20.0).sin() * 0.25)
            .unwrap();
    }
    writer.finalize().unwrap();

    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(id(950)),
            48_000,
            float_core::TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        Vec::new(),
        MixerState::default(),
        Vec::new(),
    )
    .unwrap();
    let mut service = EngineService::new(CommandBus::new(project), HashMap::new(), 16).unwrap();
    service.enable_history_log(project_dir.path());
    service
        .import_wav(
            &MediaImportService::new(project_dir.path(), 48_000),
            &source_path,
            MediaId::from_uuid(id(951)),
            context(1),
        )
        .unwrap();
    let before = service.snapshot();
    assert!(service.update_sample_rate(0).is_err());
    assert_eq!(service.revision(), before.revision());
    assert_eq!(service.project().meta().sample_rate(), 48_000);

    let revision = service.update_sample_rate(44_100).unwrap();
    assert_eq!(service.project().meta().sample_rate(), 44_100);
    assert_eq!(revision.get(), before.revision().get() + 1);
    assert!(service.snapshot().history().is_empty());
    let asset = &service.project().pool()[0];
    assert!(asset.proxy_ref().ends_with("-44100.wav"));
    assert!(project_dir.path().join(asset.proxy_ref()).exists());
    service.render_current(0, 100).unwrap();
}
