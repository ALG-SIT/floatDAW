//! Automation RPC `export_audio` waiting contract (#118).
//!
//! `export_audio` starts a background render and returns immediately; a runtime that shuts
//! down right after the response loses the file with exit 0 and no error. The opt-in
//! `wait` parameter holds the RPC response until the started job reaches its terminal
//! `float://export-progress` event, so a one-operation script (edit → save → export →
//! shutdown) can prove the file before the runtime exits. These tests exercise success,
//! cancellation, timeout, start failure, and the unchanged legacy fire-and-forget reply.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

fn headless_rpc(
    test: impl FnOnce(&float_desktop::DesktopFacade, &float_desktop::automation::AutomationContext),
) {
    use float_desktop::automation::{AutomationConfig, AutomationServer};
    use float_desktop::boot::{BootOptions, NonInteractivePrompter, boot_runtime};
    let directory = tempfile::tempdir().unwrap();
    // Export artifacts report canonical paths. Use the same spelling even when TMPDIR
    // is a symlink, so recv_until_done still matches this exact project and output.
    let project = directory
        .path()
        .canonicalize()
        .unwrap()
        .join("rpc.floatproj");
    let config_dir = directory.path().join("config");
    let booted = boot_runtime(
        &BootOptions {
            project_dir: project.clone(),
            force_new: true,
            app_version: "test".into(),
            config_dir: config_dir.clone(),
            work_root: directory.path().join("work"),
            audio: float_desktop::AudioMode::Null,
            plugin_catalog: None,
        },
        &NonInteractivePrompter::default(),
    )
    .unwrap();
    let runtime = std::sync::Arc::new(booted.runtime);
    let server = AutomationServer::start(
        runtime.clone(),
        Default::default(),
        AutomationConfig {
            dir: project.join(".floatdaw"),
            http_port: Some(0),
            project_dir: project,
            config_dir,
            mirror_sink: None,
            editor_windows: None,
        },
    )
    .unwrap();
    test(&booted.facade, &server.context());
    drop(server);
    runtime.shutdown().unwrap();
}

/// A MIDI track with the built-in synthesizer and one clip of `quarters` quarter notes.
fn synth_track_batch(quarters: u64) -> serde_json::Value {
    let track = uuid::Uuid::new_v4();
    let instance = uuid::Uuid::new_v4();
    let clip = uuid::Uuid::new_v4();
    let ticks_per_quarter: u64 = 768_000;
    let len = quarters * ticks_per_quarter;
    json!({"label": "export wait test", "commands": [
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

fn export_params(output: &std::path::Path, wait: Value) -> serde_json::Value {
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

/// Reads `receiver` until the terminal progress event of the job writing `output`.
fn recv_until_done(
    receiver: &std::sync::mpsc::Receiver<float_desktop::events::BroadcastEvent>,
    output: &std::path::Path,
) -> Value {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        assert!(
            Instant::now() < deadline,
            "export never reached a terminal event"
        );
        let event = receiver
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("event stream closed before the export finished");
        if event.event != "float://export-progress" {
            continue;
        }
        let payload = event.payload;
        let matches_output = payload["artifact"]["output_path"]
            .as_str()
            .is_some_and(|path| std::path::Path::new(path) == output);
        if !matches_output || payload["done"].as_bool() != Some(true) {
            continue;
        }
        assert!(
            payload["error"].as_str().is_none(),
            "unexpected export failure: {}",
            payload["error"]
        );
        return payload;
    }
}

/// BLAKE3 of the produced file must equal the hash recorded in the terminal payload.
fn assert_file_matches_artifact(payload: &Value) {
    let file = &payload["artifact"]["files"][0];
    let path = std::path::Path::new(file["path"].as_str().expect("file path"));
    let bytes = std::fs::read(path).expect("exported file must exist");
    assert_eq!(
        file["byte_length"].as_u64(),
        Some(bytes.len() as u64),
        "artifact byte length must match the file"
    );
    let mut hasher = blake3::Hasher::new();
    hasher.update(&bytes);
    assert_eq!(
        file["blake3"].as_str(),
        Some(hasher.finalize().to_hex().to_string().as_str()),
        "artifact blake3 must match the file"
    );
    let reader = hound::WavReader::open(path).expect("exported file must be a WAV");
    assert_eq!(reader.spec().sample_rate, 48_000);
    assert_eq!(reader.spec().channels, 2);
    assert_eq!(reader.spec().bits_per_sample, 24);
    let artifact = &payload["artifact"];
    let project_hz = artifact["project_sample_rate_hz"].as_f64().expect("rate");
    let output_hz = artifact["output_sample_rate_hz"].as_f64().expect("rate");
    let rendered = artifact["rendered_end_sample"].as_u64().expect("end")
        - artifact["selected_start_sample"].as_u64().expect("start");
    let expected_frames = (rendered as f64 * output_hz / project_hz).round() as u64;
    assert!(
        expected_frames > 0,
        "artifact must report rendered frames: {artifact}"
    );
    assert_eq!(
        u64::from(reader.duration()),
        expected_frames,
        "WAV frame count must match the artifact provenance"
    );
}

#[test]
fn export_wait_returns_a_verified_artifact_before_shutdown() {
    use float_desktop::automation::dispatch;
    headless_rpc(|facade, ctx| {
        dispatch(ctx, "apply_batch", &json!({"batch": synth_track_batch(5)})).unwrap();
        let output = facade.project_dir().join("waited.wav");
        let payload = dispatch(ctx, "export_audio", &export_params(&output, json!(true)))
            .expect("waited export must succeed");
        assert_eq!(payload["done"], true);
        assert!(payload["error"].as_str().is_none());
        assert!(
            payload["artifact"]["job_id"]
                .as_str()
                .is_some_and(|id| !id.is_empty())
        );
        assert_file_matches_artifact(&payload);
    });
}

#[test]
fn export_wait_surfaces_cancellation_as_an_error() {
    use float_desktop::automation::dispatch;
    headless_rpc(|facade, ctx| {
        dispatch(
            ctx,
            "apply_batch",
            &json!({"batch": synth_track_batch(240)}),
        )
        .unwrap();
        let output = facade.project_dir().join("cancelled.wav");
        let params = export_params(&output, json!(true));
        let (sender, done) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| {
                let _ = sender.send(dispatch(ctx, "export_audio", &params));
            });
            // The wait blocks only after the job started, so cancellation must land
            // while the render is active; retry until the engine accepts it.
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut cancelled = false;
            while Instant::now() < deadline {
                let accepted = dispatch(ctx, "cancel_export", &json!({}))
                    .ok()
                    .and_then(|result| result.as_bool());
                if accepted == Some(true) {
                    cancelled = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(cancelled, "cancel_export must reach the running export");
            let result = done
                .recv_timeout(Duration::from_secs(30))
                .expect("waited export must terminate");
            let error = result.expect_err("cancelled export must surface an error");
            assert_eq!(
                error.message, "audio export failed: audio export cancelled",
                "unexpected error: {error:?}"
            );
            assert!(!output.exists(), "cancelled export must not publish a file");
            waiter.join().unwrap();
        });
    });
}

#[test]
fn export_wait_timeout_is_reported_and_the_job_keeps_running() {
    use float_desktop::automation::dispatch;
    headless_rpc(|facade, ctx| {
        dispatch(
            ctx,
            "apply_batch",
            &json!({"batch": synth_track_batch(240)}),
        )
        .unwrap();
        let output = facade.project_dir().join("slow.wav");
        // Subscribe before the export starts so the terminal event cannot be missed.
        let receiver = ctx.subscribe();
        let mut params = export_params(&output, json!(true));
        params["timeout_ms"] = json!(1);
        let error = dispatch(ctx, "export_audio", &params)
            .expect_err("a 1 ms wait must time out before the render finishes");
        assert!(
            error.message.contains("did not finish within 1 ms"),
            "unexpected error: {error:?}"
        );
        // The timeout must not cancel the job: it still publishes the file.
        let payload = recv_until_done(&receiver, &output);
        assert_file_matches_artifact(&payload);
    });
}

#[test]
fn export_audio_without_wait_keeps_the_immediate_null_response() {
    use float_desktop::automation::dispatch;
    headless_rpc(|facade, ctx| {
        dispatch(ctx, "apply_batch", &json!({"batch": synth_track_batch(5)})).unwrap();
        let output = facade.project_dir().join("legacy.wav");
        let receiver = ctx.subscribe();
        let result = dispatch(ctx, "export_audio", &export_params(&output, json!(false)))
            .expect("legacy export start must succeed");
        assert_eq!(result, serde_json::Value::Null, "legacy reply stays null");
        // The fire-and-forget job still completes in the background.
        let payload = recv_until_done(&receiver, &output);
        assert_file_matches_artifact(&payload);
    });
}

#[test]
fn export_wait_rejects_timeout_ms_without_wait() {
    use float_desktop::automation::dispatch;
    headless_rpc(|facade, ctx| {
        let mut params = export_params(&facade.project_dir().join("unused.wav"), json!(false));
        params["timeout_ms"] = json!(100);
        let error =
            dispatch(ctx, "export_audio", &params).expect_err("timeout_ms must require wait");
        assert_eq!(error.message, "\"timeout_ms\" requires \"wait\": true");
    });
}

#[test]
fn export_wait_surfaces_start_failures_without_hanging() {
    use float_desktop::automation::dispatch;
    headless_rpc(|facade, ctx| {
        let missing_parent = facade.project_dir().join("missing-parent").join("x.wav");
        let started = Instant::now();
        let error = dispatch(
            ctx,
            "export_audio",
            &export_params(&missing_parent, json!(true)),
        )
        .expect_err("export into a missing directory must fail");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "start failures must not wait for events"
        );
        assert!(!missing_parent.exists());
        assert!(
            error.message.contains("missing-parent") || error.message.contains("export"),
            "unexpected error: {error:?}"
        );
    });
}
