//! Counts running Float DAW processes, so an update never replaces the files of another one.
//!
//! Every process holds a shared lock on one file until it exits; the OS releases it even
//! after a crash. Installing takes the lock exclusively, which fails while others run.

use super::UpdateError;
use std::{fs::File, path::Path, sync::OnceLock};

static RUNNING: OnceLock<Option<File>> = OnceLock::new();

/// Called once at startup. A process that cannot take the lock still runs.
pub(crate) fn register() {
    RUNNING.get_or_init(|| open(&crate::headless::work_root()));
}

fn open(root: &Path) -> Option<File> {
    std::fs::create_dir_all(root).ok()?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("running.lock"))
        .ok()?;
    let _ = file.try_lock_shared();
    Some(file)
}

/// Returns to the shared lock when dropped, before a restarted process registers itself.
pub(super) struct OnlyInstance<'a>(Option<&'a File>);

impl Drop for OnlyInstance<'_> {
    fn drop(&mut self) {
        if let Some(file) = self.0 {
            let _ = file.unlock();
            let _ = file.try_lock_shared();
        }
    }
}

pub(super) fn only_instance() -> Result<OnlyInstance<'static>, UpdateError> {
    exclusive(RUNNING.get().and_then(Option::as_ref))
}

fn exclusive(file: Option<&File>) -> Result<OnlyInstance<'_>, UpdateError> {
    let guard = OnlyInstance(file);
    if let Some(file) = file {
        let _ = file.unlock();
        file.try_lock().map_err(|_| UpdateError::OtherInstances)?;
    }
    Ok(guard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installs_only_while_no_other_process_is_registered() {
        let tmp = tempfile::tempdir().unwrap();
        let this = open(tmp.path());
        let other = open(tmp.path());
        assert!(exclusive(this.as_ref()).is_err());
        // The refusal must leave this process registered.
        assert!(exclusive(other.as_ref()).is_err());
        drop(other);
        drop(exclusive(this.as_ref()).unwrap());
        let restarted = open(tmp.path());
        assert!(exclusive(this.as_ref()).is_err());
        drop(this);
        assert!(exclusive(restarted.as_ref()).is_ok());
    }
}
