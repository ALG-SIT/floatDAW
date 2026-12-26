//! Process watchdog for real capture persistence fixtures. Included only under cfg(test).

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, SystemTime};

const TEST: &str = "FLOAT_CAPTURE_WATCHDOG_TEST";
const ROOT: &str = "FLOAT_CAPTURE_WATCHDOG_ROOT";
const STALL: &str = "FLOAT_CAPTURE_WATCHDOG_STALL";
const CHECKPOINT: &str = "save-after-worker-publication";

struct OwnedChild {
    child: Child,
    root: PathBuf,
    reaped: bool,
}

impl OwnedChild {
    fn record(&self, event: &str) {
        use std::io::Write;
        writeln!(
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.root.join("monitor.log"))
                .unwrap(),
            "pid={} {event}",
            self.child.id()
        )
        .unwrap();
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        if !self.reaped {
            // Also reap on assertion unwind, including the deliberately inadequate RED candidate.
            let _ = self.child.kill();
            let result = self.child.wait();
            self.record(&format!("unwind-kill-wait={result:?}"));
        }
    }
}

struct Outcome {
    expired: bool,
    reaped: bool,
    status: Option<ExitStatus>,
    phase: String,
}

fn monitor(child: &mut OwnedChild, control: bool) -> Outcome {
    let startup = Instant::now() + Duration::from_secs(30);
    let mut deadline = startup;
    let mut checkpoint_seen = false;
    loop {
        let phase = fs::read_to_string(child.root.join("phase")).unwrap_or_default();
        if control && !checkpoint_seen && phase == CHECKPOINT {
            checkpoint_seen = true;
            deadline = Instant::now() + Duration::from_millis(250);
            child.record("control-checkpoint-seen deadline=250ms");
        }
        if let Some(status) = child.child.try_wait().unwrap() {
            child.reaped = true;
            child.record(&format!("try_wait-reaped status={status} phase={phase}"));
            return Outcome {
                expired: false,
                reaped: true,
                status: Some(status),
                phase,
            };
        }
        if Instant::now() >= deadline {
            child.record(&format!(
                "deadline-expired phase={phase} checkpoint_seen={checkpoint_seen}"
            ));
            // Kill only this Command-owned child; wait reaps that exact PID before returning.
            child
                .child
                .kill()
                .expect("kill owned capture fixture child");
            child.record("kill-owned-child");
            let status = child
                .child
                .wait()
                .expect("reap owned capture fixture child");
            child.reaped = true;
            child.record(&format!("wait-reaped status={status} phase={phase}"));
            return Outcome {
                expired: true,
                reaped: true,
                status: Some(status),
                phase,
            };
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Returns true in the parent. The exact child returns false and executes the real body once.
pub(crate) fn run(test: &str, control: bool) -> bool {
    if std::env::var(TEST).as_deref() == Ok(test) {
        assert!(std::env::var_os(ROOT).is_some());
        return false;
    }
    let base = std::env::var_os("FLOAT_CAPTURE_WATCHDOG_EVIDENCE_BASE")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tmp/audio-v2-r5-error-contract-evidence/fence-hardening/children")
        });
    fs::create_dir_all(&base).unwrap();
    // Atomic directory creation avoids timestamp collisions among parallel Cargo tests.
    let root = tempfile::Builder::new()
        .prefix(&format!("{}-", std::process::id()))
        .tempdir_in(base)
        .unwrap()
        .keep();
    fs::create_dir(root.join("fixtures")).unwrap();
    fs::write(root.join("test-name"), test).unwrap();
    fs::write(root.join("phase"), "child-startup-before-fixture").unwrap();
    let stdout = File::create(root.join("stdout.log")).unwrap();
    let stderr = File::create(root.join("stderr.log")).unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", test, "--nocapture"])
        .env(TEST, test)
        .env(ROOT, &root)
        .env(STALL, if control { "1" } else { "0" })
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));
    let mut child = OwnedChild {
        child: command.spawn().unwrap(),
        root: root.clone(),
        reaped: false,
    };
    child.record(&format!("spawn exact={test} control={control}"));
    let outcome = monitor(&mut child, control);
    eprintln!(
        "capture watchdog evidence={} phase={} expired={} reaped={}",
        root.display(),
        outcome.phase,
        outcome.expired,
        outcome.reaped
    );
    if control {
        assert_eq!(
            outcome.phase, CHECKPOINT,
            "probe must reach real persistence checkpoint"
        );
        assert!(outcome.expired, "probe must expire");
        assert!(outcome.reaped, "deadline must kill and reap owned child");
        assert!(
            child.child.try_wait().unwrap().is_some(),
            "owned PID still running"
        );
    } else {
        assert!(
            !outcome.expired,
            "real fixture timed out: {}",
            root.display()
        );
        assert!(
            outcome.status.unwrap().success(),
            "child failed: {}",
            root.display()
        );
        let output = fs::read_to_string(root.join("stdout.log")).unwrap();
        assert_eq!(
            output
                .lines()
                .filter(|line| *line == "running 1 test")
                .count(),
            1,
            "child must run exactly one test: {output}"
        );
        assert_eq!(
            output
                .lines()
                .filter(|line| line.starts_with("test result:"))
                .count(),
            1,
            "nested Rust counts must not be summed: {output}"
        );
        assert!(
            output
                .lines()
                .any(|line| line.starts_with("test result: ok. 1 passed; 0 failed;")),
            "zero-filter or failed child: {output}"
        );
        assert!(
            output.contains(&format!("test {test} ... ok")),
            "wrong child test: {output}"
        );
        // All private projects are under this owned directory. Keep stdout/stderr/phase evidence.
        fs::remove_dir_all(root.join("fixtures")).unwrap();
    }
    true
}

/// Retained on failure; the parent removes only its own fixtures after a healthy child exits.
pub(crate) struct Fixture(PathBuf);
impl Fixture {
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

pub(crate) fn fixture() -> Fixture {
    let root = PathBuf::from(std::env::var_os(ROOT).expect("fixture must run inside owned child"));
    fs::create_dir_all(root.join("fixtures")).unwrap();
    Fixture(tempfile::tempdir_in(root.join("fixtures")).unwrap().keep())
}

pub(crate) fn phase(phase: &str) {
    if let Some(root) = std::env::var_os(ROOT) {
        use std::io::Write;
        let root = PathBuf::from(root);
        fs::write(root.join("phase"), phase).unwrap();
        writeln!(
            fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(root.join("phases.log"))
                .unwrap(),
            "pid={} time={:?} phase={phase}",
            std::process::id(),
            SystemTime::now()
        )
        .unwrap();
    }
}

pub(crate) fn persistence_checkpoint() {
    phase(CHECKPOINT);
    if std::env::var(STALL).as_deref() == Ok("1") {
        // Real Service is stopped before its first synchronous Save, after worker publication.
        loop {
            std::thread::park();
        }
    }
}

fn real_persistence_body(
    discard_publication: bool,
    discard_fence: bool,
    discard_save: bool,
    fail_writes: bool,
) {
    use super::*;
    use crate::plugin_capture::{PluginCaptureWorker, TestCaptureJob};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, mpsc};
    phase("create-real-engine");
    let meta = float_core::ProjectMeta::new(
        float_persist::SCHEMA_VERSION,
        float_core::ProjectId::from_uuid(uuid::Uuid::new_v4()),
        48_000,
        float_core::TempoMap::constant(48_000, 120.0).unwrap(),
        float_core::TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let track = float_core::Track::new(
        TrackId::from_uuid(uuid::Uuid::new_v4()),
        float_core::TrackKind::Audio,
        "Watchdog durable readback",
    );
    let project =
        Project::new(meta, vec![track], float_core::MixerState::default(), vec![]).unwrap();
    let mut engine =
        EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
    let dir = fixture();
    let path = dir.path().join("project");
    if fail_writes {
        fs::write(&path, b"real-directory-obstruction").unwrap();
    }
    let mut worker = PluginCaptureWorker::spawn().unwrap();
    let (receipt, published) = mpsc::sync_channel(1);
    let (_advance, advances) = mpsc::channel();
    let hook = Arc::new(TestCaptureJob::new(
        Instant::now() + Duration::from_secs(30),
        receipt,
        None,
        advances,
    ));
    let published = if discard_publication {
        drop(published);
        None
    } else {
        Some(published)
    };
    engine.capture_test_current = Some(Arc::clone(&hook));
    worker.set_test_job(Some(Arc::clone(&hook)));
    let count = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&count);
    let guard = engine.transport().begin_plugin_state_capture().unwrap();
    worker
        .start(Box::new(move || {
            calls.fetch_add(1, Ordering::AcqRel);
            crate::graph::ExternalPluginStateCapture {
                states: vec![],
                failed_instances: vec![],
                no_clap_state: Vec::new(),
                sandbox_boundaries: vec![],
            }
        }))
        .unwrap();
    if let Some(published) = published {
        published.recv_timeout(Duration::from_secs(2)).unwrap();
    }
    let result = loop {
        if let Some(result) = worker.poll() {
            break result;
        }
        assert!(Instant::now() < hook.deadline);
        std::thread::sleep(Duration::from_millis(1));
    };
    // Worker publication may follow Service dequeue; require the real Release observation too.
    while !hook.published.load(Ordering::Acquire) {
        assert!(Instant::now() < hook.deadline);
        std::thread::yield_now();
    }
    let (response, saved) = mpsc::sync_channel(1);
    let (fence, completed) = mpsc::sync_channel(1);
    hook.register(fence);
    let completed = if discard_fence {
        drop(completed);
        None
    } else {
        Some(completed)
    };
    let saved = if discard_save {
        drop(saved);
        None
    } else {
        Some(saved)
    };
    // A retained reply proves persistence even if another Save reply is abandoned.
    let (second_response, second_saved) = mpsc::sync_channel(1);
    phase("actual-worker-result-published");
    // Exact production completion function: real synchronous persistence, guard and reply handling.
    finish_plugin_capture(
        &mut engine,
        PendingPluginCapture {
            skipped: vec![],
            origins: vec![],
            transport_guard: guard,
            control_guard: None,
            intents: vec![
                PendingSaveIntent::Save {
                    project_dir: path.clone(),
                    app_version: "watchdog".into(),
                    context: None,
                    expected_revision: None,
                    response,
                },
                PendingSaveIntent::Save {
                    project_dir: path.clone(),
                    app_version: "watchdog-second".into(),
                    context: None,
                    expected_revision: None,
                    response: second_response,
                },
            ],
        },
        result,
    );
    if let Some(completed) = completed {
        if discard_save {
            assert!(matches!(
                completed.try_recv(),
                Err(mpsc::TryRecvError::Empty)
            ));
        } else {
            assert!(completed.recv_timeout(Duration::from_secs(2)).unwrap());
        }
    }
    let (late, late_completed) = mpsc::sync_channel(1);
    hook.register(late);
    if discard_save {
        assert!(matches!(
            late_completed.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
    } else {
        assert!(late_completed.try_recv().unwrap());
    }
    for reply in saved.into_iter().chain(std::iter::once(second_saved)) {
        let result = reply.try_recv().unwrap();
        if fail_writes {
            assert!(matches!(result, Err(EngineServiceError::Save(_))));
        } else {
            assert!(!result.unwrap().plugin_state_capture_incomplete);
        }
    }
    if fail_writes {
        assert_eq!(fs::read(&path).unwrap(), b"real-directory-obstruction");
        phase("readback-real-write-error-obstruction-unchanged");
    } else {
        let loaded = float_persist::load_project(&path).into_loaded().unwrap();
        assert_eq!(
            loaded.project().tracks()[0].name(),
            "Watchdog durable readback"
        );
        phase(&format!(
            "readback-name={};tracks={};capture-count={};discard-publication={discard_publication};discard-fence={discard_fence};discard-save={discard_save}",
            loaded.project().tracks()[0].name(),
            loaded.project().tracks().len(),
            count.load(Ordering::Acquire)
        ));
    }
    assert_eq!(count.load(Ordering::Acquire), 1);
    assert!(!engine.transport().plugin_state_capture_active());
    assert!(engine.transport().play());
    engine.transport().stop();
    phase("durable-readback-count1-guard-released");
    assert!(worker.shutdown());
    engine.shutdown().unwrap();
    drop(worker);
    phase("clean-shutdown");
}

#[test]
fn owned_watchdog_healthy_real_persistence() {
    if run(
        "service::capture_test_watchdog::owned_watchdog_healthy_real_persistence",
        false,
    ) {
        return;
    }
    real_persistence_body(false, false, false, false);
}

#[test]
fn owned_watchdog_kills_and_reaps_stalled_real_persistence() {
    if run(
        "service::capture_test_watchdog::owned_watchdog_kills_and_reaps_stalled_real_persistence",
        true,
    ) {
        return;
    }
    real_persistence_body(false, false, false, false);
}

#[test]
fn owned_completion_dropped_publication() {
    if run(
        "service::capture_test_watchdog::owned_completion_dropped_publication",
        false,
    ) {
        return;
    }
    real_persistence_body(true, false, false, false);
}

#[test]
fn owned_completion_dropped_fence() {
    if run(
        "service::capture_test_watchdog::owned_completion_dropped_fence",
        false,
    ) {
        return;
    }
    real_persistence_body(false, true, false, false);
}

#[test]
fn owned_completion_dropped_save_reply() {
    if run(
        "service::capture_test_watchdog::owned_completion_dropped_save_reply",
        false,
    ) {
        return;
    }
    real_persistence_body(false, false, true, false);
}

#[test]
fn owned_completion_dropped_observers_combined() {
    if run(
        "service::capture_test_watchdog::owned_completion_dropped_observers_combined",
        false,
    ) {
        return;
    }
    for (publication, fence, save) in [
        (true, true, false),
        (true, false, true),
        (false, true, true),
        (true, true, true),
    ] {
        real_persistence_body(publication, fence, save, false);
    }
}

#[test]
fn owned_completion_preserves_real_write_error() {
    if run(
        "service::capture_test_watchdog::owned_completion_preserves_real_write_error",
        false,
    ) {
        return;
    }
    real_persistence_body(false, false, false, true);
}
