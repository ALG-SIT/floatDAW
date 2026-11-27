//! Bridges a Partner run's async stop signal to the detached render workers.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::task::JoinError;
use tokio_util::sync::CancellationToken;

struct StopOnDrop(Arc<AtomicBool>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

pub(crate) async fn run<T: Send + 'static>(
    stop: CancellationToken,
    work: impl FnOnce(Arc<AtomicBool>) -> T + Send + 'static,
) -> Result<T, JoinError> {
    let flag = Arc::new(AtomicBool::new(stop.is_cancelled()));
    let guard = StopOnDrop(Arc::clone(&flag));
    let mut worker = tokio::task::spawn_blocking(move || work(flag));
    tokio::select! {
        biased;
        _ = stop.cancelled() => {
            drop(guard);
            // Acknowledging Stop requires the worker to have dropped the snapshot lease.
            worker.await
        }
        result = &mut worker => result,
    }
}
