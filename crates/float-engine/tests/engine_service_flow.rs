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

fn strict_export_fixture(
    clip_gain_db: f64,
    track_gain_db: f64,
) -> (Project, HashMap<MediaId, float_media::MediaBuffer>) {
    let media_id = MediaId::from_uuid(id(0x_f601));
    let track_id = TrackId::from_uuid(id(0x_f602));
    let clip = float_core::Clip::new(
        ClipId::from_uuid(id(0x_f603)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(128).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media_id, SampleTime::ZERO, 128, StretchMode::None).unwrap(),
        ),
        float_core::ClipFades::default(),
        Db::new(clip_gain_db).unwrap(),
    )
    .unwrap();
    let track = Track::from_parts(
        track_id,
        TrackKind::Audio,
        "strict sanitizer fixture",
        vec![clip],
        Vec::new(),
        Vec::new(),
        TrackMixState {
            volume: Db::new(track_gain_db).unwrap(),
            ..TrackMixState::default()
        },
    );
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(id(0x_f604)),
            48_000,
            float_core::TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![track],
        MixerState::default(),
        vec![float_core::MediaAsset::new(
            media_id,
            None,
            "media/strict-sanitizer.wav",
            "fixture-hash",
            float_core::MediaStorageMode::CopiedOriginal,
        )],
    )
    .unwrap();
    let media = HashMap::from([(
        media_id,
        float_media::MediaBuffer::new(std::sync::Arc::<[f32]>::from(vec![0.25; 128]), 1, 48_000)
            .unwrap(),
    )]);
    (project, media)
}

fn strict_export_config(output_path: std::path::PathBuf) -> float_engine::ExportConfig {
    float_engine::ExportConfig {
        output_path,
        target_hz: 48_000,
        bits_per_sample: 24,
        range_kind: "all".into(),
        is_stem: false,
        tail_seconds: 0.0,
    }
}

fn strict_export_manifest_snapshot(
    directory: &std::path::Path,
) -> HashMap<std::path::PathBuf, Vec<u8>> {
    std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            (path.clone(), std::fs::read(path).unwrap())
        })
        .collect()
}

fn run_strict_export(
    service: &EngineServiceThread,
    output: std::path::PathBuf,
) -> float_engine::ExportProgress {
    let (sender, receiver) = std::sync::mpsc::channel();
    service
        .export_audio_strict(
            strict_export_config(output),
            None,
            Box::new(move |progress| {
                if progress.done {
                    let _ = sender.send(progress);
                }
            }),
        )
        .unwrap();
    receiver
        .recv_timeout(std::time::Duration::from_secs(30))
        .unwrap()
}

fn assert_failed_strict_export_has_no_durable_artifact(terminal: &float_engine::ExportProgress) {
    let error = terminal.error.as_deref().expect("strict export must fail");
    println!("strict export terminal error: {error}");
    if let Some(artifact) = &terminal.artifact {
        assert!(
            !artifact.durable,
            "failed strict export provenance must not be durable"
        );
        assert!(
            artifact.strict_manifests.is_empty(),
            "failed strict export must not retain completed strict manifests"
        );
    }
}

#[test]
fn strict_export_rejects_finite_db_gain_conversion_overflow_without_publishing() {
    assert!(Db::new(10_000.0).is_ok());
    assert!(!(10.0_f64.powf(10_000.0 / 20.0) as f32).is_finite());
    let directory = tempdir().unwrap();
    let manifest_dir = tempdir().unwrap();
    let output = directory.path().join("overflow.wav");
    let (project, media) = strict_export_fixture(10_000.0, 0.0);
    let mut service = EngineService::new(CommandBus::new(project), media, 16).unwrap();
    service.set_export_manifest_dir(manifest_dir.path());
    let (service, runtime) = EngineServiceThread::spawn(service).unwrap();
    let before = strict_export_manifest_snapshot(directory.path());
    let manifests_before = strict_export_manifest_snapshot(manifest_dir.path());
    let terminal = run_strict_export(&service, output.clone());
    assert_failed_strict_export_has_no_durable_artifact(&terminal);
    assert!(!output.exists(), "failed export must not publish an output");
    assert_eq!(
        strict_export_manifest_snapshot(directory.path()),
        before,
        "failure must not create or change output directory entries"
    );
    assert_eq!(
        strict_export_manifest_snapshot(manifest_dir.path()),
        manifests_before,
        "failure must not create or change manifests"
    );
    drop(runtime);
    service.shutdown().unwrap();
}

#[test]
fn export_writes_only_audio_to_output_dir_and_manifest_to_configured_dir() {
    let output_dir = tempdir().unwrap();
    let manifest_dir = tempdir().unwrap();
    let output = output_dir.path().join("mix.wav");
    let (project, media) = strict_export_fixture(0.0, 0.0);
    let mut service = EngineService::new(CommandBus::new(project), media, 16).unwrap();
    service.set_export_manifest_dir(manifest_dir.path());
    let (service, runtime) = EngineServiceThread::spawn(service).unwrap();
    let terminal = run_strict_export(&service, output.clone());
    assert!(
        terminal.error.is_none(),
        "export should complete: {:?}",
        terminal.error
    );
    let output_entries = std::fs::read_dir(output_dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(
        output_entries,
        vec![std::ffi::OsString::from("mix.wav")],
        "output directory must contain only the exported audio file"
    );
    let artifact = terminal
        .artifact
        .as_ref()
        .expect("successful export must include provenance");
    assert!(artifact.durable);
    let manifest_path = artifact
        .manifest_path
        .as_ref()
        .expect("durable export must record a manifest path");
    assert_eq!(
        manifest_path.parent(),
        Some(
            std::fs::canonicalize(manifest_dir.path())
                .unwrap()
                .as_path()
        )
    );
    assert_eq!(
        manifest_path.file_name(),
        Some(std::ffi::OsStr::new(&format!(
            "{}.float-export.json",
            artifact.job_id
        )))
    );
    let recovered = float_engine::recover_export_artifact(
        manifest_path,
        artifact.project_id,
        Some(&artifact.job_id),
    )
    .unwrap();
    assert_eq!(
        recovered.output_path,
        std::fs::canonicalize(&output).unwrap()
    );
    assert_eq!(recovered.files, artifact.files);
    // Manifests written before 0.5.0 sit beside the audio and stay recoverable.
    let mut legacy_name = recovered.output_path.file_name().unwrap().to_os_string();
    legacy_name.push(format!(".{}.float-export.json", artifact.job_id));
    let legacy_path = recovered.output_path.with_file_name(legacy_name);
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&std::fs::read(manifest_path).unwrap()).unwrap();
    legacy["manifest_path"] = serde_json::json!(legacy_path);
    std::fs::write(&legacy_path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let legacy_recovered = float_engine::recover_export_artifact(
        &legacy_path,
        artifact.project_id,
        Some(&artifact.job_id),
    )
    .unwrap();
    assert_eq!(legacy_recovered.files, artifact.files);
    std::fs::remove_file(&legacy_path).unwrap();
    drop(runtime);
    service.shutdown().unwrap();
}

#[test]
fn strict_export_rejects_finite_linear_gain_product_overflow_and_preserves_existing_artifacts() {
    let directory = tempdir().unwrap();
    let manifest_dir = tempdir().unwrap();
    let output = directory.path().join("stable.wav");
    let (project, media) = strict_export_fixture(0.0, 0.0);
    let mut service = EngineService::new(CommandBus::new(project), media, 16).unwrap();
    service.set_export_manifest_dir(manifest_dir.path());
    let (control_service, runtime) = EngineServiceThread::spawn(service).unwrap();
    let control = run_strict_export(&control_service, output.clone());
    assert!(
        control.error.is_none(),
        "unity control export should complete: {:?}",
        control.error
    );
    assert!(output.exists());
    let artifact = control
        .artifact
        .as_ref()
        .expect("successful strict export must include provenance");
    assert!(artifact.durable);
    assert_eq!(artifact.strict_manifests.len(), 1);
    let strict = &artifact.strict_manifests[0];
    println!(
        "unity strict manifest: path={} processed_project_frames={} written_project_frames={} manifest={:?}",
        strict.path.display(),
        strict.processed_project_frames,
        strict.written_project_frames,
        strict.manifest
    );
    let manifest_path = artifact
        .manifest_path
        .as_ref()
        .expect("durable export must have a manifest path");
    assert!(manifest_path.exists());
    assert_eq!(
        manifest_path.parent(),
        Some(
            std::fs::canonicalize(manifest_dir.path())
                .unwrap()
                .as_path()
        )
    );
    let persisted: float_engine::ExportArtifactProvenance =
        serde_json::from_slice(&std::fs::read(manifest_path).unwrap()).unwrap();
    assert_eq!(
        persisted.strict_manifests, artifact.strict_manifests,
        "persisted strict manifest must exactly match terminal provenance"
    );
    let recovered = float_engine::recover_export_artifact(
        manifest_path,
        artifact.project_id,
        Some(&artifact.job_id),
    )
    .unwrap();
    assert_eq!(
        recovered.files, artifact.files,
        "recovery must validate the actual output files"
    );
    let decoded = hound::WavReader::open(&output)
        .unwrap()
        .into_samples::<i32>()
        .map(Result::unwrap)
        .collect::<Vec<_>>();
    assert_eq!(
        decoded.len(),
        256,
        "mono source is exported as 128 stereo frames"
    );
    assert!(
        decoded.iter().all(|sample| *sample != 0),
        "unity control must contain audible PCM values"
    );
    drop(runtime);
    control_service.shutdown().unwrap();

    let output_before = std::fs::read(&output).unwrap();
    let manifests_before = strict_export_manifest_snapshot(manifest_dir.path());
    // Each 600 dB conversion is finite (~1e30); their f32 product overflows.
    let linear_gain = 10.0_f64.powf(600.0 / 20.0) as f32;
    assert!(linear_gain.is_finite());
    assert!((0.25_f32 * linear_gain).is_finite());
    assert!((0.25_f32 * linear_gain * linear_gain).is_infinite());
    let (project, media) = strict_export_fixture(600.0, 600.0);
    let mut service = EngineService::new(CommandBus::new(project), media, 16).unwrap();
    service.set_export_manifest_dir(manifest_dir.path());
    let (overflow_service, overflow_runtime) = EngineServiceThread::spawn(service).unwrap();
    let terminal = run_strict_export(&overflow_service, output.clone());
    assert_failed_strict_export_has_no_durable_artifact(&terminal);
    assert_eq!(
        std::fs::read(&output).unwrap(),
        output_before,
        "failed overwrite must preserve the valid WAV byte-for-byte"
    );
    assert_eq!(
        strict_export_manifest_snapshot(manifest_dir.path()),
        manifests_before,
        "failed overwrite must preserve every existing manifest"
    );
    drop(overflow_runtime);
    overflow_service.shutdown().unwrap();

    // A finite clip gain conversion overflows f32 before the existing output is published.
    assert!(!(10.0_f64.powf(10_000.0 / 20.0) as f32).is_finite());
    let (project, media) = strict_export_fixture(10_000.0, 0.0);
    let mut service = EngineService::new(CommandBus::new(project), media, 16).unwrap();
    service.set_export_manifest_dir(manifest_dir.path());
    let (conversion_service, conversion_runtime) = EngineServiceThread::spawn(service).unwrap();
    let terminal = run_strict_export(&conversion_service, output.clone());
    assert_failed_strict_export_has_no_durable_artifact(&terminal);
    assert_eq!(
        std::fs::read(&output).unwrap(),
        output_before,
        "failed conversion-overflow overwrite must preserve the valid WAV byte-for-byte"
    );
    assert_eq!(
        strict_export_manifest_snapshot(manifest_dir.path()),
        manifests_before,
        "failed conversion-overflow overwrite must preserve every existing manifest"
    );
    drop(conversion_runtime);
    conversion_service.shutdown().unwrap();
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
    assert_eq!(
        service.worker_pool_construction(),
        float_engine::WorkerPoolConstruction::Accepted
    );
    let scheduling_diagnostics = service.worker_scheduling_diagnostics().unwrap();
    let mut rt = rt;
    let mut timestamp = 3;
    let mut verify_count = 0;
    let mut verify = |service: &mut EngineService, command: Command| {
        if verify_count == 1 {
            rt.force_next_worker_pool_miss_for_test();
        }
        verify_count += 1;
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
        let mut live = [0.0_f32; 32];
        for attempt in 0..32 {
            service.transport().seek(0);
            let xruns_before = rt.xrun_count();
            rt.process(&mut live);
            let xruns_after = rt.xrun_count();
            if xruns_after == xruns_before {
                assert_eq!(live.as_slice(), offline.samples.as_slice());
                return offline.samples;
            }

            assert_eq!(
                xruns_after,
                xruns_before + 1,
                "unexpected xrun counter jump"
            );
            assert!(
                live.iter().all(|sample| *sample == 0.0),
                "seek starts a new transport epoch; deadline fallback must not replay the previous epoch"
            );
            assert!(
                attempt < 31,
                "worker pool did not produce a healthy block after bounded retries"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        unreachable!("bounded retries either produce a healthy block or assert above")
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
    drop(rt);
    service.shutdown().unwrap();
    let report = scheduling_diagnostics
        .worker_report(0)
        .expect("service diagnostic handle survives RT and service shutdown");
    assert_eq!(report.requested, None);
    assert_eq!(report.reason, float_engine::SchedulingReason::NotRequested);
}

#[test]
fn service_shutdown_immediately_after_rt_drop_keeps_real_worker_diagnostics() {
    let (project, media) = strict_export_fixture(1.0, 1.0);
    let mut service = EngineService::new(CommandBus::new(project), media, 8).unwrap();
    let rt = service
        .take_rt_processor_with_worker_pool(WorkerPoolConfig::new(2, 128, 2, 1_000_000))
        .unwrap();
    let diagnostics = service.worker_scheduling_diagnostics().unwrap();
    assert_eq!(
        service.worker_pool_construction(),
        float_engine::WorkerPoolConstruction::Accepted
    );
    drop(rt);
    service.shutdown().unwrap();
    let report = diagnostics
        .worker_report(0)
        .expect("real worker report remains readable after immediate shutdown");
    assert_eq!(report.requested, None);
    assert_eq!(report.reason, float_engine::SchedulingReason::NotRequested);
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
    opaque_state_save_pair(true);
}

#[test]
fn save_without_callback_preserves_initial_opaque_override_and_marks_incomplete() {
    opaque_state_save_pair(false);
}

fn opaque_state_save_pair(healthy: bool) {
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

    let before = service.project().clone();
    let mut rt = None;
    if healthy {
        let mut processor = service.take_rt_processor().unwrap();
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| processor.process(&mut [0.0_f32; 256]));
        assert_eq!(assert_no_alloc::violation_count(), 0);
        assert!(
            processor
                .sandbox_submission_sequence_for_test(instance)
                .unwrap()
                > 0
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while processor.sandbox_submission_completed_for_test(instance) != Some(true) {
            assert!(
                std::time::Instant::now() < deadline,
                "real helper completion"
            );
            std::thread::yield_now();
        }
        assert_eq!(service.project(), &before);
        rt = Some(processor);
    }

    let first = service
        .save_project(project_dir.path(), env!("CARGO_PKG_VERSION"))
        .unwrap();
    let first_revision = first.manifest().project_revision();
    if !healthy {
        assert!(first.plugin_state_capture_incomplete);
        let loaded = float_persist::load_project(project_dir.path())
            .into_loaded()
            .unwrap();
        let effect = &loaded.project().tracks()[0].chain()[0];
        assert_eq!(effect.params().get("gain"), Some(&0.25));
        assert!(effect.state_ref().is_none());
        assert_eq!(service.project(), &before);
        service.shutdown().unwrap();
        return;
    }
    assert!(
        !first.plugin_state_capture_incomplete,
        "exact successful backend receipt required"
    );
    let state_ref = service.project().tracks()[0].chain()[0]
        .state_ref()
        .cloned()
        .expect("save must attach the captured state through CommandBus");
    assert!(
        !float_persist::load_plugin_state(project_dir.path(), &state_ref)
            .unwrap()
            .is_empty()
    );

    let bytes = float_persist::load_plugin_state(project_dir.path(), &state_ref).unwrap();
    assert_eq!(&bytes[..4], b"FDGS");
    assert_eq!(f64::from_le_bytes(bytes[4..12].try_into().unwrap()), 0.25);
    let second = service
        .save_project(project_dir.path(), env!("CARGO_PKG_VERSION"))
        .unwrap();
    assert_eq!(second.manifest().project_revision(), first_revision);
    drop(rt);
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
    assert_eq!(timing.max_ns, 11_000_000);
    assert_eq!(
        live.callback_timing_kind,
        float_engine::CallbackTimingKind::ProcessingDuration
    );
    assert!(live.callback_p99_ns > 0);

    drop(stream);
    let shutdown = service_thread.shutdown().unwrap();
    assert_eq!(shutdown.processed_blocks, 5);
    assert_eq!(shutdown.callback_timing_kind, live.callback_timing_kind);
    assert_eq!(shutdown.callback_p99_ns, live.callback_p99_ns);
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
    let old_proxy_ref = service.project().pool()[0].proxy_ref().to_owned();
    let old_proxy_path = project_dir.path().join(&old_proxy_ref);
    let old_proxy_bytes = std::fs::read(&old_proxy_path).unwrap();
    service.save_project(project_dir.path(), "test").unwrap();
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
    assert_ne!(asset.proxy_ref(), old_proxy_ref);
    assert_eq!(std::fs::read(&old_proxy_path).unwrap(), old_proxy_bytes);
    assert!(project_dir.path().join(asset.proxy_ref()).exists());
    service.render_current(0, 100).unwrap();

    let persisted_before_save = float_persist::load_project(project_dir.path())
        .into_loaded()
        .unwrap()
        .project()
        .clone();
    assert_eq!(persisted_before_save.meta().sample_rate(), 48_000);
    assert_eq!(
        persisted_before_save.pool()[0].proxy_ref(),
        old_proxy_ref.as_str()
    );

    service.save_project(project_dir.path(), "test").unwrap();
    let saved = float_persist::load_project(project_dir.path())
        .into_loaded()
        .unwrap()
        .project()
        .clone();
    assert_eq!(saved.meta().sample_rate(), 44_100);
    let saved_asset = saved.pool().first().unwrap();
    let saved_buffer = float_media::load_playback_buffer(
        project_dir.path(),
        saved_asset,
        2,
        1,
        saved.meta().sample_rate(),
    )
    .unwrap();
    assert_eq!(saved_buffer.sample_rate(), 44_100);

    let current_proxy = project_dir.path().join(saved_asset.proxy_ref());
    let current_proxy_bytes = std::fs::read(&current_proxy).unwrap();
    let blocker = project_dir.path().join("not-a-directory");
    std::fs::write(&blocker, b"block").unwrap();
    service.enable_history_log(&blocker);
    let stable_revision = service.revision();
    assert!(service.update_sample_rate(96_000).is_err());
    assert_eq!(service.revision(), stable_revision);
    assert_eq!(service.project().meta().sample_rate(), 44_100);
    assert_eq!(std::fs::read(&current_proxy).unwrap(), current_proxy_bytes);
    let persisted_after_failure = float_persist::load_project(project_dir.path())
        .into_loaded()
        .unwrap()
        .project()
        .clone();
    assert_eq!(persisted_after_failure.meta().sample_rate(), 44_100);
}

#[test]
fn sample_rate_change_scales_audio_source_window_and_keeps_it_after_reload() {
    const SOURCE_RATE: u32 = 48_000;
    const TARGET_RATE: u32 = 96_000;
    const CLIP_START_48K: i64 = 24_000;
    const CLIP_LEN_48K: i64 = 48_000;
    const SOURCE_START_48K: i64 = 96_000;
    const SOURCE_LEN_48K: i64 = 48_000;

    let project_dir = tempdir().unwrap();
    let source_path = project_dir.path().join("offset-tone.wav");
    let mut writer = hound::WavWriter::create(
        &source_path,
        hound::WavSpec {
            channels: 1,
            sample_rate: SOURCE_RATE,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    // The source's second half is a distinct 660 Hz tone. The clip reads only
    // this one-second source window while starting a half second into the song.
    for frame in 0..(SOURCE_RATE * 4) {
        let frequency = if frame < SOURCE_RATE * 2 {
            220.0
        } else {
            660.0
        };
        let phase = std::f32::consts::TAU * frequency * frame as f32 / SOURCE_RATE as f32;
        writer.write_sample(phase.sin() * 0.4).unwrap();
    }
    writer.finalize().unwrap();

    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(id(9_510)),
            SOURCE_RATE,
            float_core::TempoMap::constant(SOURCE_RATE, 120.0).unwrap(),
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
    let media = MediaId::from_uuid(id(9_511));
    service
        .import_wav(
            &MediaImportService::new(project_dir.path(), SOURCE_RATE),
            &source_path,
            media,
            context(1),
        )
        .unwrap();

    let track = TrackId::from_uuid(id(9_512));
    let clip = ClipId::from_uuid(id(9_513));
    service
        .apply_batch(
            Batch::new(
                "offset audio clip",
                vec![
                    Command::AddTrack(AddTrack {
                        id: track,
                        kind: TrackKind::Audio,
                        name: "second-half source".into(),
                    }),
                    Command::AddClip(AddClip {
                        track,
                        clip,
                        placement: ClipPlacement::Absolute {
                            start: SampleTime::new(CLIP_START_48K).unwrap(),
                        },
                        extent: ClipExtent::samples(CLIP_LEN_48K).unwrap(),
                        content: ClipContent::Audio(
                            AudioClipContent::new(
                                media,
                                SampleTime::new(SOURCE_START_48K).unwrap(),
                                SOURCE_LEN_48K,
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

    let estimate_hz = |samples: &[f32], sample_rate: u32, start_frame: usize, end_frame: usize| {
        let mut previous = samples[start_frame * 2];
        let mut positive_crossings = 0usize;
        for frame in (start_frame + 1)..end_frame {
            let current = samples[frame * 2];
            if previous <= 0.0 && current > 0.0 {
                positive_crossings += 1;
            }
            previous = current;
        }
        positive_crossings as f64 * f64::from(sample_rate) / (end_frame - start_frame) as f64
    };

    let before = service.render_current(0, 72_000).unwrap();
    let before_window_hz = estimate_hz(&before.samples, SOURCE_RATE, 36_000, 60_000);
    assert!(
        (640.0..680.0).contains(&before_window_hz),
        "{before_window_hz}"
    );

    service.update_sample_rate(TARGET_RATE).unwrap();
    let changed_clip = service.project().clip(clip).unwrap().1;
    assert_eq!(
        changed_clip.placement,
        ClipPlacement::Absolute {
            start: SampleTime::new(CLIP_START_48K * 2).unwrap()
        }
    );
    assert_eq!(
        changed_clip.extent,
        ClipExtent::samples(CLIP_LEN_48K * 2).unwrap()
    );
    let ClipContent::Audio(changed_audio) = &changed_clip.content else {
        panic!("audio clip content must survive sample-rate change");
    };
    assert_eq!(changed_audio.source_start.get(), SOURCE_START_48K * 2);
    assert_eq!(changed_audio.source_len, SOURCE_LEN_48K * 2);

    let after = service.render_current(0, 144_000).unwrap();
    let after_window_hz = estimate_hz(&after.samples, TARGET_RATE, 72_000, 120_000);
    assert!(
        (640.0..680.0).contains(&after_window_hz),
        "{after_window_hz}"
    );
    assert!(
        after.samples[72_000 * 2..120_000 * 2]
            .iter()
            .map(|sample| f64::from(*sample).powi(2))
            .sum::<f64>()
            > 1.0
    );

    service.save_project(project_dir.path(), "test").unwrap();
    let loaded = float_persist::load_project(project_dir.path())
        .into_loaded()
        .unwrap();
    let revision = loaded.revision();
    let reopened_project = loaded.project().clone();
    assert_eq!(reopened_project.meta().sample_rate(), TARGET_RATE);
    let reopened_clip = reopened_project.clip(clip).unwrap().1;
    assert_eq!(
        reopened_clip.extent,
        ClipExtent::samples(CLIP_LEN_48K * 2).unwrap()
    );
    let ClipContent::Audio(reopened_audio) = &reopened_clip.content else {
        panic!("saved audio clip content must survive reload");
    };
    assert_eq!(reopened_audio.source_start.get(), SOURCE_START_48K * 2);
    assert_eq!(reopened_audio.source_len, SOURCE_LEN_48K * 2);

    let reopened_asset = reopened_project.media_asset(media).unwrap();
    let reopened_buffer =
        float_media::load_playback_buffer(project_dir.path(), reopened_asset, 2, 1, TARGET_RATE)
            .unwrap();
    assert_eq!(reopened_buffer.sample_rate(), TARGET_RATE);
    assert!(
        reopened_audio.source_start.get() as usize + reopened_audio.source_len as usize
            <= reopened_buffer.frames()
    );
    let reopened_service = EngineService::new(
        CommandBus::with_revision(reopened_project, revision),
        HashMap::from([(media, reopened_buffer)]),
        16,
    )
    .unwrap();
    let reopened_render = reopened_service.render_current(0, 144_000).unwrap();
    let reopened_window_hz = estimate_hz(&reopened_render.samples, TARGET_RATE, 72_000, 120_000);
    assert!(
        (640.0..680.0).contains(&reopened_window_hz),
        "{reopened_window_hz}"
    );
    reopened_service.shutdown().unwrap();
    service.shutdown().unwrap();
}
