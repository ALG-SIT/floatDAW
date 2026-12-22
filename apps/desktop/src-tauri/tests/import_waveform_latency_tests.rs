//! Behavioral tests for the asynchronous audio import pipeline.
//!
//! These exercise the properties that the first implementation of task 0079 got wrong:
//! event/listener ordering, mid-decode cancellation latency, protection of shared
//! content-addressed artifacts, concurrent imports of identical content, shutdown joining, and
//! rejection of stale background work. Each test drives the real facade and asserts on observed
//! events and on-disk/project state rather than on the shape of the source.

use float_core::{PermissionLevel, TrackId};
use float_desktop::{BackendStatusView, DesktopFacade, TauriSink};
use float_tools::open_project_service;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use tauri::Listener;
use tempfile::{TempDir, tempdir};
use uuid::Uuid;

/// One observed `float://import-progress` event.
#[derive(Clone, Debug)]
struct ProgressEvent {
    job_id: String,
    stage: String,
    progress: f32,
}

/// Collects progress events and answers questions about them.
#[derive(Clone, Default)]
struct ProgressLog {
    events: Arc<Mutex<Vec<ProgressEvent>>>,
}

impl ProgressLog {
    fn attach<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Self {
        let log = Self::default();
        let sink = log.events.clone();
        app.listen("float://import-progress", move |event| {
            let payload: serde_json::Value = serde_json::from_str(event.payload()).unwrap();
            sink.lock().unwrap().push(ProgressEvent {
                job_id: payload["job_id"].as_str().unwrap_or_default().to_owned(),
                stage: payload["stage"].as_str().unwrap_or_default().to_owned(),
                progress: payload["progress"].as_f64().unwrap_or_default() as f32,
            });
        });
        log
    }

    fn snapshot(&self) -> Vec<ProgressEvent> {
        self.events.lock().unwrap().clone()
    }

    fn stages_for(&self, job_id: &str) -> Vec<String> {
        self.snapshot()
            .into_iter()
            .filter(|event| event.job_id == job_id)
            .map(|event| event.stage)
            .collect()
    }

    /// Waits until `job_id` reaches a terminal stage, returning it.
    fn await_terminal(&self, job_id: &str, timeout: Duration) -> Option<String> {
        self.await_matching(
            |event| {
                (event.job_id == job_id
                    && matches!(event.stage.as_str(), "done" | "failed" | "cancelled"))
                .then(|| event.stage.clone())
            },
            timeout,
        )
    }

    /// Waits for the first event satisfying `predicate`, returning its mapped value.
    fn await_matching<T>(
        &self,
        predicate: impl Fn(&ProgressEvent) -> Option<T>,
        timeout: Duration,
    ) -> Option<T> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(found) = self.snapshot().iter().find_map(&predicate) {
                return Some(found);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }
}

/// What a thread reported when it delivered the event that closed a [`DecodeGate`].
struct DecodeGateReceipt {
    thread: Option<String>,
    progress: f32,
}

/// Parks the thread delivering the first decode event past `threshold` until released.
///
/// Tauri runs a listener on the emitting thread unless its handler lock is contended, in which
/// case it queues the event, so reaching this listener does not by itself prove the worker has
/// stopped. The receipt therefore names the delivering thread for the test to check.
///
/// Dropping the gate releases the thread, so a failing test unwinds without leaving it parked.
struct DecodeGate {
    reached: mpsc::Receiver<DecodeGateReceipt>,
    release: mpsc::Sender<()>,
}

impl DecodeGate {
    fn attach<R: tauri::Runtime>(app: &tauri::AppHandle<R>, job_id: &str, threshold: f32) -> Self {
        let (reached_tx, reached) = mpsc::sync_channel(1);
        let (release, release_rx) = mpsc::channel::<()>();
        let job_id = job_id.to_owned();
        let armed = Mutex::new(Some((reached_tx, release_rx)));
        app.listen("float://import-progress", move |event| {
            let Ok(payload) = serde_json::from_str::<serde_json::Value>(event.payload()) else {
                return;
            };
            let progress = payload["progress"].as_f64().unwrap_or_default() as f32;
            if payload["job_id"].as_str() != Some(job_id.as_str())
                || payload["stage"].as_str() != Some("decode")
                || progress <= threshold
            {
                return;
            }
            let Some((reached_tx, release_rx)) = armed.lock().ok().and_then(|mut gate| gate.take())
            else {
                return;
            };
            let thread = std::thread::current().name().map(str::to_owned);
            let _ = reached_tx.send(DecodeGateReceipt { thread, progress });
            let _ = release_rx.recv();
        });
        Self { reached, release }
    }

    fn await_reached(&self, timeout: Duration) -> Option<DecodeGateReceipt> {
        self.reached.recv_timeout(timeout).ok()
    }

    fn release(self) {
        let _ = self.release.send(());
    }
}

/// A project plus the facade under test.
struct Harness {
    facade: DesktopFacade,
    service: Arc<float_engine::EngineServiceThread>,
    project_dir: PathBuf,
    _temp: TempDir,
}

fn new_harness(name: &str) -> Harness {
    let temp = tempdir().unwrap();
    let project_dir = temp.path().join(format!("{name}.floatproj"));
    let (service, rt, _) = open_project_service(&project_dir, "test").unwrap();
    drop(rt);
    let drafts = float_tools::DraftStore::default();
    let api = Arc::new(float_tools::ToolApi::new_with_draft_store(
        Arc::clone(&service),
        "desktop-test",
        PermissionLevel::ExecuteSafe,
        None,
        drafts,
    ));
    let facade = DesktopFacade::new(
        Arc::clone(&service),
        api,
        project_dir.clone(),
        "test",
        None,
        Some(0),
        Arc::new(Mutex::new(BackendStatusView::default())),
    );
    Harness {
        facade,
        service,
        project_dir,
        _temp: temp,
    }
}

impl Harness {
    fn add_track(&self, name: &str) -> TrackId {
        let track_id = TrackId::from_uuid(Uuid::new_v4());
        self.facade
            .apply_batch(float_core::Batch::new(
                format!("Add {name}"),
                vec![float_core::Command::AddTrack(float_core::AddTrack {
                    id: track_id,
                    kind: float_core::TrackKind::Audio,
                    name: name.to_owned(),
                })],
            ))
            .unwrap();
        track_id
    }

    fn media_count(&self) -> usize {
        self.service.snapshot().unwrap().project().pool().len()
    }

    fn clip_count(&self) -> usize {
        self.service
            .snapshot()
            .unwrap()
            .project()
            .tracks()
            .iter()
            .map(|track| track.clips().len())
            .sum()
    }
}

/// Writes a WAV whose decode is long enough to observe cancellation mid-flight.
fn create_test_wav(path: &Path, seconds: u32, sample_rate: u32, channels: u16) {
    let spec = hound::WavSpec {
        channels,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).unwrap();
    let total_samples = u64::from(sample_rate) * u64::from(seconds) * u64::from(channels);
    for i in 0..total_samples {
        let value = (i as f32 * 2.0 * std::f32::consts::PI / sample_rate as f32).sin();
        writer.write_sample((value * 32767.0) as i16).unwrap();
    }
    writer.finalize().unwrap();
}

fn read_file(path: &Path) -> Vec<u8> {
    std::fs::read(path)
        .unwrap_or_else(|e| panic!("expected {} to be readable: {e}", path.display()))
}

fn find_one(dir: &Path) -> PathBuf {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("expected {} to exist: {e}", dir.display()))
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_file())
        .collect();
    assert_eq!(
        entries.len(),
        1,
        "expected exactly one file in {}, found {entries:?}",
        dir.display()
    );
    entries.pop().unwrap()
}

/// The caller supplies the job id, so a listener can always be installed before work starts.
///
/// This is the race the first implementation had: the backend minted the id and returned it
/// from `invoke`, so a cache hit could emit its terminal event before the client subscribed,
/// and the client then waited forever.
#[test]
fn client_supplied_job_id_lets_a_fast_import_be_observed() {
    let harness = new_harness("job_id");
    let app = tauri::test::mock_app();
    let log = ProgressLog::attach(app.handle());

    let wav = harness.project_dir.parent().unwrap().join("short.wav");
    create_test_wav(&wav, 1, 44_100, 2);
    let track = harness.add_track("Track 1");

    // Prime the caches so the second import is a pure cache hit and finishes almost instantly.
    let first = "job-cold".to_owned();
    let returned = harness
        .facade
        .import_media_to_track(
            TauriSink(app.handle().clone()),
            &wav,
            track,
            0,
            first.clone(),
        )
        .unwrap();
    assert_eq!(
        returned, first,
        "the facade must honour the caller's job id"
    );
    assert_eq!(
        log.await_terminal(&first, Duration::from_secs(30))
            .as_deref(),
        Some("done")
    );

    // The cache hit path: every event still carries the id the caller already knew.
    let second = "job-warm".to_owned();
    harness
        .facade
        .import_media_to_track(
            TauriSink(app.handle().clone()),
            &wav,
            track,
            0,
            second.clone(),
        )
        .unwrap();
    assert_eq!(
        log.await_terminal(&second, Duration::from_secs(30))
            .as_deref(),
        Some("done"),
        "cache-hit import must reach a terminal stage"
    );
    assert!(
        log.stages_for(&second).iter().all(|_| true) && !log.stages_for(&second).is_empty(),
        "cache-hit import must emit events under the caller's id"
    );
    assert_eq!(
        harness.clip_count(),
        2,
        "both imports should have committed"
    );
}

/// Cancelling during the decode must take effect promptly and commit nothing.
#[test]
fn mid_decode_cancellation_is_prompt_and_leaves_the_project_untouched() {
    let harness = new_harness("cancel_mid_decode");
    let app = tauri::test::mock_app();
    let log = ProgressLog::attach(app.handle());

    // Long enough that the decode is clearly in progress when we cancel.
    let wav = harness.project_dir.parent().unwrap().join("long.wav");
    create_test_wav(&wav, 240, 44_100, 2);
    let track = harness.add_track("Track 1");

    let media_before = harness.media_count();
    let clips_before = harness.clip_count();

    let job = "job-cancel".to_owned();
    // Declared after the harness and app so that a panic releases the worker before they drop.
    let gate = DecodeGate::attach(app.handle(), &job, 0.05);
    harness
        .facade
        .import_media_to_track(TauriSink(app.handle().clone()), &wav, track, 0, job.clone())
        .unwrap();

    // Wait until decode has actually started producing progress. Cancelling before any work
    // begins is the weak test the previous suite shipped; it never exercised the decode loop.
    // The worker stays parked here, so caller scheduling cannot add decode work before the
    // request and the final progress bound measures only what happens after it.
    let observed_decode = gate.await_reached(Duration::from_secs(30));
    assert!(
        observed_decode.is_some(),
        "decode should report incremental progress before completing"
    );
    let receipt = observed_decode.unwrap();
    assert_eq!(
        receipt.thread.as_deref(),
        Some(format!("import-job-{job}").as_str()),
        "the gate must park the import worker itself, or the decoder keeps running"
    );
    assert!(
        receipt.progress < 0.50,
        "the gate must hold the worker mid-decode, but progress was {}",
        receipt.progress
    );

    let max_decode_progress = || {
        log.snapshot()
            .iter()
            .filter(|event| event.job_id == job && event.stage == "decode")
            .map(|event| event.progress)
            .fold(0.0f32, f32::max)
    };

    let requested_at = Instant::now();
    harness.facade.cancel_import(&job);
    let cancel_returned = requested_at.elapsed();
    assert!(
        cancel_returned < Duration::from_millis(250),
        "cancel_import must not block on the worker; took {cancel_returned:?}"
    );
    let recorded_while_parked = max_decode_progress();
    assert!(
        recorded_while_parked <= receipt.progress,
        "decode advanced to {recorded_while_parked} past the gate at {} while parked",
        receipt.progress
    );
    gate.release();

    let terminal = log.await_terminal(&job, Duration::from_secs(60));
    assert_eq!(
        terminal.as_deref(),
        Some("cancelled"),
        "a cancel during decode must end the job as cancelled, not run to completion"
    );

    assert_eq!(
        harness.media_count(),
        media_before,
        "a cancelled import must not add a media asset"
    );
    assert_eq!(
        harness.clip_count(),
        clips_before,
        "a cancelled import must not add a clip"
    );
    assert!(
        !harness.project_dir.join("media/proxy").exists()
            || std::fs::read_dir(harness.project_dir.join("media/proxy"))
                .unwrap()
                .next()
                .is_none(),
        "a cancelled import must not leave a published proxy behind"
    );

    // The decisive check is how far the decode got, not how long it took: a wall-clock bound
    // cannot tell "aborted inside the decode loop" apart from "decoded the whole file quickly".
    // The decode stage occupies 0.05..0.50 of the progress bar, so a decode that ran to
    // completion reports ~0.50 while one abandoned just past 5% reports ~0.07.
    let max_decode_progress = max_decode_progress();
    println!(
        "FLOAT_IMPORT_CANCEL_RECEIPT thread={:?} progress_at_request={} recorded_while_parked={recorded_while_parked} max_decode={max_decode_progress} increment_after_request={} cancel_returned={cancel_returned:?} terminal={terminal:?}",
        receipt.thread,
        receipt.progress,
        max_decode_progress - receipt.progress,
    );
    assert!(
        max_decode_progress < 0.25,
        "decode must stop shortly after cancellation, but progress reached \
         {max_decode_progress} (decode completes at 0.50) — cancellation is not observed \
         inside the decode loop"
    );
}

/// Cancelling a second import of already-imported content must not delete the shared artifacts.
///
/// Proxies and originals are content-addressed and therefore shared between assets, tracks, and
/// projects. The first implementation deleted them unconditionally on cancel, destroying media
/// that existing clips were still playing.
#[test]
fn cancelling_a_repeat_import_preserves_the_shared_cached_artifacts() {
    let harness = new_harness("cache_preserve");
    let app = tauri::test::mock_app();
    let log = ProgressLog::attach(app.handle());

    let wav = harness.project_dir.parent().unwrap().join("shared.wav");
    create_test_wav(&wav, 2, 44_100, 2);
    let track = harness.add_track("Track 1");

    let first = "job-first".to_owned();
    harness
        .facade
        .import_media_to_track(
            TauriSink(app.handle().clone()),
            &wav,
            track,
            0,
            first.clone(),
        )
        .unwrap();
    assert_eq!(
        log.await_terminal(&first, Duration::from_secs(60))
            .as_deref(),
        Some("done")
    );

    let proxy_path = find_one(&harness.project_dir.join("media/proxy"));
    let original_path = find_one(&harness.project_dir.join("media/original"));
    let peaks_dir = harness.project_dir.join(float_media::PEAKS_CACHE_DIR);
    let peaks_path = find_one(&peaks_dir);
    let proxy_before = read_file(&proxy_path);
    let original_before = read_file(&original_path);
    let peaks_before = read_file(&peaks_path);
    let clips_before = harness.clip_count();

    // Second import of identical content: it is a cache hit, so cancel it right away.
    let second = "job-second".to_owned();
    harness
        .facade
        .import_media_to_track(
            TauriSink(app.handle().clone()),
            &wav,
            track,
            0,
            second.clone(),
        )
        .unwrap();
    harness.facade.cancel_import(&second);
    let terminal = log.await_terminal(&second, Duration::from_secs(30));
    assert!(
        matches!(terminal.as_deref(), Some("cancelled") | Some("done")),
        "the repeat import must reach a terminal stage, got {terminal:?}"
    );

    assert_eq!(
        read_file(&proxy_path),
        proxy_before,
        "the shared proxy must survive cancellation of a repeat import"
    );
    assert_eq!(
        read_file(&original_path),
        original_before,
        "the shared copied original must survive cancellation of a repeat import"
    );
    assert_eq!(
        read_file(&peaks_path),
        peaks_before,
        "the shared peak cache must survive cancellation of a repeat import"
    );
    assert!(
        harness.clip_count() >= clips_before,
        "cancelling a repeat import must not remove the clip created by the first import"
    );
}

/// Two concurrent imports of byte-identical content must both succeed with a valid proxy.
///
/// They resolve to the same content-addressed paths, so a non-atomic writer would let them
/// interleave into one half-written file.
#[test]
fn concurrent_imports_of_identical_content_are_safe() {
    let harness = new_harness("concurrent");
    let app = tauri::test::mock_app();
    let log = ProgressLog::attach(app.handle());

    let wav = harness.project_dir.parent().unwrap().join("same.wav");
    create_test_wav(&wav, 3, 44_100, 2);
    let track_a = harness.add_track("Track A");
    let track_b = harness.add_track("Track B");

    let jobs = ["job-a".to_owned(), "job-b".to_owned()];
    harness
        .facade
        .import_media_to_track(
            TauriSink(app.handle().clone()),
            &wav,
            track_a,
            0,
            jobs[0].clone(),
        )
        .unwrap();
    harness
        .facade
        .import_media_to_track(
            TauriSink(app.handle().clone()),
            &wav,
            track_b,
            0,
            jobs[1].clone(),
        )
        .unwrap();

    for job in &jobs {
        assert_eq!(
            log.await_terminal(job, Duration::from_secs(60)).as_deref(),
            Some("done"),
            "concurrent import {job} should complete"
        );
    }

    assert_eq!(
        harness.clip_count(),
        2,
        "both concurrent imports should have committed a clip"
    );

    // The published proxy must be a complete, readable f32 WAV, not a torn interleaving.
    let proxy_path = find_one(&harness.project_dir.join("media/proxy"));
    let reader = hound::WavReader::open(&proxy_path).expect("published proxy must be readable");
    assert_eq!(reader.spec().sample_format, hound::SampleFormat::Float);
    assert_eq!(reader.spec().bits_per_sample, 32);
    assert!(reader.duration() > 0, "published proxy must contain audio");

    // No temp files may be left behind.
    let leftovers: Vec<PathBuf> = std::fs::read_dir(harness.project_dir.join("media/proxy"))
        .unwrap()
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "temp files left behind: {leftovers:?}"
    );
}

/// A corrupted proxy must be detected and rebuilt rather than served as a cache hit.
#[test]
fn a_truncated_proxy_is_rebuilt_instead_of_being_trusted() {
    let harness = new_harness("corrupt");
    let app = tauri::test::mock_app();
    let log = ProgressLog::attach(app.handle());

    let wav = harness.project_dir.parent().unwrap().join("corrupt.wav");
    create_test_wav(&wav, 2, 44_100, 2);
    let track = harness.add_track("Track 1");

    let first = "job-cold".to_owned();
    harness
        .facade
        .import_media_to_track(
            TauriSink(app.handle().clone()),
            &wav,
            track,
            0,
            first.clone(),
        )
        .unwrap();
    assert_eq!(
        log.await_terminal(&first, Duration::from_secs(60))
            .as_deref(),
        Some("done")
    );

    // Truncate the proxy payload while leaving the header's declared length intact — exactly
    // what a crash mid-write produces.
    let proxy_path = find_one(&harness.project_dir.join("media/proxy"));
    let full = read_file(&proxy_path);
    std::fs::write(&proxy_path, &full[..full.len() / 2]).unwrap();

    let second = "job-rebuild".to_owned();
    harness
        .facade
        .import_media_to_track(
            TauriSink(app.handle().clone()),
            &wav,
            track,
            0,
            second.clone(),
        )
        .unwrap();
    assert_eq!(
        log.await_terminal(&second, Duration::from_secs(60))
            .as_deref(),
        Some("done"),
        "import over a corrupted cache entry must succeed by rebuilding"
    );
    assert_eq!(
        read_file(&proxy_path).len(),
        full.len(),
        "the truncated proxy must have been rebuilt to its full size"
    );
}

/// A commit failure must abort the job without installing peaks.
#[test]
fn a_failed_commit_reports_failure_and_skips_peak_installation() {
    let harness = new_harness("failed_commit");
    let app = tauri::test::mock_app();
    let log = ProgressLog::attach(app.handle());

    let wav = harness.project_dir.parent().unwrap().join("orphan.wav");
    create_test_wav(&wav, 1, 44_100, 2);

    // Target a track that does not exist, so AddClip cannot commit.
    let missing_track = TrackId::from_uuid(Uuid::new_v4());
    let job = "job-fail".to_owned();
    harness
        .facade
        .import_media_to_track(
            TauriSink(app.handle().clone()),
            &wav,
            missing_track,
            0,
            job.clone(),
        )
        .unwrap();

    assert_eq!(
        log.await_terminal(&job, Duration::from_secs(60)).as_deref(),
        Some("failed"),
        "a rejected commit must surface as a failed import"
    );
    assert!(
        !log.stages_for(&job).contains(&"peaks".to_owned()),
        "peak generation must not run after the commit was rejected"
    );
    assert_eq!(
        harness.media_count(),
        0,
        "a rejected commit must leave no media asset in the project"
    );
}

/// Shutdown must cancel and join every worker, even while other facade clones are alive.
#[test]
fn shutdown_cancels_and_joins_all_import_work() {
    let harness = new_harness("shutdown");
    let app = tauri::test::mock_app();
    let log = ProgressLog::attach(app.handle());

    let wav = harness.project_dir.parent().unwrap().join("shutdown.wav");
    create_test_wav(&wav, 240, 44_100, 2);
    let track = harness.add_track("Track 1");

    // A live clone stands in for the event pump / autosave timer / command handlers, which
    // each hold one. Relying on Drop alone would never fire while these exist.
    let clone = harness.facade.clone();

    let job = "job-shutdown".to_owned();
    harness
        .facade
        .import_media_to_track(TauriSink(app.handle().clone()), &wav, track, 0, job.clone())
        .unwrap();
    assert!(
        log.await_matching(
            |event| (event.job_id == job && event.stage == "decode").then_some(()),
            Duration::from_secs(30),
        )
        .is_some(),
        "the worker should be running before shutdown"
    );

    let started = Instant::now();
    harness.facade.shutdown_imports();
    let elapsed = started.elapsed();

    assert_eq!(
        clone.active_import_count(),
        0,
        "shutdown must leave no tracked jobs, even with another facade clone alive"
    );
    assert!(
        elapsed < Duration::from_secs(20),
        "shutdown joined workers but took {elapsed:?}; cancellation should make this prompt"
    );
    assert_eq!(
        log.await_terminal(&job, Duration::from_secs(5)).as_deref(),
        Some("cancelled"),
        "a worker stopped by shutdown must report cancellation"
    );

    // No new work may start after shutdown.
    let rejected = harness.facade.import_media_to_track(
        TauriSink(app.handle().clone()),
        &wav,
        track,
        0,
        "job-after".to_owned(),
    );
    assert!(
        rejected.is_err(),
        "imports must be refused once the manager is shutting down"
    );
}

/// Every synchronous media writer uses the same admission boundary as background imports.
#[test]
fn synchronous_import_is_refused_after_handoff_admission_closes() {
    let harness = new_harness("sync-handoff");
    let wav = harness.project_dir.parent().unwrap().join("late.wav");
    create_test_wav(&wav, 1, 48_000, 2);
    harness.facade.shutdown_imports();
    let result = harness.facade.import_media_path(&wav);
    assert!(
        matches!(
            result,
            Err(float_desktop::DesktopError::ImportsShuttingDown)
        ),
        "a late import wrote files and committed after import admission closed"
    );
    let zones = harness.facade.load_instrument_zones(
        float_core::InstanceId::from_uuid(Uuid::new_v4()),
        &[(0, wav)],
        &[],
        &[],
        "late sample",
    );
    assert!(matches!(
        zones,
        Err(float_desktop::DesktopError::ImportsShuttingDown)
    ));
    assert!(matches!(
        harness.facade.consolidate_clips(vec![]),
        Err(float_desktop::DesktopError::ImportsShuttingDown)
    ));
    assert_eq!(harness.media_count(), 0);
}

/// Peaks built for media the project no longer has must be rejected, not installed.
#[test]
fn peaks_for_undone_media_are_rejected() {
    let harness = new_harness("stale_peaks");
    let app = tauri::test::mock_app();
    let log = ProgressLog::attach(app.handle());

    let wav = harness.project_dir.parent().unwrap().join("undo.wav");
    create_test_wav(&wav, 1, 44_100, 2);
    let track = harness.add_track("Track 1");

    let job = "job-undo".to_owned();
    harness
        .facade
        .import_media_to_track(TauriSink(app.handle().clone()), &wav, track, 0, job.clone())
        .unwrap();
    assert_eq!(
        log.await_terminal(&job, Duration::from_secs(60)).as_deref(),
        Some("done")
    );

    let media_id = harness
        .service
        .snapshot()
        .unwrap()
        .project()
        .pool()
        .first()
        .expect("import should have registered media")
        .id();
    let buffer = float_media::MediaBuffer::new(vec![0.1f32, -0.1, 0.2, -0.2], 2, 44_100).unwrap();
    let pyramid = float_media::PeakPyramid::build(&buffer);

    // Mismatched pyramid for live media: rejected because it does not describe the buffer.
    assert!(
        !harness
            .service
            .register_peaks(media_id, pyramid.clone())
            .unwrap(),
        "peaks that do not match the live buffer must be rejected"
    );

    // Undo the import, then try to install peaks for the now-absent media.
    harness.facade.undo(true).unwrap();
    assert_eq!(
        harness.media_count(),
        0,
        "undo should have removed the imported media"
    );
    assert!(
        !harness.service.register_peaks(media_id, pyramid).unwrap(),
        "peaks for media the project no longer has must be rejected"
    );
}

/// `float-media` must honour cancellation inside the decode loop, not only at its boundaries.
#[test]
fn media_import_observer_aborts_the_decode_without_publishing() {
    let temp = tempdir().unwrap();
    let project_dir = temp.path().join("observer.floatproj");
    let wav = temp.path().join("observed.wav");
    create_test_wav(&wav, 120, 44_100, 2);

    /// Cancels once the decode passes 10%, and records how far the decode actually got.
    ///
    /// The assertion is on *work done*, not wall-clock time. A time bound cannot distinguish
    /// "aborted inside the decode loop" from "ran the whole decode quickly on a fast machine";
    /// the highest reported decode fraction can. If the loop ignores cancellation the decode
    /// runs to completion and the maximum reaches ~1.0.
    struct CancelPastTenPercent {
        cancelled: AtomicBool,
        max_decode_permille: AtomicU32,
    }
    impl float_media::ImportObserver for CancelPastTenPercent {
        fn is_cancelled(&self) -> bool {
            self.cancelled.load(Ordering::SeqCst)
        }
        fn progress(&self, stage: float_media::ImportStage, fraction: f32) {
            if stage != float_media::ImportStage::Decode {
                return;
            }
            let permille = (fraction * 1000.0) as u32;
            self.max_decode_permille
                .fetch_max(permille, Ordering::SeqCst);
            if fraction > 0.10 {
                self.cancelled.store(true, Ordering::SeqCst);
            }
        }
    }

    let importer = float_media::MediaImportService::new(&project_dir, 44_100);
    let observer = CancelPastTenPercent {
        cancelled: AtomicBool::new(false),
        max_decode_permille: AtomicU32::new(0),
    };
    let result = importer.import_wav_observed(
        &wav,
        float_core::MediaId::from_uuid(Uuid::new_v4()),
        float_media::ImportOwnership::CopyOriginal,
        &observer,
    );

    assert!(
        matches!(result, Err(float_media::MediaError::Cancelled)),
        "the decode must abort with Cancelled, got {result:?}"
    );
    let max_decode = observer.max_decode_permille.load(Ordering::SeqCst);
    assert!(
        max_decode >= 100,
        "the observer should have seen decode reach 10% before cancelling, saw {max_decode}‰"
    );
    assert!(
        max_decode < 400,
        "decode must stop shortly after the cancel flag is set, but it reached {max_decode}‰ \
         — the decode loop is not honouring cancellation"
    );
    let proxy_dir = project_dir.join("media/proxy");
    let published: Vec<PathBuf> = std::fs::read_dir(&proxy_dir)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .collect()
        })
        .unwrap_or_default();
    assert!(
        published.is_empty(),
        "a cancelled import must publish nothing, found {published:?}"
    );
}

/// Records staged latency for the report. Run with `--nocapture` to read the numbers.
#[test]
fn benchmark_import_latency_30s_and_cache_hit() {
    let harness = new_harness("bench30");
    let app = tauri::test::mock_app();
    let log = ProgressLog::attach(app.handle());

    let wav = harness.project_dir.parent().unwrap().join("bench30.wav");
    create_test_wav(&wav, 30, 44_100, 2);
    let track = harness.add_track("Track 1");

    let cold = "bench-cold".to_owned();
    let started = Instant::now();
    harness
        .facade
        .import_media_to_track(
            TauriSink(app.handle().clone()),
            &wav,
            track,
            0,
            cold.clone(),
        )
        .unwrap();
    let publish_at = log
        .await_matching(
            |event| (event.job_id == cold && event.stage == "publish").then_some(Instant::now()),
            Duration::from_secs(120),
        )
        .expect("publish stage should be reached");
    assert_eq!(
        log.await_terminal(&cold, Duration::from_secs(120))
            .as_deref(),
        Some("done")
    );
    let cold_total = started.elapsed();
    let time_to_publish = publish_at.duration_since(started);

    let warm = "bench-warm".to_owned();
    let warm_started = Instant::now();
    harness
        .facade
        .import_media_to_track(
            TauriSink(app.handle().clone()),
            &wav,
            track,
            0,
            warm.clone(),
        )
        .unwrap();
    assert_eq!(
        log.await_terminal(&warm, Duration::from_secs(60))
            .as_deref(),
        Some("done")
    );
    let warm_total = warm_started.elapsed();

    println!(
        "FLOAT_LATENCY_BENCHMARK profile={} 30s/44.1k/stereo: cold_total={cold_total:?} cold_time_to_commit={time_to_publish:?} warm_total={warm_total:?}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
}

/// Measures the 5-minute + sample-rate-conversion import that motivated the dev-profile
/// question. Ignored by default because it is a benchmark, not a correctness check.
///
/// Run with: `cargo test -p float-desktop --test import_waveform_latency_tests -- --ignored
/// --nocapture bench_5m`
#[test]
#[ignore = "benchmark; run explicitly"]
fn bench_5m_import_with_resample() {
    let harness = new_harness("bench5m");
    let app = tauri::test::mock_app();
    let log = ProgressLog::attach(app.handle());

    // 48 kHz source into a 44.1 kHz project forces the resampler, which is the dominant cost.
    let wav = harness.project_dir.parent().unwrap().join("bench5m.wav");
    create_test_wav(&wav, 300, 48_000, 2);
    let track = harness.add_track("Track 1");

    let job = "bench-5m".to_owned();
    let started = Instant::now();
    harness
        .facade
        .import_media_to_track(TauriSink(app.handle().clone()), &wav, track, 0, job.clone())
        .unwrap();
    assert_eq!(
        log.await_terminal(&job, Duration::from_secs(600))
            .as_deref(),
        Some("done")
    );
    let total = started.elapsed();
    println!(
        "FLOAT_5M_BENCHMARK profile={} opt_level_note=see-root-Cargo.toml 300s/48k->44.1k/stereo: total={total:?}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
}
