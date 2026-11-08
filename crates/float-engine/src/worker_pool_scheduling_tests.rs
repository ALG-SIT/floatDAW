// Scoped scheduling lifecycle regressions, included in m4_tests.

fn v3_wait_report(diagnostics: &SchedulingDiagnostics) -> SchedulingReport {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(report) = diagnostics.worker_report(0) {
            return report;
        }
        assert!(Instant::now() < deadline, "startup report missing");
        thread::yield_now();
    }
}

#[test]
fn m4_v3_no_request_worker_publishes_and_survives_pool_drop() {
    let _scope = test_budget_scope();
    let (_collector, current) = shared_graph(test_graph(1));
    let pool = DeadlineWorkerPool::new(current, WorkerPoolConfig::new(1, 8, 1, 10)).unwrap();
    let diagnostics = pool.scheduling_diagnostics();
    let report = v3_wait_report(&diagnostics);
    assert_eq!(report, SchedulingReport::unavailable(None));
    drop(pool);
    assert_eq!(diagnostics.worker_report(0), Some(report));
}

#[test]
fn deadline_worker_pool_requested_callback_reports_platform_reason() {
    let _scope = test_budget_scope();
    let graph = test_graph(2);
    let (_collector, current) = shared_graph(graph);
    let graph = current.get();
    let pool = DeadlineWorkerPool::new(
        Arc::clone(&current),
        WorkerPoolConfig::new(2, 8, 2, 1_000_000)
            .with_scheduling_request(SchedulingLevel::MacOsUserInteractive),
    )
    .unwrap();
    let diagnostics = pool.scheduling_diagnostics();
    let mut callback = pool;
    let mut actual = [0.0_f32; 16];
    assert!(callback.try_render_with_callback_start(
        &graph,
        0,
        0,
        0,
        &mut actual,
        Instant::now()
    ));
    let report = v3_wait_report(&diagnostics);
    assert_eq!(report.requested, Some(SchedulingLevel::MacOsUserInteractive));
    #[cfg(target_os = "macos")]
    assert_ne!(report.reason, SchedulingReason::ProviderUnavailable);
    #[cfg(not(target_os = "macos"))]
    assert_eq!(report.reason, SchedulingReason::ProviderUnavailable);
}

#[test]
fn m4_v3_snapshot_preserves_both_complete_error_values() {
    for native_error in [None, Some(0), Some(74), Some(u32::MAX)] {
        for restoration_error in [None, Some(0), Some(75), Some(u32::MAX)] {
            let cell = SchedulingReportCell::new();
            let mut report =
                SchedulingReport::unavailable(Some(SchedulingLevel::MacOsUserInteractive));
            report.native_error = native_error;
            report.restoration = RestorationStatus::Failed;
            report.restoration_error = restoration_error;
            cell.store(report);
            assert_eq!(cell.load(), Some(report), "startup errors");
            cell.store_terminal(report);
            assert_eq!(cell.load(), Some(report), "terminal errors");
        }
    }
}

struct V3Provider {
    report: SchedulingReport,
    with_guard: bool,
    outcomes: Arc<Mutex<std::collections::VecDeque<Result<(), RestorationFailure>>>>,
    calls: Arc<AtomicUsize>,
    wrong_thread: Arc<AtomicBool>,
}
struct V3Guard {
    outcomes: Arc<Mutex<std::collections::VecDeque<Result<(), RestorationFailure>>>>,
    calls: Arc<AtomicUsize>,
    wrong_thread: Arc<AtomicBool>,
    owner: thread::ThreadId,
    restored: bool,
    // The fixture itself also refuses Send/Sync; the production trait has no Send bound.
    _thread_bound: std::marker::PhantomData<std::rc::Rc<()>>,
}
impl SchedulingGuard for V3Guard {
    fn restore(&mut self) -> Result<(), RestorationFailure> {
        if self.restored {
            return Ok(());
        }
        if self.owner != thread::current().id() {
            self.wrong_thread.store(true, Ordering::Release);
        }
        self.calls.fetch_add(1, Ordering::AcqRel);
        let result = self.outcomes.lock().unwrap().pop_front().unwrap_or(Ok(()));
        self.restored = result.is_ok();
        result
    }
    fn finish(mut self: Box<Self>) -> Result<(), RestorationFailure> {
        self.restore()
    }
}
impl SchedulingProvider for V3Provider {
    fn request(&self, _: SchedulingLevel) -> SchedulingApplication {
        SchedulingApplication {
            report: self.report,
            guard: self.with_guard.then(|| {
                Box::new(V3Guard {
                    outcomes: self.outcomes.clone(),
                    calls: self.calls.clone(),
                    wrong_thread: self.wrong_thread.clone(),
                    owner: thread::current().id(),
                    restored: false,
                    _thread_bound: std::marker::PhantomData,
                }) as Box<dyn SchedulingGuard>
            }),
        }
    }
}
fn v3_applied_report() -> SchedulingReport {
    SchedulingReport {
        requested: Some(SchedulingLevel::MacOsUserInteractive),
        effective: Some(SchedulingLevel::MacOsUserInteractive),
        reason: SchedulingReason::Applied,
        api_invocation: ApiInvocationStatus::ReadbackConfirmed,
        native_error: None,
        restoration: RestorationStatus::Pending,
        restoration_error: None,
    }
}

#[test]
fn m4_v3_malformed_applications_never_claim_effect_or_orphan_pending() {
    let _scope = test_budget_scope();
    for case in 0..5 {
        let mut report = v3_applied_report();
        let with_guard = case != 0;
        match case {
            1 => report.effective = Some(SchedulingLevel::WindowsProAudio),
            2 => report.api_invocation = ApiInvocationStatus::ReadbackUnavailable,
            3 | 4 => report.reason = SchedulingReason::NativeFailure,
            _ => (),
        }
        let with_guard = with_guard && case != 4;
        let calls = Arc::new(AtomicUsize::new(0));
        let wrong = Arc::new(AtomicBool::new(false));
        let provider = Arc::new(V3Provider {
            report,
            with_guard,
            outcomes: Arc::new(Mutex::new([Ok(())].into())),
            calls: calls.clone(),
            wrong_thread: wrong.clone(),
        });
        let (_collector, current) = shared_graph(test_graph(1));
        let pool = DeadlineWorkerPool::new_with_provider(
            current,
            WorkerPoolConfig::new(1, 8, 1, 10)
                .with_scheduling_request(SchedulingLevel::MacOsUserInteractive),
            provider,
        )
        .unwrap();
        let diagnostics = pool.scheduling_diagnostics();
        let startup = v3_wait_report(&diagnostics);
        assert_eq!(startup.effective, None, "case {case}");
        assert_ne!(startup.reason, SchedulingReason::Applied, "case {case}");
        assert_eq!(
            startup.restoration == RestorationStatus::Pending,
            with_guard,
            "case {case}"
        );
        drop(pool);
        assert_eq!(calls.load(Ordering::Acquire), usize::from(with_guard));
        assert!(!wrong.load(Ordering::Acquire));
        if with_guard {
            assert_eq!(
                diagnostics.worker_report(0).unwrap().restoration,
                RestorationStatus::Restored
            );
        }
    }
}

#[test]
fn m4_v3_bounded_final_cleanup_retries_and_clears_old_error() {
    let _scope = test_budget_scope();
    for success in [true, false] {
        let mut report = v3_applied_report();
        report.restoration_error = Some(74);
        report.native_error = Some(u32::MAX);
        let calls = Arc::new(AtomicUsize::new(0));
        let wrong = Arc::new(AtomicBool::new(false));
        let outcomes = [
            Err(RestorationFailure::Native(71)),
            if success {
                Ok(())
            } else {
                Err(RestorationFailure::Native(72))
            },
        ];
        let provider = Arc::new(V3Provider {
            report,
            with_guard: true,
            outcomes: Arc::new(Mutex::new(outcomes.into())),
            calls: calls.clone(),
            wrong_thread: wrong.clone(),
        });
        let (_collector, current) = shared_graph(test_graph(1));
        let pool = DeadlineWorkerPool::new_with_provider(
            current,
            WorkerPoolConfig::new(1, 8, 1, 10)
                .with_scheduling_request(SchedulingLevel::MacOsUserInteractive),
            provider,
        )
        .unwrap();
        let diagnostics = pool.scheduling_diagnostics();
        assert_eq!(v3_wait_report(&diagnostics).restoration_error, Some(74));
        drop(pool);
        let final_report = diagnostics.worker_report(0).unwrap();
        assert_eq!(final_report.native_error, Some(u32::MAX));
        assert_eq!(
            final_report.restoration,
            if success {
                RestorationStatus::Restored
            } else {
                RestorationStatus::Failed
            }
        );
        assert_eq!(
            final_report.restoration_error,
            if success { None } else { Some(72) }
        );
        assert_eq!(final_report.effective, None);
        assert_eq!(calls.load(Ordering::Acquire), 2);
        assert!(!wrong.load(Ordering::Acquire));
    }
}

#[test]
fn m4_v3_non_applied_effect_is_cleared_without_guard() {
    let _scope = test_budget_scope();
    let mut report = v3_applied_report();
    report.reason = SchedulingReason::NativeFailure;
    report.restoration = RestorationStatus::NotRequired;
    let provider = Arc::new(V3Provider {
        report,
        with_guard: false,
        outcomes: Arc::new(Mutex::new([].into())),
        calls: Arc::new(AtomicUsize::new(0)),
        wrong_thread: Arc::new(AtomicBool::new(false)),
    });
    let (_collector, current) = shared_graph(test_graph(1));
    let pool = DeadlineWorkerPool::new_with_provider(
        current,
        WorkerPoolConfig::new(1, 8, 1, 10)
            .with_scheduling_request(SchedulingLevel::MacOsUserInteractive),
        provider,
    )
    .unwrap();
    assert_eq!(
        v3_wait_report(&pool.scheduling_diagnostics()).effective,
        None
    );
}

#[test]
fn m4_v3_paused_publishers_leave_bounded_valid_snapshots() {
    let cell = Arc::new(SchedulingReportCell::new());
    let mut startup = v3_applied_report();
    startup.native_error = Some(u32::MAX);
    startup.restoration_error = Some(74);
    let (reached_tx, reached_rx) = mpsc::sync_channel(0);
    let (resume_tx, resume_rx) = mpsc::sync_channel(0);
    let writer_cell = cell.clone();
    let writer = thread::spawn(move || {
        writer_cell.store_before_ready(startup, || {
            reached_tx.send(()).unwrap();
            resume_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        })
    });
    reached_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    // Data words have been written, readiness has not. All reads must return promptly.
    thread::scope(|scope| {
        for _ in 0..4 {
            let cell = &cell;
            scope.spawn(move || {
                for _ in 0..1_000 {
                    assert_eq!(cell.load(), None);
                }
            });
        }
    });
    resume_tx.send(()).unwrap();
    writer.join().unwrap();
    assert_eq!(cell.load(), Some(startup));
    let mut terminal = startup;
    terminal.restoration = RestorationStatus::Failed;
    terminal.restoration_error = Some(u32::MAX);
    terminal.effective = None;
    let (reached_tx, reached_rx) = mpsc::sync_channel(0);
    let (resume_tx, resume_rx) = mpsc::sync_channel(0);
    let writer_cell = cell.clone();
    let writer = thread::spawn(move || {
        writer_cell.store_before_terminal(terminal, || {
            reached_tx.send(()).unwrap();
            resume_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        })
    });
    reached_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    thread::scope(|scope| {
        for _ in 0..4 {
            let cell = &cell;
            scope.spawn(move || {
                for _ in 0..1_000 {
                    assert_eq!(cell.load(), Some(startup));
                }
            });
        }
    });
    resume_tx.send(()).unwrap();
    writer.join().unwrap();
    assert_eq!(cell.load(), Some(terminal));
}

#[test]
fn m4_v3_concurrent_readers_observe_only_complete_lifecycle_snapshots() {
    let cell = Arc::new(SchedulingReportCell::new());
    let mut startup = v3_applied_report();
    startup.native_error = Some(u32::MAX);
    startup.restoration_error = Some(74);
    let mut terminal = startup;
    terminal.restoration = RestorationStatus::Restored;
    terminal.restoration_error = None;
    terminal.effective = None;
    let barrier = Arc::new(std::sync::Barrier::new(5));
    let readers: Vec<_> = (0..4)
        .map(|_| {
            let cell = cell.clone();
            let barrier = barrier.clone();
            thread::spawn(move || {
                barrier.wait();
                for _ in 0..10_000 {
                    let snapshot = cell.load();
                    assert!(
                        snapshot.is_none()
                            || snapshot == Some(startup)
                            || snapshot == Some(terminal),
                        "torn snapshot: {snapshot:?}"
                    );
                }
            })
        })
        .collect();
    barrier.wait();
    cell.store(startup);
    cell.store_terminal(terminal);
    for reader in readers {
        reader.join().unwrap();
    }
    assert_eq!(cell.load(), Some(terminal));
}

#[test]
fn m4_v3_worker_loop_unwind_finalizes_guard_before_public_terminal_report() {
    let _scope = test_budget_scope();
    let calls = Arc::new(AtomicUsize::new(0));
    let wrong = Arc::new(AtomicBool::new(false));
    let provider = Arc::new(V3Provider {
        report: v3_applied_report(),
        with_guard: true,
        outcomes: Arc::new(Mutex::new(
            [Err(RestorationFailure::Native(71)), Ok(())].into(),
        )),
        calls: calls.clone(),
        wrong_thread: wrong.clone(),
    });
    let (_collector, current) = shared_graph(test_graph(1));
    let mut pool = DeadlineWorkerPool::new_with_provider(
        current,
        WorkerPoolConfig::new(1, 8, 1, 10)
            .with_scheduling_request(SchedulingLevel::MacOsUserInteractive),
        provider,
    )
    .unwrap();
    let diagnostics = pool.scheduling_diagnostics();
    assert_eq!(
        v3_wait_report(&diagnostics).restoration,
        RestorationStatus::Pending
    );
    pool.control
        .test_panic_after_scheduling
        .store(true, Ordering::Release);
    // An idle worker is parked; it reaches the injected unwind only after a wake.
    pool.wake_worker(0);
    // Join the intentionally panicked worker here, before the ordinary reaper takes
    // ownership. No process-wide hooks or quarantined budget contaminate other tests.
    assert!(pool.handles.pop().unwrap().join().is_err());
    drop(pool);
    let terminal = diagnostics.worker_report(0).unwrap();
    assert_eq!(terminal.restoration, RestorationStatus::Restored);
    assert_eq!(terminal.restoration_error, None);
    assert_eq!(terminal.effective, None);
    assert_eq!(calls.load(Ordering::Acquire), 2);
    assert!(!wrong.load(Ordering::Acquire));
}

#[test]
fn m4_v3_erased_guard_cannot_cross_threads() {
    {
        trait AmbiguousIfSend<A> {
            fn check() {}
        }
        impl<T: ?Sized> AmbiguousIfSend<()> for T {}
        impl<T: ?Sized + Send> AmbiguousIfSend<u8> for T {}
        let _ = <dyn SchedulingGuard as AmbiguousIfSend<_>>::check;
    }
    {
        trait AmbiguousIfSync<A> {
            fn check() {}
        }
        impl<T: ?Sized> AmbiguousIfSync<()> for T {}
        impl<T: ?Sized + Sync> AmbiguousIfSync<u8> for T {}
        let _ = <dyn SchedulingGuard as AmbiguousIfSync<_>>::check;
    }
}

#[test]
fn m4_v3_terminal_mismatch_has_no_invented_native_status() {
    let _scope = test_budget_scope();
    let calls = Arc::new(AtomicUsize::new(0));
    let provider = Arc::new(V3Provider {
        report: v3_applied_report(),
        with_guard: true,
        outcomes: Arc::new(Mutex::new(
            [
                Err(RestorationFailure::ReadbackMismatch),
                Err(RestorationFailure::ReadbackMismatch),
            ]
            .into(),
        )),
        calls: calls.clone(),
        wrong_thread: Arc::new(AtomicBool::new(false)),
    });
    let (_collector, current) = shared_graph(test_graph(1));
    let pool = DeadlineWorkerPool::new_with_provider(
        current,
        WorkerPoolConfig::new(1, 8, 1, 10)
            .with_scheduling_request(SchedulingLevel::MacOsUserInteractive),
        provider,
    )
    .unwrap();
    let diagnostics = pool.scheduling_diagnostics();
    v3_wait_report(&diagnostics);
    drop(pool);
    let report = diagnostics.worker_report(0).unwrap();
    assert_eq!(report.restoration, RestorationStatus::Failed);
    assert_eq!(report.restoration_error, None);
    assert_eq!(calls.load(Ordering::Acquire), 2);
}

#[test]
fn m4_v3_invocation_states_roundtrip_without_claiming_a_setter() {
    for state in [
        ApiInvocationStatus::NotInvoked,
        ApiInvocationStatus::Invoked,
        ApiInvocationStatus::ReadbackConfirmed,
        ApiInvocationStatus::ReadbackUnavailable,
        ApiInvocationStatus::ReadbackOnly,
    ] {
        let cell = SchedulingReportCell::new();
        let mut report = SchedulingReport::unavailable(Some(SchedulingLevel::MacOsUserInteractive));
        report.api_invocation = state;
        cell.store(report);
        assert_eq!(cell.load(), Some(report));
    }
}
