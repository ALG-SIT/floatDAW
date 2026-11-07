//! Bounded, ordered offline work. No audio or plug-in state is shared here.
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

/// Conservative CPU bound: at most two independent graphs/plug-in child sets.
pub fn worker_limit(items: usize) -> usize {
    std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(2)
        .min(items)
}

#[derive(Debug)]
/// Failure of an ordered offline batch.
pub enum BatchError<E> {
    /// An item failed; every started item has been joined.
    Failed(E),
    /// Cancelled before all results could be returned.
    Cancelled,
    /// A worker could not start or panicked.
    WorkerUnavailable,
}

/// Joins every admitted job before returning, including error/cancellation paths.
/// Results and errors are reduced in input order, never completion order.
pub fn ordered_map<I: Sync, T: Send, E: Send>(
    items: &[I],
    workers: usize,
    cancelled: &AtomicBool,
    run: impl Fn(usize, &I) -> Result<T, E> + Sync,
) -> Result<(Vec<T>, usize), BatchError<E>> {
    let next = AtomicUsize::new(0);
    let active = AtomicUsize::new(0);
    let peak = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let results = Mutex::new((0..items.len()).map(|_| None).collect::<Vec<_>>());
    let panicked = std::thread::scope(|scope| {
        let mut handles = Vec::new();
        let mut unavailable = false;
        for _ in 0..workers.clamp(1, 2).min(items.len()) {
            match std::thread::Builder::new()
                .name("float-offline-item".into())
                .spawn_scoped(scope, || {
                    loop {
                        if cancelled.load(Ordering::Acquire) || failed.load(Ordering::Acquire) {
                            break;
                        }
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(item) = items.get(index) else {
                            break;
                        };
                        let now = active.fetch_add(1, Ordering::AcqRel) + 1;
                        peak.fetch_max(now, Ordering::Relaxed);
                        let result = run(index, item);
                        active.fetch_sub(1, Ordering::AcqRel);
                        if result.is_err() {
                            failed.store(true, Ordering::Release);
                        }
                        results.lock().unwrap()[index] = Some(result);
                    }
                }) {
                Ok(handle) => handles.push(handle),
                Err(_) => {
                    failed.store(true, Ordering::Release);
                    unavailable = true;
                    break;
                }
            }
        }
        for handle in handles {
            if handle.join().is_err() {
                unavailable = true;
            }
        }
        unavailable
    });
    if panicked {
        return Err(BatchError::WorkerUnavailable);
    }
    let mut values = Vec::with_capacity(items.len());
    let mut incomplete = false;
    for result in results.into_inner().unwrap() {
        match result {
            Some(Ok(value)) => values.push(value),
            Some(Err(error)) => return Err(BatchError::Failed(error)),
            None => incomplete = true,
        }
    }
    if incomplete || cancelled.load(Ordering::Acquire) {
        return Err(BatchError::Cancelled);
    }
    Ok((values, peak.load(Ordering::Relaxed)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    #[test]
    fn worker_budget_is_conservative() {
        assert_eq!(worker_limit(0), 0);
        assert_eq!(worker_limit(1), 1);
        assert!((1..=2).contains(&worker_limit(32)));
    }

    #[test]
    fn serial_mode_reports_one_active_item() {
        let (values, peak) = ordered_map(&[0, 1, 2], 1, &AtomicBool::new(false), |_, value| {
            Ok::<_, ()>(*value)
        })
        .unwrap();
        assert_eq!(values, [0, 1, 2]);
        assert_eq!(peak, 1);
    }

    #[test]
    fn error_joins_inflight_work_before_returning() {
        let gate = Barrier::new(2);
        let finished = AtomicBool::new(false);
        let cancelled = AtomicBool::new(false);
        let result = ordered_map(&[0, 1], 2, &cancelled, |_, value| {
            gate.wait();
            if *value == 0 {
                Err("failure")
            } else {
                finished.store(true, Ordering::Release);
                Ok(())
            }
        });
        assert!(matches!(result, Err(BatchError::Failed("failure"))));
        assert!(finished.load(Ordering::Acquire));
    }

    #[test]
    fn cancellation_stops_admission_and_joins_before_return() {
        let cancelled = AtomicBool::new(false);
        let calls = AtomicUsize::new(0);
        let result = ordered_map(&[0, 1, 2], 1, &cancelled, |_, _| {
            calls.fetch_add(1, Ordering::Relaxed);
            cancelled.store(true, Ordering::Release);
            Ok::<_, ()>(())
        });
        assert!(matches!(result, Err(BatchError::Cancelled)));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn panic_is_reported_after_other_worker_joins() {
        let gate = Barrier::new(2);
        let finished = AtomicBool::new(false);
        let result = ordered_map(&[0, 1], 2, &AtomicBool::new(false), |_, value| {
            gate.wait();
            if *value == 0 {
                panic!("injected worker failure");
            }
            finished.store(true, Ordering::Release);
            Ok::<_, ()>(())
        });
        assert!(matches!(result, Err(BatchError::WorkerUnavailable)));
        assert!(finished.load(Ordering::Acquire));
    }

    #[test]
    fn overlaps_without_sleep_and_returns_input_order() {
        let gate = Barrier::new(2);
        let cancelled = AtomicBool::new(false);
        let (values, peak) = ordered_map(&[0, 1], 2, &cancelled, |_, value| {
            gate.wait();
            Ok::<_, ()>(*value)
        })
        .unwrap();
        assert_eq!(values, [0, 1]);
        assert_eq!(peak, 2);
    }
}
