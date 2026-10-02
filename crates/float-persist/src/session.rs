//! v3 §8: session lock and clean-shutdown marker driving recovery proposals.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::SaveError;

const RECOVERY_DIR: &str = "recovery";
const SESSION_LOCK: &str = "session.lock";

/// Contents of `recovery/session.lock`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SessionLock {
    pid: u32,
    opened_at: i64,
    #[serde(default)]
    clean: bool,
}

/// Pre-open inspection result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionState {
    /// No previous lock: the last session closed cleanly (or never existed).
    Clean,
    /// A lock was left behind: the previous session did not close cleanly and
    /// recovery candidates (autosave + unreflected history) should be offered.
    PreviousUnclean,
}

/// Checks for a leftover lock without modifying anything.
pub fn inspect_session(project_dir: impl AsRef<Path>) -> SessionState {
    let bytes = match fs::read(lock_path(project_dir.as_ref())) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return SessionState::Clean;
        }
        // Windows file locks are mandatory: a live owner's lock makes the file
        // unreadable, which must not be mistaken for a clean shutdown.
        Err(_) => return SessionState::PreviousUnclean,
    };
    serde_json::from_slice::<SessionLock>(&bytes)
        .ok()
        .filter(|lock| lock.clean)
        .map_or(SessionState::PreviousUnclean, |_| SessionState::Clean)
}

/// Holds the session lock; dropping without [`SessionGuard::close`] leaves the lock
/// on disk, which the next open reports as an unclean shutdown.
#[derive(Debug)]
pub struct SessionGuard {
    path: PathBuf,
    file: Option<File>,
    closed: bool,
}

impl SessionGuard {
    /// Takes an OS-backed exclusive lock and returns the guard plus the previous
    /// clean-shutdown state. A live owner is never overwritten.
    pub fn acquire(
        project_dir: impl AsRef<Path>,
        opened_at: i64,
    ) -> Result<(Self, SessionState), SaveError> {
        let project_dir = project_dir.as_ref();
        let dir = project_dir.join(RECOVERY_DIR);
        crate::create_dir(&dir)?;
        let path = lock_path(project_dir);
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|source| SaveError::Io {
                operation: "open session lock",
                path: path.clone(),
                source,
            })?;
        file.try_lock().map_err(|source| SaveError::Io {
            operation: "acquire session lock",
            path: path.clone(),
            source: source.into(),
        })?;

        let mut previous = Vec::new();
        file.read_to_end(&mut previous)
            .map_err(|source| SaveError::Io {
                operation: "read session lock",
                path: path.clone(),
                source,
            })?;
        let state = serde_json::from_slice::<SessionLock>(&previous)
            .ok()
            .filter(|lock| lock.clean)
            .map_or(SessionState::PreviousUnclean, |_| SessionState::Clean);
        let state = if previous.is_empty() {
            SessionState::Clean
        } else {
            state
        };
        let lock = SessionLock {
            pid: std::process::id(),
            opened_at,
            clean: false,
        };
        let bytes = serde_json::to_vec_pretty(&lock).map_err(crate::SchemaError::from)?;
        write_lock(&mut file, &path, &bytes)?;
        Ok((
            Self {
                path,
                file: Some(file),
                closed: false,
            },
            state,
        ))
    }

    /// Collects retired references during startup while retaining this exclusive lease.
    ///
    /// Call only before constructing the engine or loading its Undo history. Sweeping
    /// during an active editing session could remove references held only by history.
    /// The project path comes from the owned lock, so another project's lease cannot
    /// authorize a sweep and no unlocked gap permits a competing session to open.
    pub fn run_startup_gc(
        &self,
        grace_seconds: i64,
        now: i64,
    ) -> Result<crate::GcReport, SaveError> {
        assert!(
            self.file.is_some() && !self.closed,
            "startup GC requires an owned session lease"
        );
        let project_dir = self
            .path
            .parent()
            .and_then(Path::parent)
            .expect("session lock has a project parent");
        crate::gc::sweep(project_dir, grace_seconds, now)
    }

    /// Clean shutdown: marks the owned lock clean before releasing it.
    pub fn close(mut self) -> Result<(), SaveError> {
        let lock = SessionLock {
            pid: std::process::id(),
            opened_at: 0,
            clean: true,
        };
        let bytes = serde_json::to_vec_pretty(&lock).map_err(crate::SchemaError::from)?;
        let file = self.file.as_mut().expect("open session lock");
        write_lock(file, &self.path, &bytes)?;
        self.closed = true;
        File::unlock(file).map_err(|source| SaveError::Io {
            operation: "release session lock",
            path: self.path.clone(),
            source,
        })?;
        self.file.take();
        Ok(())
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        // Intentionally leaves the lock in place when not closed: an abnormal exit
        // must be observable by the next open.
        let _ = self.closed;
    }
}

fn write_lock(file: &mut File, path: &Path, bytes: &[u8]) -> Result<(), SaveError> {
    file.seek(SeekFrom::Start(0))
        .and_then(|_| file.set_len(0))
        .and_then(|_| file.write_all(bytes))
        .and_then(|_| file.sync_all())
        .map_err(|source| SaveError::Io {
            operation: "write session lock",
            path: path.to_path_buf(),
            source,
        })
}

fn lock_path(project_dir: &Path) -> PathBuf {
    project_dir.join(RECOVERY_DIR).join(SESSION_LOCK)
}
