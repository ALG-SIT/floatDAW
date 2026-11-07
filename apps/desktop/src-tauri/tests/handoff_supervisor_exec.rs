//! Exercises the production exec seam and the desktop binary's early supervisor entry.
#![cfg(all(target_os = "macos", debug_assertions))]

#[path = "../src/handoff_supervisor.rs"]
mod handoff_supervisor;

use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct OwnedChild {
    child: Child,
    reaped: bool,
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        if self.reaped {
            return;
        }
        // The unreaped leader pins this process-group identity until the last signal.
        if let Ok(mut killer) = Command::new("/bin/kill")
            .args(["-KILL", "--", &format!("-{}", self.child.id())])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if matches!(killer.try_wait(), Ok(Some(_))) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            if !matches!(killer.try_wait(), Ok(Some(_))) {
                let _ = killer.kill();
            }
        }
        let _ = self.child.kill();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

struct Successor(Child);

impl Drop for Successor {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if matches!(self.0.try_wait(), Ok(Some(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn spawn_successor() -> Successor {
    Successor(
        Command::new("/bin/sh")
            .args(["-c", "sleep 2; exit 37"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

#[test]
fn real_exec_reaches_early_entry_and_waits_for_owned_child() {
    const ROLE: &str = "FLOAT_TEST_HANDOFF_EXEC_CHILD";
    if let Some(trace) = std::env::var_os(ROLE) {
        let child = spawn_successor();
        std::fs::write(trace, format!("{} {}", std::process::id(), child.0.id())).unwrap();
        handoff_supervisor::exec_or_hide(
            Ok(std::path::PathBuf::from(env!(
                "CARGO_BIN_EXE_float-desktop"
            ))),
            child.0.id(),
        );
        panic!("supervisor exec unexpectedly returned to the fallback path");
    }

    let temp = tempfile::tempdir().unwrap();
    let trace = temp.path().join("pids");
    let sentinel = temp.path().join("config-must-not-be-created");
    let mut supervisor = OwnedChild {
        child: Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "real_exec_reaches_early_entry_and_waits_for_owned_child",
            ])
            .env(ROLE, &trace)
            .env("FLOAT_CONFIG_DIR", &sentinel)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap(),
        reaped: false,
    };
    let expected_pid = supervisor.child.id();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !trace.exists() && Instant::now() < deadline {
        if supervisor.child.try_wait().unwrap().is_some() {
            supervisor.reaped = true;
            panic!("harness exited before PID trace");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let trace_text = std::fs::read_to_string(&trace).expect("timed out waiting for PID trace");
    let pids: Vec<u32> = trace_text
        .split_whitespace()
        .map(|v| v.parse().unwrap())
        .collect();
    assert_eq!(pids.len(), 2);
    assert_eq!(pids[0], expected_pid, "exec must preserve the original PID");
    assert_ne!(pids[1], expected_pid);
    std::thread::sleep(Duration::from_millis(300));
    if supervisor.child.try_wait().unwrap().is_some() {
        supervisor.reaped = true;
        panic!("supervisor must wait for its child");
    }
    let status = loop {
        if let Some(status) = supervisor.child.try_wait().unwrap() {
            supervisor.reaped = true;
            break status;
        }
        assert!(Instant::now() < deadline, "supervisor did not exit");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(
        status.code(),
        Some(37),
        "supervisor must return its child's status"
    );
    assert!(
        !sentinel.exists(),
        "early entry must precede config/cache initialization"
    );
}
