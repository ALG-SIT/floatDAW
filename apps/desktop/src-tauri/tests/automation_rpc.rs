//! Automation RPC server behaviour: transport robustness, input bounds, and shell parity.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use float_desktop::AudioMode;
use float_desktop::automation::{AutomationConfig, AutomationServer, SharedShellState, dispatch};
use float_desktop::boot::{
    BackupPolicy, BootOptions, NonInteractivePrompter, UncleanShutdownPolicy, boot_runtime,
};
use float_desktop::events::EventBroadcaster;
use serde_json::{Value, json};

// Each fixture owns an engine service, an audio host, and sockets; keep lifetimes disjoint.
static FIXTURE_LOCK: Mutex<()> = Mutex::new(());

struct Fixture {
    _guard: MutexGuard<'static, ()>,
    _temp: tempfile::TempDir,
    config_dir: std::path::PathBuf,
    events: EventBroadcaster,
    server: AutomationServer,
}

fn fixture_with(shared: Option<SharedShellState>) -> Fixture {
    let guard = FIXTURE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let temp = tempfile::tempdir().unwrap();
    let project_dir = temp.path().join("rpc.floatproj");
    let config_dir = temp.path().join("config");
    std::fs::create_dir_all(&config_dir).unwrap();
    let booted = boot_runtime(
        &BootOptions {
            project_dir: project_dir.clone(),
            force_new: true,
            app_version: "automation-rpc-test".to_owned(),
            config_dir: config_dir.clone(),
            audio: AudioMode::Null,
        },
        &NonInteractivePrompter {
            on_unclean: UncleanShutdownPolicy::Discard,
            on_backup: BackupPolicy::Abort,
        },
    )
    .unwrap();
    let events = EventBroadcaster::default();
    let server = AutomationServer::start(
        Arc::new(booted.runtime),
        events.clone(),
        AutomationConfig {
            dir: temp.path().join("automation"),
            http_port: None,
            project_dir,
            config_dir: config_dir.clone(),
            mirror_sink: None,
            shared,
        },
    )
    .unwrap();
    Fixture {
        _guard: guard,
        _temp: temp,
        config_dir,
        events,
        server,
    }
}

fn fixture() -> Fixture {
    fixture_with(None)
}

#[test]
fn wait_methods_with_huge_timeouts_do_not_panic() {
    let fixture = fixture();
    let ctx = fixture.server.context();
    // Deadline arithmetic used to be `Instant::now() + Duration::from_millis(timeout_ms)`,
    // which panics on overflow and killed the connection thread.
    let revision = dispatch(
        &ctx,
        "wait_revision",
        &json!({"min_revision": 0, "timeout_ms": u64::MAX}),
    )
    .unwrap();
    assert!(revision["revision"].is_u64());
    let transport = dispatch(
        &ctx,
        "wait_transport",
        &json!({"playing": false, "timeout_ms": u64::MAX}),
    )
    .unwrap();
    assert_eq!(transport["playing"], false);
}

#[test]
fn set_app_settings_keeps_recent_projects_and_plugin_preferences() {
    let fixture = fixture();
    let ctx = fixture.server.context();
    let settings_path = fixture.config_dir.join("settings.json");
    let mut stored = float_desktop::settings::AppSettings::default();
    stored
        .recent_projects
        .push(float_desktop::settings::RecentProject {
            path: Path::new("/projects/kept.floatproj").to_path_buf(),
            name: "kept".to_owned(),
            last_opened_unix: 1,
        });
    stored
        .plugins
        .disabled
        .push("clap:disabled.plugin".to_owned());
    float_desktop::settings::save_settings(&settings_path, &stored).unwrap();

    // A stale snapshot, read before the project was opened and the plug-in disabled.
    let mut stale = float_desktop::settings::AppSettings::default();
    stale.general.language = "ja".to_owned();
    dispatch(
        &ctx,
        "set_app_settings",
        &json!({"settings": stale, "apply_audio": false}),
    )
    .unwrap();

    let saved = float_desktop::settings::load_settings(&settings_path).unwrap();
    assert_eq!(saved.general.language, "ja");
    assert_eq!(saved.recent_projects, stored.recent_projects);
    assert_eq!(saved.plugins, stored.plugins);
}

#[test]
fn metronome_volume_is_bounded_before_it_reaches_the_audio_callback() {
    let fixture = fixture();
    let ctx = fixture.server.context();
    for volume in [1.0e30_f64, -1.0, 1.5] {
        let error = dispatch(
            &ctx,
            "set_metronome",
            &json!({"enabled": true, "volume": volume}),
        )
        .unwrap_err();
        assert!(
            error.message.contains("metronome volume"),
            "{volume}: {}",
            error.message
        );
    }
    dispatch(
        &ctx,
        "set_metronome",
        &json!({"enabled": true, "volume": 0.25}),
    )
    .unwrap();
    let state = dispatch(&ctx, "query_state", &json!({})).unwrap();
    assert_eq!(state["transport"]["metronome_volume"], 0.25);

    let mut settings = float_desktop::settings::AppSettings::default();
    settings.audio.metronome_volume = 40.0;
    let error = dispatch(
        &ctx,
        "set_app_settings",
        &json!({"settings": settings, "apply_audio": true}),
    )
    .unwrap_err();
    assert!(error.message.contains("metronome volume"));
    assert_eq!(
        dispatch(&ctx, "query_state", &json!({})).unwrap()["transport"]["metronome_volume"],
        0.25
    );
}

#[test]
fn rpc_shares_ai_requests_with_the_shell() {
    let shared = SharedShellState::default();
    let fixture = fixture_with(Some(shared.clone()));
    let ctx = fixture.server.context();
    // A request started from the webview must be cancellable through the RPC (and the shell's
    // exit path must cancel RPC-started requests), so both use one registry.
    let (_, token) = shared.ai_registry.register("shell-request".to_owned());
    dispatch(
        &ctx,
        "cancel_ai_request",
        &json!({"request_id": "shell-request"}),
    )
    .unwrap();
    assert!(token.is_cancelled());
}

#[cfg(unix)]
mod socket {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    fn connect(fixture: &Fixture) -> (UnixStream, BufReader<UnixStream>) {
        let stream = UnixStream::connect(&fixture.server.discovery().socket_path).unwrap();
        let reader = BufReader::new(stream.try_clone().unwrap());
        (stream, reader)
    }

    fn call(
        fixture: &Fixture,
        stream: &mut UnixStream,
        reader: &mut BufReader<UnixStream>,
        method: &str,
    ) -> Value {
        let request = json!({
            "id": method,
            "token": fixture.server.discovery().token,
            "method": method,
            "params": {},
        });
        writeln!(stream, "{request}").unwrap();
        loop {
            let mut line = String::new();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0, "connection closed");
            let response: Value = serde_json::from_str(&line).unwrap();
            if response.get("event").is_none() {
                return response;
            }
        }
    }

    #[test]
    fn idle_connection_survives_a_pause_between_requests() {
        let fixture = fixture();
        let (mut stream, mut reader) = connect(&fixture);
        assert_eq!(
            call(&fixture, &mut stream, &mut reader, "ping")["result"]["pong"],
            true
        );
        // `floatctl capture --seconds N` sleeps between capture_start and capture_stop on
        // one connection; the server used to close any connection idle for 10 s.
        std::thread::sleep(Duration::from_secs(11));
        let response = call(&fixture, &mut stream, &mut reader, "ping");
        assert_eq!(response["result"]["pong"], true, "{response}");
    }

    #[test]
    fn stalled_partial_request_is_still_rejected() {
        let fixture = fixture();
        let (mut stream, mut reader) = connect(&fixture);
        stream.write_all(b"{\"id\":1,").unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert!(line.contains("timed out"), "{line}");
    }

    #[test]
    fn overflowing_subscriber_is_disconnected_instead_of_silently_starved() {
        let fixture = fixture();
        let (mut stream, mut reader) = connect(&fixture);
        let subscribed = call(&fixture, &mut stream, &mut reader, "subscribe");
        assert_eq!(subscribed["result"]["subscribed"], true);
        // Without reading, overflow the socket buffer and the bounded subscriber queue.
        let payload = "x".repeat(4096);
        for index in 0..4_000 {
            float_desktop::events::EventSink::emit_json(
                &fixture.events,
                "float://event",
                json!({"index": index, "padding": payload}),
            );
        }
        assert_eq!(fixture.events.subscriber_count(), 0);
        // Drain what was delivered; the stream must then end rather than hang forever.
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let started = Instant::now();
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {}
                Err(error) => panic!(
                    "subscriber was dropped but the connection stayed open ({error}) after {:?}",
                    started.elapsed()
                ),
            }
        }
    }
}
