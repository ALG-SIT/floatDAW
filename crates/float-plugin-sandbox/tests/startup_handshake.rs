//! Regression coverage for children that close stdout before publishing READY.

#![cfg(unix)]

use float_plugin_sandbox::SandboxGainChain;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct FixtureScript(PathBuf);

impl FixtureScript {
    fn new(body: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "float-startup-handshake-{}-{}.sh",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .expect("create isolated child fixture");
        writeln!(file, "#!/bin/sh\n{body}").expect("write child fixture");
        let mut permissions = file
            .metadata()
            .expect("read fixture metadata")
            .permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(&path, permissions).expect("make child fixture executable");
        Self(path)
    }
}

impl Drop for FixtureScript {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn start_au_with_fixture(path: &Path) -> String {
    match SandboxGainChain::spawn_au(path, "aumu:test:demo") {
        Err(error) => error.to_string(),
        Ok(_) => panic!("fixture unexpectedly published READY"),
    }
}

#[test]
fn startup_eof_preserves_a_child_that_exits_during_the_grace() {
    let fixture = FixtureScript::new("exec 1>&-\nsleep 0.1\nexit 7");
    let started = Instant::now();

    let error = start_au_with_fixture(&fixture.0);

    assert!(error.contains("exit code 7"), "{error}");
    assert!(
        !error.contains("forced termination"),
        "a child that exits during the grace must remain distinguishable: {error}"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn startup_eof_with_a_live_child_is_bounded_and_labeled_as_forced() {
    let fixture = FixtureScript::new("exec 1>&-\nIFS= read -r _");
    let started = Instant::now();

    let error = start_au_with_fixture(&fixture.0);

    assert!(
        error.contains("remained alive beyond the 500 ms exit grace"),
        "{error}"
    );
    assert!(error.contains("forced termination"), "{error}");
    assert!(started.elapsed() < Duration::from_secs(2));
}
