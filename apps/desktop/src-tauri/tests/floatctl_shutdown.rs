//! `floatctl shutdown` must get its reply before the runtime goes away (#152).

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

/// Kills the runtime if the test panics before a clean exit.
struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `http_only` hides the socket from floatctl. Windows has no socket either way.
fn shutdown_once(http_only: bool) {
    let root = tempfile::tempdir().unwrap();
    let mut runtime = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_float-desktop"))
            .args(["--headless", "--new-project", "--no-audio"])
            .args(["--automation-http-port", "0", "--project"])
            .arg(root.path().join("shutdown.floatproj"))
            .env("FLOAT_CONFIG_DIR", root.path().join("config"))
            .env("FLOAT_VST3_CACHE_DIR", root.path().join("scan-cache"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut ready = String::new();
    BufReader::new(runtime.0.stdout.take().unwrap())
        .read_line(&mut ready)
        .unwrap();
    let mut discovery: Value = serde_json::from_str(&ready).unwrap();
    assert!(discovery["http_url"].is_string(), "{ready}");
    if http_only {
        discovery["socket_path"] = "".into();
    }
    let discovery_file = root.path().join("discovery.json");
    std::fs::write(&discovery_file, discovery.to_string()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_floatctl"))
        .arg("--discovery")
        .arg(&discovery_file)
        .arg("shutdown")
        .output()
        .unwrap();
    assert!(output.status.success(), "http_only={http_only}: {output:?}");
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["shutting_down"], true);
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = runtime.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "runtime did not exit");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "runtime exit: {status}");
}

#[test]
fn shutdown_succeeds_repeatedly_over_the_socket() {
    for _ in 0..20 {
        shutdown_once(false);
    }
}

#[test]
fn shutdown_succeeds_repeatedly_over_http() {
    for _ in 0..20 {
        shutdown_once(true);
    }
}
