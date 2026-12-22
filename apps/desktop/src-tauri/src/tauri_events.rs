//! Application-wide event delivery for the Tauri shell.

use crate::events::EventSink;

/// Adapts a desktop app handle to a backend JSON event sink.
pub struct TauriSink<R: tauri::Runtime>(pub tauri::AppHandle<R>);

impl<R: tauri::Runtime> Clone for TauriSink<R> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<R: tauri::Runtime> EventSink for TauriSink<R> {
    fn emit_json(&self, name: &str, payload: serde_json::Value) {
        let _ = tauri::Emitter::emit(&self.0, name, payload);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::{AutomationConfig, AutomationServer, dispatch};
    use crate::events::{BroadcastEvent, EventBroadcaster};
    use serde_json::{Value, json};
    use std::sync::{Arc, mpsc};
    use std::time::{Duration, Instant};
    use tauri::Listener;

    #[test]
    fn import_progress_is_mirrored_between_tauri_and_rpc() {
        let directory = tempfile::tempdir().unwrap();
        let booted = crate::facade::transport_lifecycle_tests::boot(&directory);
        let runtime = Arc::new(booted.runtime);
        let facade = booted.facade;
        let wav = directory.path().join("import.wav");
        let mut writer = hound::WavWriter::create(
            &wav,
            hound::WavSpec {
                channels: 1,
                sample_rate: 44_100,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for _ in 0..4410 {
            writer.write_sample(100_i16).unwrap();
        }
        writer.finalize().unwrap();

        let app = tauri::test::mock_app();
        let sink = TauriSink(app.handle().clone());
        let (gui_tx, gui_rx) = mpsc::channel::<Value>();
        app.listen("float://import-progress", move |event| {
            gui_tx
                .send(serde_json::from_str(event.payload()).unwrap())
                .unwrap();
        });
        let events = EventBroadcaster::default();
        runtime.set_mirror_sink(Arc::new(events.clone()));
        let server = AutomationServer::start(
            Arc::clone(&runtime),
            events,
            AutomationConfig {
                dir: directory.path().join("automation"),
                http_port: Some(0),
                project_dir: facade.project_dir().to_path_buf(),
                config_dir: directory.path().join("config"),
                mirror_sink: None,
                editor_windows: None,
            }
            .with_mirror_sink(Arc::new(sink.clone())),
        )
        .unwrap();
        let context = server.context();
        let rpc_rx = context.subscribe();

        facade
            .import_media_at(
                runtime.sink_with(sink),
                &wav,
                None,
                0,
                "gui".into(),
                None,
                None,
            )
            .unwrap();
        assert_matching_progress(&rpc_rx, &gui_rx, "gui");

        assert_eq!(
            dispatch(
                &context,
                "import_media_new_track",
                &json!({"path": wav, "start_sample": 0, "job_id": "rpc"}),
            )
            .unwrap(),
            "rpc"
        );
        assert_matching_progress(&rpc_rx, &gui_rx, "rpc");
        facade.shutdown_imports();
        assert_eq!(rpc_rx.try_iter().count(), 0);
        assert_eq!(gui_rx.try_iter().count(), 0);
        drop(server);
        runtime.shutdown().unwrap();
    }

    fn assert_matching_progress(
        rpc: &mpsc::Receiver<BroadcastEvent>,
        gui: &mpsc::Receiver<Value>,
        job: &str,
    ) {
        let deadline = Instant::now() + Duration::from_secs(30);
        let remaining = || deadline.saturating_duration_since(Instant::now());
        let mut stages = Vec::new();
        loop {
            let rpc_event = rpc.recv_timeout(remaining()).unwrap();
            let gui_payload = gui.recv_timeout(remaining()).unwrap();
            assert_eq!(rpc_event.event, "float://import-progress");
            assert_eq!(rpc_event.payload, gui_payload);
            assert_eq!(gui_payload["job_id"], job);
            let stage = gui_payload["stage"].as_str().unwrap();
            assert!(!matches!(stage, "failed" | "cancelled"), "{gui_payload}");
            stages.push(stage.to_owned());
            if stage == "done" {
                assert_eq!(gui_payload["progress"], 1.0);
                assert!(gui_payload["completion"]["after_revision"].is_u64());
                break;
            }
        }
        let milestones: Vec<_> = stages
            .iter()
            .map(String::as_str)
            .filter(|stage| matches!(*stage, "validate" | "publish" | "done"))
            .collect();
        assert_eq!(milestones, ["validate", "publish", "done"]);
    }
}
