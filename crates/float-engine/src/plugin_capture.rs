//! Bounded non-RT worker for sandboxed plug-in state acquisition.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};

use crate::graph::{CapturedSandboxBoundary, ExternalPluginStateCapture};

#[derive(Clone)]
pub(crate) struct SandboxCaptureTarget {
    pub(crate) effect: float_core::EffectInstance,
    pub(crate) chain: Arc<float_plugin_sandbox::SandboxGainChain>,
    pub(crate) editor_token: Option<float_plugin_sandbox::SandboxEditorCaptureToken>,
}

pub(crate) fn capture_sandbox_targets(
    targets: &[SandboxCaptureTarget],
    cancelled: &AtomicBool,
) -> ExternalPluginStateCapture {
    let mut captured = ExternalPluginStateCapture {
        states: Vec::new(),
        failed_instances: Vec::new(),
        no_clap_state: Vec::new(),
        sandbox_boundaries: Vec::new(),
    };
    for target in targets {
        let reason = if cancelled.load(Ordering::Acquire) {
            Some("cancelled")
        } else if target.editor_token.is_none() {
            Some("capture_token_unavailable")
        } else if !target
            .editor_token
            .is_some_and(|token| target.chain.editor_capture_token_is_current(token))
        {
            Some("capture_token_stale")
        } else if !matches!(
            target.chain.health(),
            float_plugin_sandbox::PluginHealth::Available
                | float_plugin_sandbox::PluginHealth::BypassedUnhealthy
        ) {
            Some("unhealthy")
        } else {
            None
        };
        if let Some(reason) = reason {
            if std::env::var_os("FLOAT_SANDBOX_DIAGNOSTICS").is_some() {
                eprintln!(
                    "plugin_capture instance={:?} reason={reason}",
                    target.effect.id()
                );
            }
            captured.failed_instances.push(target.effect.id());
            continue;
        }
        match target.chain.save_state() {
            Err(float_plugin_sandbox::SandboxError::NoClapState) => {
                captured.no_clap_state.push(target.effect.id());
            }
            Ok(bytes)
                if target
                    .editor_token
                    .is_some_and(|token| target.chain.editor_capture_token_is_current(token)) =>
            {
                captured.states.push((target.effect.id(), bytes));
                let token = target.editor_token.expect("successful capture has a token");
                captured
                    .sandbox_boundaries
                    .push(CapturedSandboxBoundary::capture(
                        target.effect.id(),
                        &target.chain,
                        token,
                        Some(&target.effect),
                        None,
                    ));
            }
            result => {
                if std::env::var_os("FLOAT_SANDBOX_DIAGNOSTICS").is_some() {
                    let reason = if result.is_ok() {
                        "token_changed_during_save"
                    } else {
                        "save_state_error_see_sandbox_diagnostic"
                    };
                    eprintln!(
                        "plugin_capture instance={:?} reason={reason}",
                        target.effect.id()
                    );
                }
                captured.failed_instances.push(target.effect.id());
            }
        }
    }
    captured
}

pub(crate) type CaptureJob = Box<dyn FnOnce() -> ExternalPluginStateCapture + Send>;
pub(crate) type CaptureResult = Result<ExternalPluginStateCapture, ()>;

/// Service-owned capacity: one capture in flight, one result, no per-save threads.
pub(crate) struct PluginCaptureWorker {
    requests: Option<mpsc::SyncSender<CaptureJob>>,
    results: mpsc::Receiver<CaptureResult>,
    join: Option<JoinHandle<()>>,
    in_flight: bool,
    cancelled: Arc<AtomicBool>,
    #[cfg(test)]
    test_job: Arc<std::sync::Mutex<Option<Arc<TestCaptureJob>>>>,
}

impl PluginCaptureWorker {
    pub(crate) fn spawn() -> std::io::Result<Self> {
        let (requests, jobs) = mpsc::sync_channel::<CaptureJob>(1);
        let (completed, results) = mpsc::sync_channel(1);
        #[cfg(test)]
        let test_job = Arc::new(std::sync::Mutex::new(None::<Arc<TestCaptureJob>>));
        #[cfg(test)]
        let worker_test_job = Arc::clone(&test_job);
        let join = thread::Builder::new()
            .name("float-plugin-capture".to_owned())
            .spawn(move || {
                while let Ok(job) = jobs.recv() {
                    #[cfg(test)]
                    let test_job = worker_test_job.lock().unwrap().take();
                    let result =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).map_err(|_| ());
                    #[cfg(test)]
                    if let Some(hook) = &test_job {
                        hook.checkpoint("publish");
                    }
                    if completed.send(result).is_err() {
                        break;
                    }
                    #[cfg(test)]
                    if let Some(hook) = &test_job {
                        hook.publication();
                        let _ = hook.receipt.send(());
                    }
                }
            })?;
        Ok(Self {
            requests: Some(requests),
            results,
            join: Some(join),
            in_flight: false,
            cancelled: Arc::new(AtomicBool::new(false)),
            #[cfg(test)]
            test_job,
        })
    }

    #[cfg(test)]
    pub(crate) fn set_test_job(&mut self, job: Option<Arc<TestCaptureJob>>) {
        *self.test_job.lock().unwrap() = job;
    }

    pub(crate) fn cancellation(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancelled)
    }

    /// Refuses another job until the Service consumes the previous completion.
    pub(crate) fn start(&mut self, job: CaptureJob) -> Result<(), ()> {
        if self.in_flight {
            return Err(());
        }
        self.requests
            .as_ref()
            .ok_or(())?
            .try_send(job)
            .map_err(|_| ())?;
        self.in_flight = true;
        Ok(())
    }

    pub(crate) fn poll(&mut self) -> Option<CaptureResult> {
        if !self.in_flight {
            return None;
        }
        match self.results.try_recv() {
            Ok(result) => {
                self.in_flight = false;
                Some(result)
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.in_flight = false;
                Some(Err(()))
            }
            Err(mpsc::TryRecvError::Empty) => None,
        }
    }

    /// Drains the single accepted job before its retained sandbox handles are freed.
    pub(crate) fn shutdown(&mut self) -> bool {
        self.cancelled.store(true, Ordering::Release);
        self.requests.take();
        self.join.take().is_none_or(|join| join.join().is_ok())
    }
}

impl Drop for PluginCaptureWorker {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.requests.take();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

// These channels and locks exist only on the worker/Service nonRT test paths.
#[cfg(test)]
pub(crate) struct TestCaptureJob {
    pub(crate) deadline: std::time::Instant,
    pub(crate) published: AtomicBool,
    pub(crate) receipt: mpsc::SyncSender<()>,
    phases: Option<mpsc::Sender<&'static str>>,
    release: std::sync::Mutex<mpsc::Receiver<()>>,
    completion: std::sync::Mutex<(bool, Vec<mpsc::SyncSender<bool>>)>,
}

#[cfg(test)]
impl TestCaptureJob {
    pub(crate) fn new(
        deadline: std::time::Instant,
        receipt: mpsc::SyncSender<()>,
        phases: Option<mpsc::Sender<&'static str>>,
        release: mpsc::Receiver<()>,
    ) -> Self {
        Self {
            deadline,
            published: AtomicBool::new(false),
            receipt,
            phases,
            release: std::sync::Mutex::new(release),
            completion: std::sync::Mutex::new((false, Vec::new())),
        }
    }

    pub(crate) fn checkpoint(&self, phase: &'static str) {
        crate::service::capture_test_watchdog::phase(phase);
        if phase == "save" {
            // Actual result was dequeued before Service persistence; observe its Release publication.
            while !self.published.load(Ordering::Acquire) {
                assert!(std::time::Instant::now() < self.deadline);
                std::thread::yield_now();
            }
            crate::service::capture_test_watchdog::persistence_checkpoint();
        }
        if let Some(phases) = &self.phases {
            phases.send(phase).expect("phase observer dropped");
            self.release
                .lock()
                .unwrap()
                .recv_timeout(
                    self.deadline
                        .saturating_duration_since(std::time::Instant::now()),
                )
                .expect("capture completion outer watchdog / abandoned phase");
        }
    }

    pub(crate) fn register(&self, response: mpsc::SyncSender<bool>) {
        let mut state = self.completion.lock().unwrap();
        if state.0 && self.published.load(Ordering::Acquire) {
            let _ = response.send(true);
        } else {
            state.1.push(response);
        }
    }

    pub(crate) fn complete(&self) {
        let mut state = self.completion.lock().unwrap();
        state.0 = true;
        if self.published.load(Ordering::Acquire) {
            for response in state.1.drain(..) {
                let _ = response.send(true);
            }
        }
    }

    // Called only after the actual worker's completed.send succeeded. A fast
    // Service can finish before this point; both facts are required for acknowledgement.
    fn publication(&self) {
        let mut state = self.completion.lock().unwrap();
        self.published.store(true, Ordering::Release);
        if state.0 {
            for response in state.1.drain(..) {
                let _ = response.send(true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty() -> ExternalPluginStateCapture {
        ExternalPluginStateCapture {
            states: Vec::new(),
            failed_instances: Vec::new(),
            no_clap_state: Vec::new(),
            sandbox_boundaries: Vec::new(),
        }
    }

    #[test]
    fn blocked_job_is_bounded_and_shutdown_drains_it() {
        let mut worker = PluginCaptureWorker::spawn().unwrap();
        let (entered, started) = mpsc::sync_channel(1);
        let (release, blocked) = mpsc::sync_channel(1);
        worker
            .start(Box::new(move || {
                entered.send(()).unwrap();
                blocked.recv().unwrap();
                empty()
            }))
            .unwrap();
        started.recv().unwrap();
        assert!(worker.poll().is_none());
        assert!(worker.start(Box::new(empty)).is_err());
        release.send(()).unwrap();
        assert!(worker.shutdown());
    }

    #[test]
    fn dropped_publication_receiver_keeps_actual_result_and_worker_healthy() {
        if crate::service::capture_test_watchdog::run(
            "plugin_capture::tests::dropped_publication_receiver_keeps_actual_result_and_worker_healthy",
            false,
        ) {
            return;
        }
        let mut worker = PluginCaptureWorker::spawn().unwrap();
        let (receipt, published) = mpsc::sync_channel(1);
        let (_advance, advances) = mpsc::channel();
        let hook = Arc::new(TestCaptureJob::new(
            std::time::Instant::now() + std::time::Duration::from_secs(30),
            receipt,
            None,
            advances,
        ));
        worker.set_test_job(Some(Arc::clone(&hook)));
        drop(published);
        worker.start(Box::new(empty)).unwrap();
        assert!(
            worker
                .results
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap()
                .is_ok()
        );
        // Join makes the observation notification run before testing worker health.
        assert!(
            worker.shutdown(),
            "dropped observer must not panic actual worker"
        );
        assert!(hook.published.load(Ordering::Acquire));
    }

    #[test]
    fn panic_is_a_completion_and_worker_accepts_next_job() {
        let mut worker = PluginCaptureWorker::spawn().unwrap();
        worker
            .start(Box::new(|| panic!("capture fixture")))
            .unwrap();
        // The result receiver is a test-only deterministic barrier, not a time check.
        let result = worker.results.recv().unwrap();
        worker.in_flight = false;
        assert!(result.is_err());
        worker.start(Box::new(empty)).unwrap();
        assert!(worker.results.recv().unwrap().is_ok());
        worker.in_flight = false;
        assert!(worker.shutdown());
    }
}
