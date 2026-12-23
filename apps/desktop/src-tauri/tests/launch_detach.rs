//! `floatctl launch` leaves the runtime behind for later commands, so it must not die
//! with the caller's process group (#195). Agent shells clean up a finished command by
//! killing that group. `--wait` stays in it, so Ctrl-C still reaches the runtime.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Shuts the runtime down even when an assertion fails.
struct Session {
    root: tempfile::TempDir,
}

impl Session {
    fn new() -> Self {
        Self {
            root: tempfile::tempdir().expect("tempdir"),
        }
    }

    fn project(&self) -> PathBuf {
        self.root.path().join("detach.floatproj")
    }

    fn floatctl(&self) -> Command {
        let root: &Path = self.root.path();
        let mut command = Command::new(env!("CARGO_BIN_EXE_floatctl"));
        command
            .env("FLOAT_DESKTOP_BIN", env!("CARGO_BIN_EXE_float-desktop"))
            .env("FLOAT_CONFIG_DIR", root.join("config"))
            .env("FLOAT_VST3_CACHE_DIR", root.join("scan-cache"))
            .stdin(Stdio::null());
        command
    }

    /// Starts `floatctl launch` as the leader of its own group, standing in for the
    /// caller's shell, and returns once the readiness line arrives.
    fn launch(&self, wait: bool) -> (Child, BufReader<std::process::ChildStdout>) {
        let mut command = self.floatctl();
        command
            .args(["launch", "--new-project", "--no-audio", "--http-port", "0"])
            .arg("--project")
            .arg(self.project())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .process_group(0);
        if wait {
            command.arg("--wait");
        }
        let mut child = command.spawn().expect("floatctl launch");
        let mut stdout = BufReader::new(child.stdout.take().expect("piped stdout"));
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let _ = stdout.read_line(&mut line);
            let _ = sender.send((line, stdout));
        });
        let (line, stdout) = receiver
            .recv_timeout(Duration::from_secs(60))
            .expect("launch never published its discovery line");
        assert!(line.contains("socket_path"), "launch failed: {line:?}");
        (child, stdout)
    }

    fn rpc(&self, method: &str) -> bool {
        self.floatctl()
            .arg("--project")
            .arg(self.project())
            .arg(method)
            .output()
            .expect("floatctl")
            .status
            .success()
    }

    fn wait_until_gone(&self) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while self.rpc("describe") {
            assert!(Instant::now() < deadline, "runtime is still answering");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.rpc("shutdown");
    }
}

fn signal_group(leader: &Child, signal: &str) {
    // Fails harmlessly when nothing but the unreaped leader is left in the group.
    let _ = Command::new("kill")
        .arg(format!("-{signal}"))
        .arg("--")
        .arg(format!("-{}", leader.id()))
        .stderr(Stdio::null())
        .status()
        .expect("kill");
}

#[test]
fn launched_runtime_survives_the_callers_process_group() {
    let session = Session::new();
    let (mut caller, mut stdout) = session.launch(false);
    // EOF: floatctl has returned and the runtime does not hold the caller's pipe.
    stdout.read_to_end(&mut Vec::new()).expect("launch stdout");
    // The leader is not reaped yet, so its group id cannot have been reused.
    signal_group(&caller, "KILL");
    assert!(caller.wait().expect("floatctl wait").success());
    // Give a signalled runtime time to die before asking it anything.
    std::thread::sleep(Duration::from_millis(500));

    assert!(session.rpc("describe"), "runtime died with the caller");
    assert!(session.rpc("shutdown"), "shutdown failed");
    session.wait_until_gone();
}

#[test]
fn waiting_launch_still_ends_the_runtime_on_interrupt() {
    let session = Session::new();
    let (mut caller, _stdout) = session.launch(true);
    assert!(session.rpc("describe"));
    // What a terminal does for Ctrl-C: SIGINT to the foreground group.
    signal_group(&caller, "INT");
    caller.wait().expect("floatctl wait");
    session.wait_until_gone();
}
