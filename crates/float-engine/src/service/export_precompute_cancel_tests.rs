//! Cancelling an export while a cold pitch/stretch clip is still being precomputed.
use super::*;
use float_core::*;
use std::sync::atomic::AtomicUsize;

const SAMPLE_RATE: u32 = 48_000;
const SOURCE_FRAMES: i64 = 4 * SAMPLE_RATE as i64;
const TRACK_NAME: &str = "Stretched";

fn cold_pitch_stretch_service() -> EngineService {
    let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xec01));
    let mut audio = AudioClipContent::new(
        media_id,
        SampleTime::ZERO,
        SOURCE_FRAMES,
        StretchMode::Rate(1.5),
    )
    .unwrap();
    audio.pitch_semitones = 12.0;
    let clip = Clip::new(
        ClipId::from_uuid(uuid::Uuid::from_u128(0xec02)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(SOURCE_FRAMES * 3 / 2).unwrap(),
        ClipContent::Audio(audio),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let track = Track::with_clips(
        TrackId::from_uuid(uuid::Uuid::from_u128(0xec03)),
        TrackKind::Audio,
        TRACK_NAME,
        vec![clip],
        TrackMixState::default(),
    );
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(uuid::Uuid::from_u128(0xec04)),
        SAMPLE_RATE,
        TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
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
    let pcm: Arc<[f32]> = (0..SOURCE_FRAMES)
        .map(|frame| (frame % 127) as f32 / 127.0 - 0.5)
        .collect::<Vec<_>>()
        .into();
    let media = PlaybackMedia::from([(
        media_id,
        float_media::MediaBuffer::new(pcm, 1, SAMPLE_RATE).unwrap(),
    )]);
    let service = EngineService::new(CommandBus::new(project), media, 16).unwrap();
    // Building the live graph transformed the clip. Forget it so the export has to precompute.
    service.compiler.clear_precompile_cache_for_test();
    service
}

/// Starts an export, cancels it through the public API at the fifth cancellation poll of the
/// clip precomputation, and returns the terminal progress.
fn cancel_export_during_precompute(
    service: &mut EngineService,
    output_path: PathBuf,
    is_stem: bool,
) -> ExportProgress {
    let (started, precompute_started) = mpsc::channel();
    let (resume, resumed) = mpsc::channel::<()>();
    let started = Mutex::new(started);
    let resumed = Mutex::new(resumed);
    let polls = AtomicUsize::new(0);
    let _observer =
        crate::graph::precompile_poll_observers::observe(&service.export_cancel, move || {
            if polls.fetch_add(1, Ordering::AcqRel) + 1 == 5 {
                started.lock().unwrap().send(()).unwrap();
                // Hold the export thread inside the transform until cancellation is requested.
                resumed
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(30))
                    .unwrap();
            }
        });
    let (sender, receiver) = mpsc::channel();
    service
        .export_audio(
            ExportConfig {
                output_path,
                target_hz: SAMPLE_RATE,
                bits_per_sample: 24,
                range_kind: "all".into(),
                is_stem,
                tail_seconds: 0.0,
            },
            Box::new(move |progress| {
                let _ = sender.send(progress);
            }),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if precompute_started.try_recv().is_ok() {
            break;
        }
        if let Ok(progress) = receiver.try_recv() {
            assert!(
                !progress.done,
                "export ended before a cancellable precomputation was observed: {:?}",
                progress.error
            );
        }
        assert!(Instant::now() < deadline, "precomputation never started");
        thread::sleep(Duration::from_millis(1));
    }
    assert!(service.export_active.load(Ordering::Acquire));
    assert!(service.cancel_export());
    resume.send(()).unwrap();
    loop {
        let progress = receiver.recv_timeout(Duration::from_secs(30)).unwrap();
        if progress.done {
            return progress;
        }
    }
}

fn assert_cancelled_and_untouched(
    service: &EngineService,
    terminal: &ExportProgress,
    directory: &Path,
    existing: &Path,
    original: &[u8],
) {
    assert_eq!(terminal.error.as_deref(), Some("audio export cancelled"));
    assert!(terminal.artifact.as_ref().unwrap().files.is_empty());
    assert_eq!(std::fs::read(existing).unwrap(), original);
    assert_eq!(std::fs::read_dir(directory).unwrap().count(), 1);
    assert!(!service.export_active.load(Ordering::Acquire));
    assert!(
        service.compiler.precompile_cache_is_empty_for_test(),
        "a cancelled transform must not reach the shared cache"
    );
}

#[test]
fn mix_export_cancelled_during_clip_precompute_reports_cancellation() {
    let mut service = cold_pitch_stretch_service();
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("mix.wav");
    std::fs::write(&output, b"existing mix").unwrap();
    let terminal = cancel_export_during_precompute(&mut service, output.clone(), false);
    assert_cancelled_and_untouched(
        &service,
        &terminal,
        directory.path(),
        &output,
        b"existing mix",
    );
    service.shutdown().unwrap();
}

#[test]
fn stem_export_cancelled_during_clip_precompute_reports_cancellation() {
    let mut service = cold_pitch_stretch_service();
    let directory = tempfile::tempdir().unwrap();
    let project_name = directory.path().file_name().unwrap().to_str().unwrap();
    let stem = directory
        .path()
        .join(format!("{project_name}_{TRACK_NAME}_0.wav"));
    std::fs::write(&stem, b"existing stem").unwrap();
    let terminal =
        cancel_export_during_precompute(&mut service, directory.path().join("export.wav"), true);
    assert_cancelled_and_untouched(
        &service,
        &terminal,
        directory.path(),
        &stem,
        b"existing stem",
    );
    service.shutdown().unwrap();
}
