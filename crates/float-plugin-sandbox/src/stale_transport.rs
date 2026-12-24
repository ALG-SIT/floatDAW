//! Reclaims Audio IPC files whose owner died before `Drop` could delete them.

use std::path::Path;
use std::time::{Duration, SystemTime};

/// A live owner in another PID namespace looks dead from here. Its child opens
/// the file during startup, so only files well past any startup are removed.
const MIN_AGE: Duration = Duration::from_secs(10 * 60);

/// Sweeps the transport directories once per process. Non-RT setup only.
pub(crate) fn sweep_once() {
    static SWEEP: std::sync::Once = std::sync::Once::new();
    SWEEP.call_once(|| {
        sweep(&std::env::temp_dir());
        #[cfg(target_os = "linux")]
        sweep(Path::new("/dev/shm"));
    });
}

/// Best effort: a leftover that cannot be read or removed must not block a plug-in.
fn sweep(directory: &Path) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let Some(owner) = entry.file_name().to_str().and_then(owner_pid) else {
            continue;
        };
        let expired = entry.metadata().is_ok_and(|metadata| {
            metadata.is_file()
                && metadata
                    .modified()
                    .ok()
                    .and_then(|modified| now.duration_since(modified).ok())
                    .is_some_and(|age| age >= MIN_AGE)
        });
        if expired && process_is_gone(owner) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Parses `float-sandbox-<pid>-<id>-<nanos>.shm`, the name `unique_transport_path` writes.
fn owner_pid(name: &str) -> Option<u32> {
    let mut parts = name
        .strip_prefix("float-sandbox-")?
        .strip_suffix(".shm")?
        .split('-');
    let pid = parts.next()?.parse().ok()?;
    parts.next()?.parse::<u64>().ok()?;
    parts.next()?.parse::<u128>().ok()?;
    parts.next().is_none().then_some(pid)
}

/// True only when the OS reports that no such process exists.
#[cfg(unix)]
fn process_is_gone(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 only checks for existence; pid is positive, so it cannot
    // address a process group.
    pid > 0
        && unsafe { libc::kill(pid, 0) } != 0
        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// True only when the OS reports that no such process exists.
#[cfg(windows)]
fn process_is_gone(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, GetLastError};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    // SAFETY: the handle is closed before returning and never escapes.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return pid != 0 && GetLastError() == ERROR_INVALID_PARAMETER;
        }
        CloseHandle(process);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    const CREATE_MARKER: &str = "FLOAT_SANDBOX_SWEEP_CREATE";

    struct Directory(PathBuf);

    impl Directory {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("float-sweep-test-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn file(&self, name: &str, age: Duration) -> PathBuf {
            let path = self.0.join(name);
            let file = std::fs::File::create(&path).unwrap();
            file.set_modified(SystemTime::now() - age).unwrap();
            path
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn finished_pid() -> u32 {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        child.wait().unwrap();
        child.id()
    }

    #[test]
    fn sweep_removes_only_old_files_of_dead_owners() {
        let directory = Directory::new();
        let dead = finished_pid();
        let live = std::process::id();
        let old = MIN_AGE * 2;

        let stale = directory.file(&format!("float-sandbox-{dead}-1-42.shm"), old);
        let kept = [
            directory.file(&format!("float-sandbox-{dead}-2-42.shm"), Duration::ZERO),
            directory.file(&format!("float-sandbox-{live}-1-42.shm"), old),
            directory.file(&format!("float-sandbox-{dead}-1-42.shm.ready"), old),
            directory.file(&format!("float-sandbox-{dead}-notes.shm"), old),
            directory.file(&format!("other-{dead}-1-42.shm"), old),
        ];
        // Init belongs to another user: the probe fails, but not because it is gone.
        #[cfg(unix)]
        let foreign = directory.file("float-sandbox-1-1-42.shm", old);
        sweep(&directory.0);

        assert!(!stale.exists());
        #[cfg(unix)]
        assert!(foreign.exists());
        for path in kept {
            assert!(path.exists(), "{} must stay", path.display());
        }
    }

    #[test]
    fn creating_a_transport_reclaims_a_crashed_owners_file() {
        if std::env::var_os(CREATE_MARKER).is_some() {
            drop(crate::SandboxTransport::create(0).unwrap());
            return;
        }
        let directory = Directory::new();
        let stale = directory.file(
            &format!("float-sandbox-{}-1-42.shm", finished_pid()),
            MIN_AGE * 2,
        );
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "stale_transport::tests::creating_a_transport_reclaims_a_crashed_owners_file",
            ])
            .env(CREATE_MARKER, "1")
            .env("TMPDIR", &directory.0)
            .env("TMP", &directory.0)
            .env("TEMP", &directory.0)
            .stdout(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
        assert!(!stale.exists());
    }
}
