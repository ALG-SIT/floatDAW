//! Debounced, coalesced persistence for the main-window geometry.
//!
//! Problem this solves: `WindowEvent::Resized` fires in bursts during a live
//! resize, and the previous handler performed a synchronous
//! `create_dir_all` + `fs::write` on the main (event-loop) thread for *every*
//! event. That stalls rendering/input while the user is dragging.
//!
//! Contract:
//! - [`GeometryPersister::request_save`] performs **no filesystem I/O**; it
//!   only validates, stores the latest value, and wakes one bounded worker.
//! - Exactly **one** background thread exists per persister (created in
//!   [`GeometryPersister::new`]); resize events never spawn threads.
//! - Bursts are coalesced with trailing-edge debounce: only the latest valid
//!   size is written after the stream goes quiet.
//! - Writes are atomic (temp file in the same directory + rename), so a crash
//!   never leaves a truncated `window_geometry.json`.
//! - Durability across process exit requires the owner to call [`flush`] or
//!   [`shutdown`] from `RunEvent::Exit`; see the wiring note in
//!   `lib.rs`. `Drop` only signals the worker and must not be relied on for
//!   the final flush because managed-state teardown may race process exit.
//!
//! [`flush`]: GeometryPersister::flush
//! [`shutdown`]: GeometryPersister::shutdown

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Trailing-edge debounce window: the worker waits this long after the last
/// observed resize before writing. Long enough to coalesce a drag burst,
/// short enough that a killed process rarely loses the final size (and
/// `RunEvent::Exit` flushes synchronously anyway).
const DEBOUNCE: Duration = Duration::from_millis(300);

/// Minimum accepted logical width. Mirrors the restore-time clamp in
/// `lib.rs` so save and load agree on what is restorable.
pub(crate) const MIN_WIDTH: f64 = 960.0;
/// Minimum accepted logical height.
pub(crate) const MIN_HEIGHT: f64 = 640.0;
/// Maximum accepted logical edge (either dimension).
pub(crate) const MAX_EDGE: f64 = 16_384.0;

/// Logical main-window size, persisted to `window_geometry.json`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct WindowGeometry {
    /// Logical width in points.
    pub(crate) width: f64,
    /// Logical height in points.
    pub(crate) height: f64,
}

impl WindowGeometry {
    /// Builds a geometry value without validation (validated on store/load).
    pub(crate) fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }

    /// Returns true when both edges are finite and inside the restorable range.
    pub(crate) fn is_valid(&self) -> bool {
        self.width.is_finite()
            && self.height.is_finite()
            && (MIN_WIDTH..=MAX_EDGE).contains(&self.width)
            && (MIN_HEIGHT..=MAX_EDGE).contains(&self.height)
    }
}

/// Latest-value slot with validation. All production stores funnel through
/// [`push`](Self::push), so coalescing semantics are unit-tested here without
/// depending on thread timing.
#[derive(Clone, Copy, Debug, Default)]
struct LatestSlot {
    latest: Option<WindowGeometry>,
}

impl LatestSlot {
    /// Stores `geom`, replacing any earlier value. Invalid values are ignored
    /// and never clobber the last valid size. Returns true when stored.
    fn push(&mut self, geom: WindowGeometry) -> bool {
        if geom.is_valid() {
            self.latest = Some(geom);
            true
        } else {
            false
        }
    }

    /// Returns the latest valid value, if any.
    fn latest(&self) -> Option<WindowGeometry> {
        self.latest
    }
}

#[derive(Debug, Default)]
struct Shared {
    slot: LatestSlot,
    dirty: bool,
    shutdown: bool,
}

/// Coalesced single-worker geometry writer.
///
/// Create once at startup with the resolved state-file path, call
/// [`request_save`](Self::request_save) from the `Resized` handler, and call
/// [`flush`](Self::flush)/[`shutdown`](Self::shutdown) from `RunEvent::Exit`.
/// Cloning the `Arc` is cheap; all clones share the same worker.
///
/// Lifecycle note: the worker holds an `Arc` clone, so the persister lives at
/// least until the worker exits; the owner must call [`shutdown`](Self::shutdown)
/// (wired to `WindowEvent::Destroyed`, plus `RunEvent::Exit` as backup) for a
/// deterministic final flush. There is intentionally no `Drop` impl: joining
/// from `Drop` could park an arbitrary teardown thread, and signalling alone
/// would not be durable.
#[derive(Debug)]
pub(crate) struct GeometryPersister {
    path: PathBuf,
    shared: Arc<(Mutex<Shared>, Condvar)>,
    worker: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl GeometryPersister {
    /// Spawns the single background worker that owns all filesystem writes.
    pub(crate) fn new(path: PathBuf) -> Arc<Self> {
        let this = Arc::new(Self {
            path,
            shared: Arc::new((Mutex::new(Shared::default()), Condvar::new())),
            worker: Mutex::new(None),
        });
        let worker_this = Arc::clone(&this);
        let handle = std::thread::Builder::new()
            .name("float-window-geometry".to_owned())
            .spawn(move || worker_this.run())
            .expect("failed to spawn window geometry worker");
        *this.worker.lock().expect("geometry worker slot poisoned") = Some(handle);
        this
    }

    /// Records the latest size without touching the filesystem.
    ///
    /// Invalid sizes (non-finite, out of range) are ignored so a transient
    /// bogus event can never clobber the last good value. Never blocks on I/O.
    pub(crate) fn request_save(&self, geom: WindowGeometry) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut guard) = lock.lock()
            && guard.slot.push(geom)
        {
            guard.dirty = true;
            cvar.notify_one();
        }
    }

    /// Synchronously writes the latest valid size, if any, via atomic replace.
    ///
    /// Called by the worker for debounced and final writes, and by the owner
    /// (`WindowEvent::Destroyed`, `RunEvent::Exit`) for lifecycle flushes.
    /// Errors are swallowed deliberately: geometry is best-effort and must
    /// never fail shutdown.
    pub(crate) fn flush(&self) {
        let latest = self
            .shared
            .0
            .lock()
            .ok()
            .and_then(|guard| guard.slot.latest());
        if let Some(geom) = latest {
            let _ = save_atomic(&self.path, &geom);
        }
    }

    /// Signals the worker to flush the latest value and exit, then joins it.
    ///
    /// Idempotent and safe to call twice. After this returns, the file holds
    /// the latest value seen before the call (when valid values existed).
    /// Wired to `WindowEvent::Destroyed`; the owner should also call it (or
    /// [`flush`](Self::flush)) from `RunEvent::Exit` as belt-and-braces.
    pub(crate) fn shutdown(&self) {
        {
            let (lock, cvar) = &*self.shared;
            if let Ok(mut guard) = lock.lock() {
                guard.shutdown = true;
                cvar.notify_all();
            }
        }
        if let Ok(mut slot) = self.worker.lock()
            && let Some(handle) = slot.take()
        {
            let _ = handle.join();
        }
    }

    /// Returns the latest valid size seen so far (for tests/diagnostics).
    #[cfg(test)]
    pub(crate) fn latest(&self) -> Option<WindowGeometry> {
        self.shared
            .0
            .lock()
            .ok()
            .and_then(|guard| guard.slot.latest())
    }

    /// Worker body: waits for dirty/shutdown, debounces the burst, then
    /// writes the latest value once. Loops until `shutdown` is set, at which
    /// point it performs one final write of the latest value and exits.
    fn run(&self) {
        loop {
            let pending = {
                let (lock, cvar) = &*self.shared;
                let mut guard = match lock.lock() {
                    Ok(guard) => guard,
                    Err(_) => return,
                };
                while !guard.dirty && !guard.shutdown {
                    guard = match cvar.wait(guard) {
                        Ok(guard) => guard,
                        Err(_) => return,
                    };
                }
                if guard.shutdown {
                    // Final flush on the worker so `shutdown()` is durable even
                    // if the owner never calls `flush()` first.
                    drop(guard);
                    self.flush();
                    return;
                }
                // Trailing-edge debounce: restart the quiet window every time
                // a new event arrives, so a drag burst yields one write.
                loop {
                    let (next, timed_out) = match cvar.wait_timeout(guard, DEBOUNCE) {
                        Ok(result) => result,
                        Err(_) => return,
                    };
                    guard = next;
                    if guard.shutdown {
                        drop(guard);
                        self.flush();
                        return;
                    }
                    if timed_out.timed_out() {
                        break;
                    }
                }
                guard.dirty = false;
                guard.slot.latest()
            };
            if let Some(geom) = pending {
                let _ = save_atomic(&self.path, &geom);
            }
        }
    }
}

/// Loads and validates the persisted geometry. Returns `None` when the file is
/// missing, unreadable, corrupt, or holds an unrestorable size.
pub(crate) fn load_from_path(path: &Path) -> Option<WindowGeometry> {
    let bytes = std::fs::read(path).ok()?;
    let geom: WindowGeometry = serde_json::from_slice(&bytes).ok()?;
    geom.is_valid().then_some(geom)
}

/// Serializes `geom` and atomically replaces `path` (temp file + rename).
///
/// Creates the parent directory when missing. Returns the underlying I/O or
/// serialization error to the caller; production call sites treat geometry as
/// best-effort and ignore it.
pub(crate) fn save_atomic(path: &Path, geom: &WindowGeometry) -> io::Result<()> {
    if !geom.is_valid() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing to persist invalid window geometry",
        ));
    }
    let json = serde_json::to_vec_pretty(geom).map_err(io::Error::other)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Temp file in the same directory so the rename stays on one filesystem
    // (atomic) and never leaves a truncated destination behind.
    let tmp = path.with_extension(format!(
        "json.tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    match std::fs::write(&tmp, json).and_then(|()| std::fs::rename(&tmp, path)) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(&tmp);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_accepts_restorable_range_only() {
        assert!(WindowGeometry::new(1280.0, 800.0).is_valid());
        assert!(WindowGeometry::new(MIN_WIDTH, MIN_HEIGHT).is_valid());
        assert!(WindowGeometry::new(MAX_EDGE, MAX_EDGE).is_valid());
        for geom in [
            WindowGeometry::new(f64::NAN, 800.0),
            WindowGeometry::new(1280.0, f64::INFINITY),
            WindowGeometry::new(100.0, 800.0),
            WindowGeometry::new(1280.0, 100.0),
            WindowGeometry::new(100_000.0, 800.0),
            WindowGeometry::new(1280.0, 100_000.0),
        ] {
            assert!(!geom.is_valid(), "should reject {geom:?}");
        }
    }

    #[test]
    fn burst_coalesces_to_latest_valid_value() {
        let mut slot = LatestSlot::default();
        // Simulate a drag burst: every intermediate size is offered, only the
        // last valid one may survive.
        for width in [1000.0, 1100.0, 1250.0, 1400.0] {
            slot.push(WindowGeometry::new(width, 800.0));
        }
        // A bogus event mid-burst must not clobber the last good value.
        slot.push(WindowGeometry::new(f64::NAN, 800.0));
        slot.push(WindowGeometry::new(1600.0, 900.0));
        assert_eq!(
            slot.latest(),
            Some(WindowGeometry::new(1600.0, 900.0)),
            "coalescing must preserve the latest valid size"
        );
    }

    #[test]
    fn invalid_values_never_overwrite_valid() {
        let mut slot = LatestSlot::default();
        slot.push(WindowGeometry::new(1280.0, 800.0));
        slot.push(WindowGeometry::new(10.0, 10.0));
        slot.push(WindowGeometry::new(f64::INFINITY, 800.0));
        assert_eq!(slot.latest(), Some(WindowGeometry::new(1280.0, 800.0)));
        // Empty slot stays empty when only invalid values arrive.
        let mut empty = LatestSlot::default();
        empty.push(WindowGeometry::new(f64::NAN, f64::NAN));
        assert_eq!(empty.latest(), None);
    }

    #[test]
    fn atomic_save_and_load_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("window_geometry.json");
        let geom = WindowGeometry::new(1440.0, 900.0);
        save_atomic(&path, &geom).expect("save");
        assert_eq!(load_from_path(&path), Some(geom));
        // Corrupt content and out-of-range content both load as None.
        std::fs::write(&path, b"{not json").expect("write corrupt");
        assert_eq!(load_from_path(&path), None);
        save_atomic(&path, &geom).expect("save again");
        std::fs::write(&path, r#"{"width":10.0,"height":10.0}"#).expect("write tiny");
        assert_eq!(load_from_path(&path), None);
        assert!(load_from_path(&dir.path().join("missing.json")).is_none());
    }

    #[test]
    fn atomic_save_refuses_invalid_geometry() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("window_geometry.json");
        let result = save_atomic(&path, &WindowGeometry::new(f64::NAN, 800.0));
        assert!(result.is_err());
        assert!(!path.exists(), "invalid geometry must not create a file");
    }

    #[test]
    fn persister_flush_writes_latest_without_timing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("window_geometry.json");
        let persister = GeometryPersister::new(path.clone());
        // Rapid burst with no sleeps: only synchronous `flush()` is asserted,
        // so no timing sensitivity.
        for width in [1000.0, 1200.0, 1500.0] {
            persister.request_save(WindowGeometry::new(width, 800.0));
        }
        persister.request_save(WindowGeometry::new(f64::NAN, 800.0));
        assert_eq!(
            persister.latest(),
            Some(WindowGeometry::new(1500.0, 800.0)),
            "request_save must keep the latest valid size in memory"
        );
        persister.flush();
        assert_eq!(
            load_from_path(&path),
            Some(WindowGeometry::new(1500.0, 800.0))
        );
        // Invalid-only persister writes nothing.
        let empty_path = dir.path().join("empty.json");
        let empty = GeometryPersister::new(empty_path.clone());
        empty.request_save(WindowGeometry::new(1.0, 1.0));
        empty.flush();
        assert!(!empty_path.exists());
        empty.shutdown();
        persister.shutdown();
    }

    #[test]
    fn persister_shutdown_flushes_latest_deterministically() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("window_geometry.json");
        let persister = GeometryPersister::new(path.clone());
        persister.request_save(WindowGeometry::new(1280.0, 800.0));
        persister.request_save(WindowGeometry::new(1600.0, 900.0));
        // `shutdown()` joins the worker after its final write, so the
        // assertion below is deterministic with no sleeps.
        persister.shutdown();
        assert_eq!(
            load_from_path(&path),
            Some(WindowGeometry::new(1600.0, 900.0))
        );
    }
}
