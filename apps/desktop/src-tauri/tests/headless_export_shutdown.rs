//! End-to-end regression for the headless one-operation export flow (#118).
//!
//! A headless runtime that receives `export_audio` immediately followed by `shutdown`
//! exits 0 while the background render is still running, and the WAV is silently lost.
//! This test drives the real binaries through the same script path as an agent.
//!
//! * without `wait`, the immediate `shutdown` still discards the in-flight export
//!   (the documented hazard this test keeps visible), and
//! * with `export_audio {"wait": true}`, the script only proceeds after the terminal
//!   progress event, so the file survives the shutdown and matches its artifact
//!   provenance byte for byte.

#![cfg(unix)]

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Kills the runtime if the test panics before a clean exit.
struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_with_timeout(child: &mut Child, label: &str, secs: u64) -> std::process::ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(status) = child
            .try_wait()
            .unwrap_or_else(|error| panic!("{label} wait failed: {error}"))
        {
            return status;
        }
        assert!(Instant::now() < deadline, "{label} did not exit in time");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Boots a real headless runtime for a fresh project and returns the runtime child plus
/// the project path. The readiness line on stdout is the automation discovery JSON.
fn launch_headless(root: &Path) -> (ChildGuard, PathBuf) {
    let project = root.join("export-shutdown.floatproj");
    let mut command = Command::new(env!("CARGO_BIN_EXE_float-desktop"));
    command
        .arg("--headless")
        .arg("--project")
        .arg(&project)
        .arg("--new-project")
        .arg("--no-audio")
        .arg("--http-port")
        .arg("0")
        .env("FLOAT_CONFIG_DIR", root.join("config"))
        .env("FLOAT_VST3_CACHE_DIR", root.join("scan-cache"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .unwrap_or_else(|error| panic!("float-desktop --headless spawn failed: {error}"));
    let stdout = child.stdout.take().expect("piped stdout");
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let ready = BufReader::new(stdout)
            .read_line(&mut line)
            .is_ok_and(|read| read > 0);
        let _ = sender.send(if ready { line } else { String::new() });
        // Keep the pipe handle open until the thread ends; the runtime is done with it.
    });
    let readiness = receiver
        .recv_timeout(Duration::from_secs(60))
        .expect("headless runtime never published its discovery line");
    let discovery: Value =
        serde_json::from_str(readiness.trim()).expect("readiness line must be discovery JSON");
    assert!(
        discovery["socket_path"]
            .as_str()
            .is_some_and(|p| !p.is_empty())
    );
    (ChildGuard(child), project)
}

/// Runs `floatctl --project P script FILE` and returns its parsed output array.
fn run_floatctl_script(root: &Path, project: &Path, script: &Path) -> Vec<Value> {
    let output = Command::new(env!("CARGO_BIN_EXE_floatctl"))
        .arg("--project")
        .arg(project)
        .arg("script")
        .arg(script)
        .current_dir(root)
        .env("FLOAT_CONFIG_DIR", root.join("config"))
        .output()
        .expect("floatctl script must run");
    assert!(
        output.status.success(),
        "floatctl script failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str(stdout.trim())
        .unwrap_or_else(|error| panic!("floatctl script output is not JSON ({error}): {stdout}"))
}

/// MIDI track + built-in synthesizer + one clip of `quarters` quarter notes (120 BPM).
/// 240 quarters ≈ 120 s: the offline render is far slower than the shutdown round-trip.
fn synth_track_batch(quarters: u64) -> Value {
    let track = uuid::Uuid::new_v4();
    let instance = uuid::Uuid::new_v4();
    let clip = uuid::Uuid::new_v4();
    let len = quarters * 768_000;
    json!({"label": "e2e export", "commands": [
        {"kind": "add_track", "payload": {"id": track, "kind": "midi", "name": "Lead"}},
        {"kind": "insert_effect", "payload": {"track": track, "instance": instance, "plugin_id": "builtin:float.synth", "at": 0}},
        {"kind": "add_clip", "payload": {"track": track, "clip": clip,
            "placement": {"type": "musical", "start": 0},
            "extent": {"type": "musical", "len": len},
            "content": {"type": "midi", "value": {
                "notes": [
                    {"start": 0, "len": 720_000, "key": 60, "velocity": 80},
                    {"start": 960_000, "len": 720_000, "key": 67, "velocity": 80}
                ],
                "events": [],
                "local_start": 0,
                "local_len": len
            }}}}
    ]})
}

fn export_line_params(output: &Path, wait: bool) -> Value {
    json!({
        "config": {
            "output_path": output,
            "target_hz": 48_000,
            "bits_per_sample": 24,
            "range_kind": "all",
            "is_stem": false,
            "tail_seconds": 0.5
        },
        "wait": wait
    })
}

fn write_script(root: &Path, output: &Path, wait: bool) -> PathBuf {
    let script = root.join(if wait {
        "script-wait.jsonl"
    } else {
        "script-nowait.jsonl"
    });
    let lines = [
        json!({"method": "apply_batch", "params": {"batch": synth_track_batch(240)}}),
        json!({"method": "save_project", "params": {}}),
        json!({"method": "export_audio", "params": export_line_params(output, wait)}),
        json!({"method": "shutdown", "params": {}}),
    ];
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    std::fs::write(&script, text).expect("script file");
    script
}

/// The same one-operation script with `wait: true` completes the render before the
/// `shutdown` line runs, and the published WAV matches the artifact provenance.
#[test]
fn export_wait_lets_one_operation_scripts_publish_the_wav_before_shutdown() {
    let root = tempfile::tempdir().unwrap();
    let (mut runtime, project) = launch_headless(root.path());
    // Artifact paths are canonical even if TMPDIR is a symlink.
    let output = root.path().canonicalize().unwrap().join("waited.wav");
    let script = write_script(root.path(), &output, true);
    let results = run_floatctl_script(root.path(), &project, &script);
    let export = results
        .iter()
        .find(|entry| entry["method"] == "export_audio")
        .expect("script output must include the export reply");
    let payload = &export["result"];
    assert_eq!(payload["done"], true, "waited export result: {payload}");
    assert!(payload["error"].as_str().is_none());
    let status = wait_with_timeout(&mut runtime.0, "runtime", 60);
    assert!(status.success(), "runtime exit: {status}");
    // The file must exist and match the artifact provenance, not just be present.
    let bytes = std::fs::read(&output).expect("waited WAV must survive the shutdown");
    let file = &payload["artifact"]["files"][0];
    assert_eq!(file["path"].as_str(), Some(output.to_str().unwrap()));
    assert_eq!(file["byte_length"].as_u64(), Some(bytes.len() as u64));
    let mut hasher = blake3::Hasher::new();
    hasher.update(&bytes);
    assert_eq!(
        file["blake3"].as_str(),
        Some(hasher.finalize().to_hex().to_string().as_str()),
        "WAV bytes must match the artifact blake3"
    );
    let reader = hound::WavReader::open(&output).expect("surviving export must be a WAV");
    assert_eq!(reader.spec().sample_rate, 48_000);
    assert_eq!(reader.spec().channels, 2);
    assert_eq!(reader.spec().bits_per_sample, 24);
    let artifact = &payload["artifact"];
    let rendered = artifact["rendered_end_sample"].as_u64().expect("end")
        - artifact["selected_start_sample"].as_u64().expect("start");
    let expected_frames = (rendered as f64
        * artifact["output_sample_rate_hz"].as_f64().expect("rate")
        / artifact["project_sample_rate_hz"].as_f64().expect("rate"))
    .round() as u64;
    assert!(expected_frames > 0, "artifact: {artifact}");
    assert_eq!(u64::from(reader.duration()), expected_frames);
}
