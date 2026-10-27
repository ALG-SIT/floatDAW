use super::{SandboxError, finish_native_worker};
use std::{
    ops::{Deref, DerefMut},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Barrier,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

fn worker(outcome: &'static str) -> thread::JoinHandle<Result<(), SandboxError>> {
    thread::spawn(move || match outcome {
        "ok" => Ok(()),
        "err" => Err(SandboxError::SharedMemory("worker failure".into())),
        "panic" => panic!("injected worker unwind"),
        other => panic!("unknown test outcome: {other}"),
    })
}

struct OwnerSentinel(Arc<std::sync::Mutex<Option<thread::ThreadId>>>);

impl Drop for OwnerSentinel {
    fn drop(&mut self) {
        *self.0.lock().unwrap() = Some(thread::current().id());
    }
}

#[test]
fn joins_flatten_success_and_preserve_the_original_typed_error() {
    assert!(finish_native_worker(worker("ok").join(), || {}, None).is_ok());
    assert!(matches!(
        finish_native_worker(worker("err").join(), || {}, None),
        Err(SandboxError::SharedMemory(message)) if message == "worker failure"
    ));
}

#[test]
fn outer_unwind_maps_to_bounded_typed_error() {
    assert!(matches!(
        finish_native_worker(worker("panic").join(), || {}, None),
        Err(SandboxError::WorkerPanicked)
    ));
}

#[test]
fn protocol_error_has_precedence_and_worker_failure_is_still_reported() {
    let error = SandboxError::Io(std::io::Error::other("protocol failure"));
    let result = finish_native_worker(worker("err").join(), || {}, Some(error));
    assert!(matches!(result, Err(SandboxError::Io(_))));
}

#[test]
fn protocol_error_precedes_worker_unwind() {
    let error = SandboxError::Io(std::io::Error::other("protocol failure"));
    let result = finish_native_worker(worker("panic").join(), || {}, Some(error));
    assert!(matches!(result, Err(SandboxError::Io(_))));
}

#[test]
fn intentional_close_does_not_erase_worker_error_or_unwind() {
    for outcome in ["err", "panic"] {
        let health = Arc::new(AtomicU32::new(super::HEALTH_AVAILABLE));
        let gate = Arc::new(Barrier::new(2));
        let worker_health = Arc::clone(&health);
        let worker_gate = Arc::clone(&gate);
        let worker = thread::spawn(move || {
            worker_gate.wait();
            if outcome == "panic" {
                panic!("injected worker unwind after intentional close");
            }
            let result = Err(SandboxError::SharedMemory("worker failure".into()));
            super::finish_processor_worker(&result, &worker_health);
            result
        });
        health.store(super::HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
        gate.wait();
        let joined = worker.join();
        let result = finish_native_worker(joined, || {}, None);
        assert!(result.is_err(), "outcome={outcome}");
        assert_eq!(
            health.load(Ordering::Acquire),
            super::HEALTH_INTENTIONALLY_CLOSED
        );
    }
}

#[test]
fn intentional_healthy_quit_remains_success() {
    let health = AtomicU32::new(super::HEALTH_INTENTIONALLY_CLOSED);
    let result = finish_native_worker(worker("ok").join(), || {}, None);
    assert!(result.is_ok());
    assert_eq!(
        health.load(Ordering::Acquire),
        super::HEALTH_INTENTIONALLY_CLOSED
    );
}

#[test]
fn cleanup_runs_after_join_on_the_calling_thread() {
    let (tx, rx) = mpsc::channel();
    let completed = Arc::new(AtomicBool::new(false));
    let worker_completed = Arc::clone(&completed);
    let worker = thread::spawn(move || {
        tx.send(thread::current().id()).unwrap();
        worker_completed.store(true, Ordering::Release);
        Ok(())
    });
    let worker_id = rx.recv().unwrap();
    let caller_id = thread::current().id();
    let (clean_tx, clean_rx) = mpsc::channel();
    let dropped_on = Arc::new(std::sync::Mutex::new(None));
    let owner = OwnerSentinel(Arc::clone(&dropped_on));
    let result = finish_native_worker(
        worker.join(),
        move || {
            assert!(completed.load(Ordering::Acquire));
            drop(owner);
            clean_tx.send(thread::current().id()).unwrap();
        },
        None,
    );
    assert!(result.is_ok());
    assert_ne!(worker_id, caller_id);
    assert_eq!(clean_rx.recv().unwrap(), caller_id);
    assert_eq!(*dropped_on.lock().unwrap(), Some(caller_id));
}

#[test]
fn protocol_failure_still_joins_and_cleans_up_before_return() {
    let (tx, rx) = mpsc::channel();
    let completed = Arc::new(AtomicBool::new(false));
    let worker_completed = Arc::clone(&completed);
    let worker = thread::spawn(move || {
        tx.send(()).unwrap();
        worker_completed.store(true, Ordering::Release);
        Ok(())
    });
    rx.recv().unwrap();
    let cleaned = Arc::new(AtomicBool::new(false));
    let cleanup_flag = Arc::clone(&cleaned);
    let result = finish_native_worker(
        worker.join(),
        move || {
            assert!(completed.load(Ordering::Acquire));
            cleanup_flag.store(true, Ordering::SeqCst);
        },
        Some(SandboxError::Io(std::io::Error::other("protocol failure"))),
    );
    assert!(matches!(result, Err(SandboxError::Io(_))));
    assert!(cleaned.load(Ordering::SeqCst));
}

struct OwnedChild(Child);

impl Deref for OwnedChild {
    type Target = Child;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for OwnedChild {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None) | Err(_)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn wait_owned_child(child: &mut OwnedChild) -> std::io::Result<std::process::ExitStatus> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "10 second child watchdog",
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn observe_exit(outcome: &str, intentional: bool, protocol: bool) -> (i32, String) {
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "native_worker_outcome_tests::exit_plugin_child_process_entry",
            "--nocapture",
        ])
        .env("FLOAT_NATIVE_WORKER_CHILD", outcome)
        .env(
            "FLOAT_NATIVE_WORKER_INTENTIONAL",
            if intentional { "1" } else { "0" },
        )
        .env(
            "FLOAT_NATIVE_WORKER_PROTOCOL",
            if protocol { "1" } else { "0" },
        )
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut child = OwnedChild(child);
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let status = wait_owned_child(&mut child).expect("poll owned child");
    let mut output = String::new();
    use std::io::Read as _;
    let _ = std::io::BufReader::new(stdout).read_to_string(&mut output);
    let _ = std::io::BufReader::new(stderr).read_to_string(&mut output);
    (status.code().unwrap_or(-1), output)
}

#[test]
fn real_exit_path_reports_health_cleanup_and_worker_outcomes() {
    let cases = [
        ("ok", false, false, 0),
        ("ok", true, false, 0),
        ("ok", false, true, 1),
        ("err", false, false, 1),
        ("panic", false, false, 1),
        ("err", true, false, 1),
        ("panic", true, false, 1),
        ("err", false, true, 1),
        ("panic", false, true, 1),
    ];
    for (outcome, intentional, protocol, expected) in cases {
        let (actual, output) = observe_exit(outcome, intentional, protocol);
        eprintln!(
            "child_case outcome={outcome} intentional={intentional} protocol={protocol} raw_exit={actual}"
        );
        assert_eq!(
            actual, expected,
            "outcome={outcome}, intentional={intentional}, protocol={protocol}, output={output}"
        );
        assert!(output.contains("cleanup_assertions=passed"), "{output}");
        if protocol && outcome != "ok" {
            assert!(
                output.contains("secondary processor worker failure"),
                "{output}"
            );
        }
    }
}

#[test]
fn exit_plugin_child_process_entry() {
    let Ok(outcome) = std::env::var("FLOAT_NATIVE_WORKER_CHILD") else {
        return;
    };
    let intentional = std::env::var("FLOAT_NATIVE_WORKER_INTENTIONAL").as_deref() == Ok("1");
    let protocol = std::env::var("FLOAT_NATIVE_WORKER_PROTOCOL").as_deref() == Ok("1");
    let health = Arc::new(AtomicU32::new(super::HEALTH_AVAILABLE));
    let gate = Arc::new(Barrier::new(2));
    let (ready_tx, ready_rx) = mpsc::channel();
    let worker_health = Arc::clone(&health);
    let worker_gate = Arc::clone(&gate);
    let worker_outcome = outcome.clone();
    let worker = thread::spawn(move || {
        ready_tx.send(()).unwrap();
        worker_gate.wait();
        if worker_outcome == "panic" {
            panic!("injected worker unwind");
        }
        let result = if worker_outcome == "err" {
            Err(SandboxError::SharedMemory("worker failure".into()))
        } else {
            Ok(())
        };
        super::finish_processor_worker(&result, &worker_health);
        result
    });
    ready_rx.recv().unwrap();
    if intentional {
        health.store(super::HEALTH_INTENTIONALLY_CLOSED, Ordering::Release);
    }
    gate.wait();
    let joined = worker.join();
    let completed = Arc::new(AtomicBool::new(false));
    completed.store(true, Ordering::Release);
    let caller = thread::current().id();
    let owner_drop = Arc::new(std::sync::Mutex::new(None));
    let view_drop = Arc::new(std::sync::Mutex::new(None));
    let owner = OwnerSentinel(Arc::clone(&owner_drop));
    let view = OwnerSentinel(Arc::clone(&view_drop));
    let cleanup_owner_drop = Arc::clone(&owner_drop);
    let cleanup_view_drop = Arc::clone(&view_drop);
    let cleanup_health = Arc::clone(&health);
    let cleanup_completed = Arc::clone(&completed);
    let cleanup_outcome = outcome.clone();
    let worker_result = joined;
    let result = finish_native_worker(
        worker_result,
        move || {
            assert!(
                cleanup_completed.load(Ordering::Acquire),
                "worker completion precedes cleanup"
            );
            drop(view);
            assert_eq!(
                *cleanup_view_drop.lock().unwrap(),
                Some(caller),
                "view drops on creating thread"
            );
            drop(owner);
            assert_eq!(
                *cleanup_owner_drop.lock().unwrap(),
                Some(caller),
                "owner drops on creating thread after view"
            );
            assert_eq!(
                cleanup_health.load(Ordering::Acquire),
                if intentional {
                    super::HEALTH_INTENTIONALLY_CLOSED
                } else if cleanup_outcome == "err" {
                    super::HEALTH_CRASHED
                } else {
                    super::HEALTH_AVAILABLE
                }
            );
            eprintln!(
                "cleanup_assertions=passed outcome={cleanup_outcome} intentional={intentional} protocol={protocol} view_before_owner=true"
            );
        },
        protocol.then(|| SandboxError::Io(std::io::Error::other("protocol failure"))),
    );
    assert_eq!(*view_drop.lock().unwrap(), Some(caller));
    assert_eq!(*owner_drop.lock().unwrap(), Some(caller));
    super::exit_plugin_child(result)
}
