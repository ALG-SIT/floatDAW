#!/usr/bin/env python3
"""Source-bound disposable macOS AppKit probe; no desktop/Tauri compilation.

Run: python3 apps/desktop/src-tauri/tests/handoff_supervisor_native.py --output DIR
Only this script's temporary .app and owned children are launched. No AX access.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import plistlib
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[4]
SOURCE = ROOT / "apps/desktop/src-tauri/src/handoff_supervisor.rs"
HELPER = r'''
#[path = "SOURCE"]
mod handoff_supervisor;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use objc2_foundation::MainThreadMarker;
use std::{path::PathBuf, process::Command};
fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    if args.get(1).and_then(|a| a.to_str()) == Some(handoff_supervisor::FLAG) {
        std::process::exit(handoff_supervisor::run_if_requested(args).unwrap());
    }
    let mtm = MainThreadMarker::new().unwrap();
    let _ = NSApplication::sharedApplication(mtm)
        .setActivationPolicy(NSApplicationActivationPolicy::Regular);
    let mode = args[1].to_str().unwrap();
    let dir = PathBuf::from(&args[2]);
    if mode == "child" {
        std::fs::write(dir.join("child-ready"), "ready").unwrap();
        while !dir.join("release").exists() { std::thread::sleep(std::time::Duration::from_millis(10)); }
        std::process::exit(37);
    }
    let mut child = Command::new(std::env::current_exe().unwrap()).arg("child").arg(&dir).spawn().unwrap();
    std::fs::write(dir.join("pids"), format!("{} {}", std::process::id(), child.id())).unwrap();
    while !dir.join("child-ready").exists() { std::thread::sleep(std::time::Duration::from_millis(10)); }
    if mode == "normal" {
        assert_eq!(handoff_supervisor::run_if_requested(["probe".into(), "--normal".into()]), None);
    } else if mode == "invalid" {
        assert_eq!(handoff_supervisor::run_if_requested(["probe".into(), handoff_supervisor::FLAG.into(), "0".into()]), Some(2));
    } else if mode == "exec" {
        let error = handoff_supervisor::exec(&std::env::current_exe().unwrap(), child.id());
        panic!("{error}");
    } else if mode == "refused" {
        let id = child.id();
        // AppKit is deliberately unavailable off the main thread. Must still wait.
        let code = std::thread::spawn(move || handoff_supervisor::run_if_requested(
            ["probe".into(), handoff_supervisor::FLAG.into(), id.to_string().into()]).unwrap()).join().unwrap();
        std::process::exit(code);
    } else {
        let exe = if mode == "missing-exe" {
            Err(std::io::Error::new(std::io::ErrorKind::NotFound, "injected current_exe failure"))
        } else { Ok(dir.join("nonexistent-executable")) };
        handoff_supervisor::exec_or_hide(exe, child.id());
    }
    std::process::exit(child.wait().unwrap().code().unwrap());
}
'''
OBSERVER = r'''
#import <AppKit/AppKit.h>
int main(int argc, char **argv) {
    @autoreleasepool {
        NSRunningApplication *app = [NSRunningApplication runningApplicationWithProcessIdentifier:atoi(argv[1])];
        if (!app) return 3;
        printf("%ld\n", (long)app.activationPolicy);
    }
}
'''


def until(fn, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = fn()
        if result:
            return result
        time.sleep(0.02)
    raise AssertionError("probe deadline exceeded")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--modes", nargs="+", choices=["exec", "missing-exe", "exec-failure", "refused", "normal", "invalid"], default=["exec", "missing-exe", "exec-failure", "refused", "normal", "invalid"])
    opts = parser.parse_args()
    opts.output.mkdir(parents=True, exist_ok=True)
    binding = {str(p.relative_to(ROOT)): hashlib.sha256(p.read_bytes()).hexdigest()
               for p in [SOURCE, Path(__file__).resolve(), SOURCE.parent / "lib.rs", SOURCE.parent.parent / "Cargo.toml"]}
    (opts.output / "source-sha256.json").write_text(json.dumps(binding, indent=2) + "\n")
    if os.uname().sysname != "Darwin":
        raise SystemExit("macOS only")
    with tempfile.TemporaryDirectory(prefix="handoff-native-", dir=os.environ["TMPDIR"]) as tmp:
        temp = Path(tmp)
        (temp / "src").mkdir()
        (temp / "src/main.rs").write_text(HELPER.replace("SOURCE", str(SOURCE)))
        (temp / "Cargo.toml").write_text('''[package]
name = "handoff-native-probe"
version = "0.0.0"
edition = "2024"
[dependencies]
nix = { version = "=0.30.1", features = ["process"] }
objc2-app-kit = { version = "0.3", default-features = false, features = ["std", "NSApplication", "NSResponder", "NSRunningApplication"] }
objc2-foundation = { version = "0.3", default-features = false, features = ["std", "NSObject"] }
''')
        env = dict(os.environ, CARGO_TARGET_DIR=str(temp / "target"))
        for label, command in [
            ("build", ["cargo", "build", "--offline", "--manifest-path", str(temp / "Cargo.toml")]),
            ("clippy", ["cargo", "clippy", "--offline", "--manifest-path", str(temp / "Cargo.toml"), "--all-targets", "--", "-D", "warnings"]),
            ("unit", ["cargo", "test", "--offline", "--manifest-path", str(temp / "Cargo.toml"), "--", "--test-threads=1"]),
        ]:
            result = subprocess.run(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            (opts.output / f"{label}.log").write_bytes(result.stdout)
            if result.returncode:
                raise SystemExit(f"{label} failed ({result.returncode}); see {opts.output}")
        app = temp / "HandoffProbe.app/Contents"
        (app / "MacOS").mkdir(parents=True)
        import shutil
        binary = app / "MacOS/probe"
        shutil.copy2(temp / "target/debug/handoff-native-probe", binary)
        with (app / "Info.plist").open("wb") as f:
            plistlib.dump({"CFBundleIdentifier": "test.float.handoff.disposable", "CFBundleExecutable": "probe", "CFBundlePackageType": "APPL"}, f)
        (temp / "observer.m").write_text(OBSERVER)
        subprocess.run(["clang", "-framework", "AppKit", str(temp / "observer.m"), "-o", str(temp / "observer")], check=True)
        def policy(pid):
            return int(subprocess.check_output([str(temp / "observer"), str(pid)], text=True))
        results = []
        for mode in opts.modes:
            case = temp / mode
            case.mkdir()
            with (opts.output / f"{mode}.log").open("w") as log:
                proc = subprocess.Popen([str(binary), mode, str(case)], stdout=log, stderr=log)
                try:
                    until(lambda: (case / "pids").exists() and (case / "child-ready").exists())
                    parent, child = map(int, (case / "pids").read_text().split())
                    assert parent == proc.pid, "supervisor changed PID"
                    expected = 0 if mode in ("refused", "normal", "invalid") else 2
                    try:
                        until(lambda: policy(parent) == expected)
                    except AssertionError:
                        raise AssertionError(f"{mode}: expected parent policy {expected}, observed {policy(parent)}, child {policy(child)}") from None
                    time.sleep(0.25)
                    assert proc.poll() is None, "supervisor stopped before successor"
                    assert policy(child) == 0, "successor activation changed"
                    (case / "release").touch()
                    assert proc.wait(timeout=10) == 37
                    results.append({"mode": mode, "parent_policy": expected, "child_policy": 0, "same_pid": True, "wait_exit": 37})
                finally:
                    (case / "release").touch()
                    if proc.poll() is None:
                        try:
                            proc.wait(timeout=3)
                        except subprocess.TimeoutExpired:
                            proc.kill()
                            proc.wait()
        (opts.output / "results.json").write_text(json.dumps(results, indent=2) + "\n")
        print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
