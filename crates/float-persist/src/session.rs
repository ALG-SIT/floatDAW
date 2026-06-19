//! v3 §8: session lock and clean-shutdown marker driving recovery proposals.

use std::fs;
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
    if lock_path(project_dir.as_ref()).exists() {
        SessionState::PreviousUnclean
    } else {
        SessionState::Clean
    }
}

/// Holds the session lock; dropping without [`SessionGuard::close`] leaves the lock
/// on disk, which the next open reports as an unclean shutdown.
#[derive(Debug)]
pub struct SessionGuard {
    path: PathBuf,
    closed: bool,
}

impl SessionGuard {
    /// Writes the lock (taking over any stale one) and returns the guard plus the
    /// pre-existing state so the caller can route to recovery UI.
    pub fn acquire(
        project_dir: impl AsRef<Path>,
        opened_at: i64,
    ) -> Result<(Self, SessionState), SaveError> {
        let project_dir = project_dir.as_ref();
        let state = inspect_session(project_dir);
        let dir = project_dir.join(RECOVERY_DIR);
        crate::create_dir(&dir)?;
        let path = lock_path(project_dir);
        let lock = SessionLock {
            pid: std::process::id(),
            opened_at,
        };
        let bytes = serde_json::to_vec_pretty(&lock).map_err(crate::SchemaError::from)?;
        crate::write_and_sync(&path, &bytes)?;
        Ok((
            Self {
                path,
                closed: false,
            },
            state,
        ))
    }

    /// Clean shutdown: removes the lock so the next open skips recovery.
    pub fn close(mut self) -> Result<(), SaveError> {
        self.closed = true;
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(SaveError::Io {
                operation: "remove session lock",
                path: self.path.clone(),
                source,
            }),
        }
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        // Intentionally leaves the lock in place when not closed: an abnormal exit
        // must be observable by the next open.
        let _ = self.closed;
    }
}

fn lock_path(project_dir: &Path) -> PathBuf {
    project_dir.join(RECOVERY_DIR).join(SESSION_LOCK)
}
