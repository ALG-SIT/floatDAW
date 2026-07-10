//! End-to-end WAV import, CommandBus registration/edit, save, and NullBackend playback.

use std::collections::HashMap;

use float_core::{
    Actor, AddClip, AddTrack, ApplyContext, AudioClipContent, Batch, ClipContent, ClipExtent,
    ClipId, ClipPlacement, Command, CommandBus, CommandPolicy, MediaId, MixerState,
    PermissionLevel, Project, ProjectId, ProjectMeta, SampleTime, StretchMode, TimeSignature,
    Timestamp, TrackId, TrackKind,
};
use float_engine::{
    AudioBackendAdapter, CallbackTimingSummary, EngineService, EngineServiceThread, NullBackend,
    StreamRequest,
};
use float_media::MediaImportService;
use tempfile::tempdir;
use uuid::Uuid;

fn id(value: u128) -> Uuid {
    Uuid::from_u128(value)
}

fn context(timestamp: i64) -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(timestamp),
        CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
    )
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
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes(b.try_into().unwrap()))
            .collect();
        let active = pairs
            .chunks_exact(2)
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
    assert_eq!(metrics.xrun_count, 2);
}
