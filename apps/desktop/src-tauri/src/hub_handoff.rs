use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

pub(crate) const HANDOFF_ENV: &str = "FLOAT_HUB_HANDOFF_DIR";
const READY: &str = "ready";
const COMMITTED: &str = "committed";

/// A failed handoff. A live child must prevent rollback of the old session.
#[derive(Debug)]
pub(crate) struct HandoffError {
    pub(crate) message: String,
    pub(crate) child_may_be_alive: bool,
}

impl std::fmt::Display for HandoffError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// Child-side gate. A missing gate denotes a normal, non-handoff launch.
pub(crate) struct ChildGate {
    dir: PathBuf,
    committed: bool,
    valid: bool,
}

impl Drop for ChildGate {
    fn drop(&mut self) {
        if self.valid {
            cleanup(&self.dir);
        }
    }
}

impl ChildGate {
    pub(crate) fn from_env() -> Option<Self> {
        let dir = PathBuf::from(std::env::var_os(HANDOFF_ENV)?);
        Self::pending(dir)
    }

    /// The directory is removed once the handoff is over. An app restart (in-app update)
    /// inherits the variable of a finished handoff, which must not gate the new process.
    fn pending(dir: PathBuf) -> Option<Self> {
        match fs::symlink_metadata(&dir) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            _ => Some(Self::new(dir)),
        }
    }

    pub(crate) fn new(dir: PathBuf) -> Self {
        let name_valid = dir
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix("float-hub-handoff-"))
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok());
        let parent = dir
            .canonicalize()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        let temp = std::env::temp_dir().canonicalize().ok();
        let valid =
            name_valid && matches!((parent, temp), (Some(parent), Some(temp)) if parent == temp);
        Self {
            dir,
            committed: false,
            valid,
        }
    }

    /// Report readiness only after the frontend has observed Hub backend state.
    pub(crate) fn observe_ready(&self) -> io::Result<()> {
        if self.committed {
            return Ok(());
        }
        self.validate()?;
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.dir.join(READY))
        {
            Ok(mut file) => file.write_all(b"ready"),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Before commit, selecting a project is forbidden. Commit is irrevocable.
    pub(crate) fn selection_allowed(&mut self) -> io::Result<bool> {
        if self.committed {
            return Ok(true);
        }
        self.validate()?;
        match fs::metadata(self.dir.join(COMMITTED)) {
            Ok(_) => {
                self.committed = true;
                // The parent has committed and no longer needs the directory.
                cleanup(&self.dir);
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn validate(&self) -> io::Result<()> {
        if self.valid {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid Hub handoff directory",
            ))
        }
    }
}

fn cleanup(dir: &Path) {
    for name in [READY, COMMITTED, "commit.pending"] {
        let _ = fs::remove_file(dir.join(name));
    }
    let _ = fs::remove_dir(dir);
}

struct Directory(PathBuf, bool);
impl Drop for Directory {
    fn drop(&mut self) {
        if self.1 {
            cleanup(&self.0);
        }
    }
}

fn create_directory() -> io::Result<Directory> {
    let path = std::env::temp_dir().join(format!("float-hub-handoff-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&path)?;
    Ok(Directory(path, true))
}

fn commit(dir: &Path) -> io::Result<()> {
    let pending = dir.join("commit.pending");
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&pending)?;
    file.write_all(b"committed")?;
    drop(file);
    fs::rename(pending, dir.join(COMMITTED))
}

fn abort(child: &mut Child, cause: String) -> HandoffError {
    if let Err(kill_error) = child.kill() {
        match child.try_wait() {
            Ok(Some(_)) => {
                return HandoffError {
                    message: cause,
                    child_may_be_alive: false,
                };
            }
            result => {
                return HandoffError {
                    message: format!(
                        "{cause}; could not terminate child: {kill_error}; status: {result:?}"
                    ),
                    child_may_be_alive: true,
                };
            }
        }
    }
    match child.wait() {
        Ok(_) => HandoffError {
            message: cause,
            child_may_be_alive: false,
        },
        Err(wait_error) => HandoffError {
            message: format!("{cause}; unable to confirm child termination: {wait_error}"),
            child_may_be_alive: true,
        },
    }
}

/// Spawn a successor and commit only after it reports Hub readiness.
pub(crate) fn spawn_hub(command: &mut Command, timeout: Duration) -> Result<Child, HandoffError> {
    let mut dir = create_directory().map_err(|error| HandoffError {
        message: format!("could not create handoff directory: {error}"),
        child_may_be_alive: false,
    })?;
    let mut child = command
        .env(HANDOFF_ENV, &dir.0)
        .spawn()
        .map_err(|error| HandoffError {
            message: format!("could not spawn Hub: {error}"),
            child_may_be_alive: false,
        })?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return Err(HandoffError {
                    message: format!("Hub exited before readiness: {status}"),
                    child_may_be_alive: false,
                });
            }
            Ok(None) => {}
            Err(error) => return Err(abort(&mut child, format!("could not check Hub: {error}"))),
        }
        match fs::metadata(dir.0.join(READY)) {
            Ok(_) => {
                if let Err(error) = commit(&dir.0) {
                    return Err(abort(&mut child, format!("could not commit Hub: {error}")));
                }
                // Ownership of the directory transfers to the child after commit.
                dir.1 = false;
                return Ok(child);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(abort(
                    &mut child,
                    format!("could not check Hub readiness: {error}"),
                ));
            }
        }
        if started.elapsed() >= timeout {
            return Err(abort(&mut child, "Hub readiness timed out".to_owned()));
        }
        thread::sleep(Duration::from_millis(10).min(timeout.saturating_sub(started.elapsed())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir() -> Directory {
        create_directory().unwrap()
    }

    #[test]
    fn readiness_does_not_allow_selection_until_commit() {
        let dir = test_dir();
        let mut gate = ChildGate::new(dir.0.clone());
        gate.observe_ready().unwrap();
        assert!(!gate.selection_allowed().unwrap());
        commit(&dir.0).unwrap();
        assert!(gate.selection_allowed().unwrap());
        assert!(gate.selection_allowed().unwrap());
        gate.observe_ready().unwrap();
        assert!(!dir.0.exists());
    }

    #[test]
    fn invalid_directory_fails_closed_without_deleting_files() {
        let root = test_dir();
        let dir = root.0.join("unrelated");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(COMMITTED), b"unrelated").unwrap();
        let mut gate = ChildGate::new(dir.clone());
        assert!(gate.observe_ready().is_err());
        assert!(gate.selection_allowed().is_err());
        drop(gate);
        assert_eq!(fs::read(dir.join(COMMITTED)).unwrap(), b"unrelated");
        fs::remove_file(dir.join(COMMITTED)).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn restart_after_a_finished_handoff_is_a_normal_launch() {
        let dir = create_directory().unwrap();
        let mut gate = ChildGate::pending(dir.0.clone()).unwrap();
        assert!(!gate.selection_allowed().unwrap());
        commit(&dir.0).unwrap();
        assert!(gate.selection_allowed().unwrap());
        assert!(ChildGate::pending(dir.0.clone()).is_none());
    }

    #[test]
    fn dropping_gate_after_commit_removes_unobserved_handoff() {
        let dir = test_dir();
        let gate = ChildGate::new(dir.0.clone());
        gate.observe_ready().unwrap();
        commit(&dir.0).unwrap();
        drop(gate);
        assert!(!dir.0.exists());
    }

    // The parent starts this exact test in a new process with an explicit role.
    #[test]
    fn child_entry() {
        let Ok(role) = std::env::var("FLOAT_HANDOFF_TEST_ROLE") else {
            return;
        };
        let record = PathBuf::from(std::env::var_os("FLOAT_HANDOFF_TEST_RECORD").unwrap());
        let mut gate = ChildGate::from_env().unwrap();
        fs::write(&record, gate.dir.to_string_lossy().as_bytes()).unwrap();
        if role == "exit" {
            return;
        }
        if role == "ready" {
            gate.observe_ready().unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            while !gate.selection_allowed().unwrap() {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(5));
            }
            return;
        }
        thread::sleep(Duration::from_secs(30));
    }

    fn child_command(role: &str, record: &Path) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .arg("--exact")
            .arg("hub_handoff::tests::child_entry")
            .arg("--nocapture")
            .env("FLOAT_HANDOFF_TEST_ROLE", role)
            .env("FLOAT_HANDOFF_TEST_RECORD", record);
        command
    }

    #[test]
    fn timeout_and_early_exit_reap_child_and_clean_directory() {
        for role in ["timeout", "exit"] {
            let root = test_dir();
            let record = root.0.join("record");
            let error =
                spawn_hub(&mut child_command(role, &record), Duration::from_secs(2)).unwrap_err();
            assert!(!error.child_may_be_alive, "{error}");
            let dir = PathBuf::from(fs::read_to_string(&record).unwrap());
            assert!(!dir.exists(), "failed handoff directory remains");
            fs::remove_file(record).unwrap();
        }
    }

    #[test]
    fn successful_handoff_commits_and_child_cleans_directory() {
        let root = test_dir();
        let record = root.0.join("record");
        let mut child =
            spawn_hub(&mut child_command("ready", &record), Duration::from_secs(5)).unwrap();
        assert!(child.wait().unwrap().success());
        let dir = PathBuf::from(fs::read_to_string(&record).unwrap());
        assert!(!dir.exists());
        fs::remove_file(record).unwrap();
    }
}
