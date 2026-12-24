//! Keeps the trusted UI invocation surface and Automation RPC surface aligned.

use std::collections::BTreeSet;

struct MutatingAgentSpy(std::sync::atomic::AtomicUsize);

impl float_tools::SharedAgentAdapter for MutatingAgentSpy {
    fn descriptions(&self) -> Vec<float_tools::AgentToolDescription> {
        [
            "load_instrument_sample",
            "load_factory_instrument",
            "arm_recording",
            "start_recording",
            "stop_recording",
            "set_metronome",
            "reinstantiate_plugins",
        ]
        .into_iter()
        .map(|method| float_tools::AgentToolDescription {
            method: method.to_owned(),
            description: "Test mutation gate".into(),
            parameters: serde_json::json!({"type":"object"}),
        })
        .collect()
    }

    fn call(
        &self,
        _method: &str,
        _params: serde_json::Value,
    ) -> float_tools::ToolResult<serde_json::Value> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(serde_json::Value::Null)
    }
}

fn headless_rpc(
    test: impl FnOnce(&float_desktop::DesktopFacade, &float_desktop::automation::AutomationContext),
) {
    headless_rpc_with_config(|facade, context, _config_dir| test(facade, context));
}

fn headless_rpc_with_config(
    test: impl FnOnce(
        &float_desktop::DesktopFacade,
        &float_desktop::automation::AutomationContext,
        &std::path::Path,
    ),
) {
    with_server(|facade, server, config| test(facade, &server.context(), config));
}

#[test]
fn plugin_editor_windows_require_shell_before_parsing_params() {
    use float_desktop::automation::dispatch;
    use serde_json::json;

    headless_rpc(|_, ctx| {
        for method in ["open_plugin_editor", "close_plugin_editor"] {
            let error = dispatch(ctx, method, &json!({})).unwrap_err();
            assert_eq!(
                error.message, "plugin editor windows require the desktop shell",
                "{method}"
            );
        }
    });
}

#[derive(Default)]
struct RecordingEditorWindows {
    calls: std::sync::Mutex<Vec<(&'static str, float_core::InstanceId)>>,
    fail: bool,
}

impl float_desktop::automation::EditorWindows for RecordingEditorWindows {
    fn open(
        &self,
        _facade: &float_desktop::DesktopFacade,
        instance: float_core::InstanceId,
    ) -> Result<serde_json::Value, String> {
        self.calls.lock().unwrap().push(("open", instance));
        if self.fail {
            Err("editor open failed".into())
        } else {
            Ok(editor_open_response())
        }
    }

    fn close(&self, instance: float_core::InstanceId) -> Result<(), String> {
        self.calls.lock().unwrap().push(("close", instance));
        if self.fail {
            Err("editor close failed".into())
        } else {
            Ok(())
        }
    }
}

fn editor_open_response() -> serde_json::Value {
    serde_json::json!({"kind": "recording", "window_label": null, "extra": [1, "kept"]})
}

#[test]
fn plugin_editor_windows_dispatch_preserves_ids_and_results() {
    use float_desktop::automation::dispatch;
    use serde_json::{Value, json};
    use std::sync::Arc;

    let windows = Arc::new(RecordingEditorWindows::default());
    let open_id = float_core::InstanceId::from_uuid(uuid::Uuid::new_v4());
    let close_id = float_core::InstanceId::from_uuid(uuid::Uuid::new_v4());
    with_server_and_editor_windows(Some(0), Some(windows.clone()), |_, server, _| {
        let ctx = server.context();
        let opened = dispatch(&ctx, "open_plugin_editor", &json!({"instance_id": open_id}));
        assert_eq!(opened.unwrap(), editor_open_response());
        let closed = dispatch(
            &ctx,
            "close_plugin_editor",
            &json!({"instance_id": close_id}),
        );
        assert_eq!(closed.unwrap(), Value::Null);
    });
    assert_eq!(
        *windows.calls.lock().unwrap(),
        [("open", open_id), ("close", close_id)]
    );
}

#[test]
fn plugin_editor_windows_dispatch_preserves_errors() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    use std::sync::Arc;

    let windows = Arc::new(RecordingEditorWindows {
        fail: true,
        ..Default::default()
    });
    let instance = float_core::InstanceId::from_uuid(uuid::Uuid::new_v4());
    with_server_and_editor_windows(Some(0), Some(windows.clone()), |_, server, _| {
        let ctx = server.context();
        let params = json!({"instance_id": instance});
        let open = dispatch(&ctx, "open_plugin_editor", &params).unwrap_err();
        let close = dispatch(&ctx, "close_plugin_editor", &params).unwrap_err();
        assert_eq!(open.message, "editor open failed");
        assert_eq!(close.message, "editor close failed");
    });
    assert_eq!(
        *windows.calls.lock().unwrap(),
        [("open", instance), ("close", instance)]
    );
}

#[test]
fn plugin_editor_windows_dispatch_does_not_call_windows_without_id() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    use std::sync::Arc;

    let windows = Arc::new(RecordingEditorWindows::default());
    with_server_and_editor_windows(Some(0), Some(windows.clone()), |_, server, _| {
        let ctx = server.context();
        for method in ["open_plugin_editor", "close_plugin_editor"] {
            let error = dispatch(&ctx, method, &json!({})).unwrap_err();
            assert_eq!(error.message, "missing param \"instance_id\"", "{method}");
        }
    });
    assert!(windows.calls.lock().unwrap().is_empty());
}

#[test]
fn automation_does_not_reference_desktop_windows_directly() {
    let source = include_str!("../../../../crates/float-runtime/src/automation.rs");
    let references: Vec<_> = source
        .lines()
        .enumerate()
        .filter(|(_, line)| line.contains("tauri::") || line.contains("crate::plugin_editors::"))
        .map(|(index, line)| format!("{}: {}", index + 1, line.trim()))
        .collect();
    assert!(
        references.is_empty(),
        "automation.rs directly references the desktop shell:\n{}",
        references.join("\n")
    );
}

#[cfg(unix)]
#[test]
fn http_fallback_floatctl_invokes_with_empty_socket_path() {
    with_server(|_, server, dir| {
        let mut info = server.discovery().clone();
        info.socket_path.clear();
        let path = dir.join("http.json");
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(&path, serde_json::to_vec(&info).unwrap()).unwrap();
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_floatctl"))
            .arg("--discovery")
            .arg(path)
            .arg("ping")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let reply: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(reply["pong"], true);
    });
}

/// The loopback HTTP shim is the only access control when Unix sockets are denied, so both
/// routes must refuse a request without the per-launch token before doing any work.
#[test]
fn http_routes_require_the_launch_token() {
    with_server(|_, server, _| {
        let info = server.discovery();
        let base = info.http_url.clone().expect("HTTP shim is enabled");
        assert!(base.starts_with("http://127.0.0.1:"), "{base}");
        let token = info.token.clone();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let client = reqwest::Client::builder().no_proxy().build().unwrap();
            let denied = [
                None,
                Some("Bearer wrong".to_owned()),
                // The raw token without the scheme is not accepted either.
                Some(token.clone()),
                Some(format!("Bearer {token}x")),
            ];
            for header in &denied {
                let mut invoke = client
                    .post(format!("{base}/invoke/ping"))
                    .json(&serde_json::json!({}));
                let mut events = client.get(format!("{base}/events"));
                if let Some(value) = header {
                    invoke = invoke.header("authorization", value);
                    events = events.header("authorization", value);
                }
                let invoke = invoke.send().await.unwrap();
                assert_eq!(invoke.status(), 401, "invoke with {header:?}");
                let body: serde_json::Value = invoke.json().await.unwrap();
                assert!(body.get("result").is_none(), "{body}");
                assert_eq!(
                    events.send().await.unwrap().status(),
                    401,
                    "events with {header:?}"
                );
            }
            let invoke = client
                .post(format!("{base}/invoke/ping"))
                .bearer_auth(&token)
                .json(&serde_json::json!({}))
                .send()
                .await
                .unwrap();
            assert_eq!(invoke.status(), 200);
            let body: serde_json::Value = invoke.json().await.unwrap();
            assert_eq!(body["result"]["pong"], true, "{body}");
            let events = client
                .get(format!("{base}/events"))
                .bearer_auth(&token)
                .send()
                .await
                .unwrap();
            assert_eq!(events.status(), 200);
        });
    });
}

/// Where Unix sockets work, no TCP listener opens unless a port was requested.
#[cfg(unix)]
#[test]
fn http_stays_closed_without_a_port_when_the_unix_socket_binds() {
    with_server_on(None, |_, server, _| {
        let info = server.discovery();
        assert!(!info.socket_path.as_os_str().is_empty());
        assert_eq!(info.http_url, None);
    });
}

fn with_server(
    test: impl FnOnce(
        &float_desktop::DesktopFacade,
        &float_desktop::automation::AutomationServer,
        &std::path::Path,
    ),
) {
    with_server_on(Some(0), test);
}

fn with_server_on(
    http_port: Option<u16>,
    test: impl FnOnce(
        &float_desktop::DesktopFacade,
        &float_desktop::automation::AutomationServer,
        &std::path::Path,
    ),
) {
    with_server_and_editor_windows(http_port, None, test);
}

fn with_server_and_editor_windows(
    http_port: Option<u16>,
    editor_windows: Option<std::sync::Arc<dyn float_desktop::automation::EditorWindows>>,
    test: impl FnOnce(
        &float_desktop::DesktopFacade,
        &float_desktop::automation::AutomationServer,
        &std::path::Path,
    ),
) {
    use float_desktop::automation::{AutomationConfig, AutomationServer};
    use float_desktop::boot::{BootOptions, NonInteractivePrompter, boot_runtime};
    let directory = tempfile::tempdir().unwrap();
    let project = directory.path().join("rpc.floatproj");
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
            http_port,
            project_dir: project,
            config_dir: config_dir.clone(),
            mirror_sink: None,
            editor_windows,
        },
    )
    .unwrap();
    test(&booted.facade, &server, &config_dir);
    drop(server);
    runtime.shutdown().unwrap();
}

#[test]
fn shared_rpc_preserves_storage_template_and_preview_results() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    headless_rpc(|facade, ctx| {
        let storage = dispatch(ctx, "get_project_storage", &json!({})).unwrap();
        assert_eq!(
            storage,
            json!({"form":"directory", "path":facade.document_path()})
        );
        let template = dispatch(ctx, "save_project_template", &json!({"name":"Snapshot"})).unwrap();
        assert_eq!(template["name"], "Snapshot");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.wav");
        std::fs::write(&path, b"RIFF").unwrap();
        assert_eq!(
            dispatch(ctx, "read_audio_preview", &json!({"path":path})).unwrap(),
            json!(b"RIFF")
        );
    });
}

#[test]
fn automated_refine_rejects_empty_feedback_before_contacting_provider() {
    let params = serde_json::json!({"parent_draft_id": uuid::Uuid::nil(), "routing":"adjust", "feedback":" "});
    headless_rpc(|_, ctx| {
        let error =
            float_desktop::automation::dispatch(ctx, "refine_ai_draft", &params).unwrap_err();
        assert_eq!(error.message, "Refine feedback must not be empty");
    });
}

#[test]
fn automated_chat_validates_cloud_models_without_saved_consent() {
    use float_desktop::automation::dispatch;
    use serde_json::json;

    headless_rpc(|_, ctx| {
        for provider in ["gemini", "chatgpt_plan"] {
            // An empty model makes the check deterministic without sending anything.
            let params = json!({"provider": provider, "model": ""});
            let error = dispatch(ctx, "chat_ai", &params).unwrap_err();
            assert_eq!(error.message, "Model ID must be provided", "{provider}");
        }
    });
}

fn headless_single_file_rpc(
    test: impl FnOnce(&float_desktop::DesktopFacade, &float_desktop::automation::AutomationContext),
) {
    headless_single_file_rpc_with_master(true, test);
}

fn headless_single_file_rpc_with_master(
    include_master: bool,
    test: impl FnOnce(&float_desktop::DesktopFacade, &float_desktop::automation::AutomationContext),
) {
    use float_desktop::automation::{AutomationConfig, AutomationServer};
    use float_desktop::boot::{BootOptions, NonInteractivePrompter, boot_runtime};
    let directory = tempfile::tempdir().unwrap();
    let document = directory.path().join("single.floatproj");
    let work_root = directory.path().join("seed-work");
    let work_dir =
        float_persist::container::create_container_work_dir(&document, &work_root).unwrap();
    let meta = float_core::ProjectMeta::new(
        1,
        float_core::ProjectId::from_uuid(uuid::Uuid::new_v4()),
        48_000,
        float_core::TempoMap::constant(48_000, 120.0).unwrap(),
        float_core::TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    // Match a normal Music project's persisted initial state. An empty legacy
    // container is initialized on load and is deliberately dirty until saved.
    let (tracks, mixer) = if include_master {
        let master = float_core::TrackId::from_uuid(uuid::Uuid::new_v4());
        (
            vec![float_core::Track::new(
                master,
                float_core::TrackKind::Master,
                "Master",
            )],
            float_core::MixerState::new(Some(master)),
        )
    } else {
        (Vec::new(), float_core::MixerState::default())
    };
    let project = float_core::Project::new(meta, tracks, mixer, Vec::new()).unwrap();
    float_persist::save_project(
        &work_dir,
        &project,
        float_core::ProjectRevision::new(0),
        "test",
    )
    .unwrap();
    let session_id = uuid::Uuid::new_v4();
    let mut sessions = serde_json::Map::new();
    sessions.insert(
        session_id.to_string(),
        serde_json::json!({
            "session_id": session_id,
            "revision": 0,
            "goal": "Loaded production session",
            "constraints": [],
            "plan": [],
            "skill_versions": {},
            "records": [],
            "created_at_ms": 1,
            "updated_at_ms": 1
        }),
    );
    std::fs::write(
        work_dir.join("production-state.json"),
        serde_json::to_vec(&serde_json::json!({"sessions":sessions,"branches":{}})).unwrap(),
    )
    .unwrap();
    float_persist::container::pack_container(&work_dir, &document).unwrap();

    let booted = boot_runtime(
        &BootOptions {
            project_dir: document.clone(),
            force_new: false,
            app_version: "test".into(),
            config_dir: directory.path().join("config"),
            work_root: directory.path().join("runtime-work"),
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
            dir: booted.facade.project_dir().join(".floatdaw"),
            http_port: Some(0),
            project_dir: booted.facade.project_dir().to_path_buf(),
            config_dir: directory.path().join("config"),
            mirror_sink: None,
            editor_windows: None,
        },
    )
    .unwrap();
    test(&booted.facade, &server.context());
    drop(server);
    runtime.shutdown().unwrap();
}

#[test]
fn arm_recording_accepts_stereo_and_defaults_to_mono() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    headless_rpc(|_, ctx| {
        let arm = |args| dispatch(ctx, "arm_recording", &args);
        let stereo = arm(json!({"count_in_bars": 0, "capture_channels": 2})).unwrap();
        assert_eq!(stereo["capture_channels"], 2);
        assert!(arm(json!({"count_in_bars": 0, "capture_channels": 3})).is_err());
        let mono = arm(json!({"count_in_bars": 0})).unwrap();
        assert_eq!(mono["capture_channels"], 1);
    });
}

#[test]
fn headless_command_schema_is_discoverable_without_a_source_checkout() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    headless_rpc(|_, ctx| {
        let description = dispatch(ctx, "describe", &json!({})).unwrap();
        assert_eq!(description["command_schema_method"], "get_command_schema");
        assert!(
            description["command_capabilities"]
                .as_array()
                .unwrap()
                .len()
                > 10
        );
        let result = dispatch(ctx, "get_command_schema", &json!({"kind":"add_clip"})).unwrap();
        let schema = &result["schema"];
        assert_eq!(schema["oneOf"].as_array().unwrap().len(), 1);
        assert_eq!(
            schema["oneOf"][0]["properties"]["kind"]["const"],
            "add_clip"
        );
        assert!(
            schema["$defs"]
                .as_object()
                .unwrap()
                .contains_key("MidiClipContent")
        );
        assert!(dispatch(ctx, "get_command_schema", &json!({"kind":"not_a_command"})).is_err());
        assert!(dispatch(ctx, "get_command_schema", &json!({})).is_err());
    });
}

#[test]
fn returning_to_startup_hub_is_registered_but_rejected_in_automation() {
    use float_desktop::automation::{METHODS, dispatch};
    use serde_json::json;

    assert!(METHODS.contains(&"return_to_startup_hub"));
    headless_rpc(|_, ctx| {
        let error = dispatch(ctx, "return_to_startup_hub", &json!({})).unwrap_err();
        assert!(error.message.contains("non-interactive mode"));
    });
}

#[test]
fn musical_typing_is_registered_but_rejected_in_automation() {
    use float_desktop::automation::{METHODS, dispatch};
    use serde_json::json;

    for method in [
        "open_musical_typing",
        "close_musical_typing",
        "musical_typing_input",
        "musical_typing_state",
    ] {
        assert!(METHODS.contains(&method), "{method} missing from METHODS");
        headless_rpc(|_, ctx| {
            let error = dispatch(ctx, method, &json!({})).unwrap_err();
            assert!(
                error.message.contains("inject_midi"),
                "{method}: {}",
                error.message
            );
        });
    }
}

#[test]
fn shutdown_reports_clean_and_discarded_state_without_paths_or_final_save() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    for dirty in [false, true] {
        headless_rpc(|facade, ctx| {
            if dirty {
                facade
                    .apply_batch(float_core::Batch::new(
                        "Edit",
                        vec![float_core::Command::AddTrack(float_core::AddTrack {
                            id: float_core::TrackId::from_uuid(uuid::Uuid::new_v4()),
                            kind: float_core::TrackKind::Midi,
                            name: "Unsaved".into(),
                        })],
                    ))
                    .unwrap();
                facade.autosave(1).unwrap();
            }
            let manifest = std::fs::read(facade.project_dir().join("project.json")).unwrap();
            let described = dispatch(ctx, "describe", &json!({})).unwrap();
            assert!(
                described["result_fields"]["shutdown"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("unsaved_changes_discarded"))
            );
            let before = float_persist::list_autosaves(facade.project_dir());
            let response = dispatch(ctx, "shutdown", &json!({})).unwrap();
            assert_eq!(
                response,
                json!({ "shutting_down": true,
                "unsaved_changes_discarded": dirty, "recovery_location_kind": "project_autosave",
                "autosave_available": dirty })
            );
            assert!(ctx.shutdown_requested());
            assert_eq!(
                std::fs::read(facade.project_dir().join("project.json")).unwrap(),
                manifest
            );
            assert_eq!(float_persist::list_autosaves(facade.project_dir()), before);
        });
    }
}

#[test]
fn sdk_instrument_rpc_rejects_second_instrument_but_allows_effect_and_product_name() {
    use float_desktop::automation::dispatch;
    use float_plugin::PluginBackend;
    use serde_json::json;
    let Some(bundle) = std::env::var_os("FLOAT_VST3_SYNTH_BUNDLE").map(std::path::PathBuf::from)
    else {
        assert!(
            std::env::var_os("FLOAT_REQUIRE_VST3_SDK").is_none(),
            "SDK synth bundle required"
        );
        return;
    };
    let descriptors = float_plugin::Vst3Backend.scan(&[bundle]);
    let synth = descriptors
        .iter()
        .find(|entry| entry.capability == float_plugin::PluginCapability::Instrument)
        .expect("SDK synth scanned");
    let effect_bundle = std::env::var_os("FLOAT_VST3_AGAIN_BUNDLE").unwrap();
    let effects = float_plugin::Vst3Backend.scan(&[effect_bundle.into()]);
    let effect = effects.first().unwrap();
    let native = format!("vst3:{}", synth.plugin_id.id);
    let fx = format!("vst3:{}", effect.plugin_id.id);
    headless_rpc(|facade, ctx| {
        let track = uuid::Uuid::new_v4();
        let instance = uuid::Uuid::new_v4();
        dispatch(ctx, "apply_batch", &json!({"batch":{"label":"Setup","commands":[
            {"kind":"add_track","payload":{"id":track,"kind":"midi","name":"SDK"}},
            {"kind":"insert_effect","payload":{"track":track,"instance":instance,"plugin_id":"builtin:float.synth","at":0}}
        ]}})).unwrap();
        let before = facade.query_state().unwrap();
        let rejected = dispatch(
            ctx,
            "apply_batch",
            &json!({"batch":{"label":"Reject","commands":[
                {"kind":"add_track","payload":{"id":uuid::Uuid::new_v4(),"kind":"audio","name":"Must roll back"}},
                {"kind":"insert_effect","payload":{"track":track,"instance":uuid::Uuid::new_v4(),"plugin_id":native,"at":1}}
            ]}}),
        );
        assert!(
            rejected
                .unwrap_err()
                .message
                .contains("cannot contain multiple instruments")
        );
        let after = facade.query_state().unwrap();
        assert_eq!(after.revision, before.revision);
        assert_eq!(after.tracks.len(), before.tracks.len());
        let unresolved = dispatch(ctx, "apply_batch", &json!({"batch":{"label":"Missing role","commands":[
            {"kind":"insert_effect","payload":{"track":track,"instance":uuid::Uuid::new_v4(),"plugin_id":"vst3:float.not-installed-role-probe","at":1}}
        ]}})).unwrap_err();
        // Music compiles the candidate before the unresolved-role CommandBus
        // check. Missing processors fail closed at exact-instance admission.
        assert_eq!(
            unresolved.message,
            "strict supported profile rejects compiled processor instance: the strict profile requires every persisted processor to have an exact compiled instance"
        );
        assert!(unresolved.tool_error.is_none());
        let unchanged = facade.query_state().unwrap();
        assert_eq!(unchanged.revision, before.revision);
        assert_eq!(unchanged.tracks, before.tracks);
        assert_eq!(unchanged.history, before.history);
        dispatch(ctx, "apply_batch", &json!({"batch":{"label":"Effect","commands":[
            {"kind":"insert_effect","payload":{"track":track,"instance":uuid::Uuid::new_v4(),"plugin_id":fx,"at":1}}
        ]}})).unwrap();
        let second_track = uuid::Uuid::new_v4();
        let native_instance = uuid::Uuid::new_v4();
        dispatch(ctx, "apply_batch", &json!({"batch":{"label":"Native alone","commands":[
            {"kind":"add_track","payload":{"id":second_track,"kind":"midi","name":"Native"}},
            {"kind":"insert_effect","payload":{"track":second_track,"instance":native_instance,"plugin_id":native,"at":0}}
        ]}})).unwrap();
        let editor = dispatch(
            ctx,
            "get_plugin_editor_state",
            &json!({"instance_id":native_instance}),
        )
        .unwrap();
        assert_eq!(editor["name"], synth.name);
        assert!(!editor["name"].as_str().unwrap().contains(['/', '\\']));
        for method in ["undo", "redo"] {
            let revision = facade.revision().unwrap();
            dispatch(
                ctx,
                method,
                &json!({"approve":true,"base_revision":revision}),
            )
            .unwrap();
        }
        let rejected = dispatch(
            ctx,
            "apply_batch",
            &json!({"batch":{"label":"Reverse order","commands":[
                {"kind":"insert_effect","payload":{"track":second_track,"instance":uuid::Uuid::new_v4(),"plugin_id":"builtin:float.drums","at":1}}
            ]}}),
        );
        assert!(rejected.is_err());
    });

    // An old manifest with an unresolved external instrument remains loadable.
    let directory = tempfile::tempdir().unwrap();
    let project_dir = directory.path().join("legacy.floatproj");
    let meta = float_core::ProjectMeta::new(
        1,
        float_core::ProjectId::from_uuid(uuid::Uuid::new_v4()),
        48_000,
        float_core::TempoMap::constant(48_000, 120.0).unwrap(),
        float_core::TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let project =
        float_core::Project::new(meta, Vec::new(), Default::default(), Vec::new()).unwrap();
    let mut bus = float_core::CommandBus::new(project);
    // Reproduce the old host's effect classification in the legacy fixture.
    bus.register_effects([float_core::PluginId {
        backend: float_core::PluginBackendKind::Vst3,
        id: synth.plugin_id.id.clone(),
    }]);
    let track = float_core::TrackId::from_uuid(uuid::Uuid::new_v4());
    bus.apply_batch(
        float_core::Batch::new(
            "Legacy",
            vec![
                float_core::Command::AddTrack(float_core::AddTrack {
                    id: track,
                    kind: float_core::TrackKind::Midi,
                    name: "Legacy".into(),
                }),
                float_core::Command::ReplacePluginChain(float_core::ReplacePluginChain {
                    track,
                    plugin_ids: vec!["builtin:float.synth".into(), native.clone()],
                }),
            ],
        ),
        float_core::ApplyContext::execute(
            float_core::Actor::User,
            float_core::Timestamp::new(1),
            float_core::CommandPolicy::for_level(
                float_core::PermissionLevel::ExecuteDestructiveRequiresConfirm,
                64,
            ),
        )
        .with_confirmation(true),
    )
    .unwrap();
    float_persist::save_project(&project_dir, bus.project(), bus.revision(), "test").unwrap();
    let booted = float_desktop::boot::boot_runtime(
        &float_desktop::boot::BootOptions {
            project_dir,
            force_new: false,
            app_version: "test".into(),
            config_dir: directory.path().join("config"),
            work_root: directory.path().join("work"),
            audio: float_desktop::AudioMode::Null,
            plugin_catalog: None,
        },
        &float_desktop::boot::NonInteractivePrompter::default(),
    )
    .unwrap();
    let state = booted.facade.query_state().unwrap();
    assert!(state.load_notice.unwrap().contains("multiple instruments"));
    booted
        .facade
        .apply_batch(float_core::Batch::new(
            "Repair",
            vec![float_core::Command::ReplacePluginChain(
                float_core::ReplacePluginChain {
                    track,
                    plugin_ids: vec![native],
                },
            )],
        ))
        .unwrap();
    assert!(booted.facade.query_state().unwrap().load_notice.is_none());
    booted.runtime.shutdown().unwrap();
}

#[test]
fn audio_runtime_metrics_rpc_has_the_same_engine_payload_as_diagnostics() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    headless_rpc(|_, ctx| {
        let reading = dispatch(ctx, "get_audio_runtime_metrics", &json!({})).unwrap();
        let diagnostics = dispatch(ctx, "runtime_metrics", &json!({})).unwrap();
        let reading: float_engine::RuntimeMetrics = serde_json::from_value(reading).unwrap();
        let engine: float_engine::RuntimeMetrics =
            serde_json::from_value(diagnostics["engine"].clone()).unwrap();
        // Timing values can change between reads; the meaning must agree.
        assert_eq!(reading.callback_timing_kind, engine.callback_timing_kind);
    });
}

#[test]
fn detached_settings_roundtrip_through_partner_with_scope_and_revision_checks() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    headless_rpc(|facade, ctx| {
        let track = uuid::Uuid::new_v4();
        let instance = uuid::Uuid::new_v4();
        dispatch(ctx, "apply_batch", &json!({"batch":{"label":"Keys","commands":[
            {"kind":"add_track","payload":{"id":track,"kind":"midi","name":"Keys"}},
            {"kind":"insert_effect","payload":{"track":track,"instance":instance,"plugin_id":"builtin:float.synth","at":0}}
        ]}})).unwrap();
        let state = || {
            dispatch(
                ctx,
                "get_plugin_editor_state",
                &json!({"instance_id":instance}),
            )
            .unwrap()
        };
        let original = state();
        let setting = |request: serde_json::Value| {
            dispatch(
                ctx,
                "plugin_editor_setting",
                &json!({"instance_id":instance,"base_revision":original["revision"],"request":request}),
            )
        };
        let save = json!({"action":"save","name":"Keys","partner":true});
        let first = setting(save.clone()).unwrap();
        assert!(setting(save).is_err());
        assert!(
            setting(json!({"action":"save","name":"Keys","partner":true,"replace":"lead"}))
                .is_err()
        );
        let shared = setting(
            json!({"action":"save","name":"Keys","partner":true,"replace":first["preset_id"]}),
        )
        .unwrap();
        let private = setting(json!({"action":"save","name":"Private","partner":false})).unwrap();
        assert_eq!(
            setting(json!({"action":"list","offset":0})).unwrap()["presets"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        let listed = facade
            .agent_call(
                "list_plugin_presets".into(),
                json!({"plugin":"builtin:float.synth"}),
            )
            .unwrap();
        assert_eq!(listed["total"], 1);
        assert_eq!(listed["presets"][0]["preset_id"], shared["preset_id"]);
        let changed=dispatch(ctx,"set_plugin_editor_parameter",&json!({"instance_id":instance,"base_revision":original["revision"],"param_id":"attack_ms","value":321.0})).unwrap();
        assert_ne!(changed["parameters"], original["parameters"]);
        assert!(setting(json!({"action":"save","name":"Stale","partner":true})).is_err());
        let recall = |row: &serde_json::Value| {
            facade.agent_call("load_plugin_preset".into(),json!({"instance_id":instance,"preset_id":row["preset_id"],"expected_revision":changed["revision"]}))
        };
        assert!(recall(&private).is_err());
        recall(&shared).unwrap();
        assert_eq!(state()["parameters"], original["parameters"]);
        dispatch(ctx, "undo", &json!({"approve":false})).unwrap();
        assert_eq!(state()["parameters"], changed["parameters"]);
    });
}

#[test]
fn detached_builtin_power_uses_history_and_rejects_stale_revisions() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    headless_rpc(|_, ctx| {
        let track = uuid::Uuid::new_v4();
        let instance = uuid::Uuid::new_v4();
        dispatch(ctx, "apply_batch", &json!({"batch":{"label":"Keys","commands":[
            {"kind":"add_track","payload":{"id":track,"kind":"midi","name":"Keys"}},
            {"kind":"insert_effect","payload":{"track":track,"instance":instance,"plugin_id":"builtin:float.synth","at":0}}
        ]}})).unwrap();
        let current = || {
            dispatch(
                ctx,
                "get_plugin_editor_state",
                &json!({"instance_id":instance}),
            )
            .unwrap()
        };
        let before = current();
        assert_eq!(before["enabled"], true);
        let set = |enabled, revision: &serde_json::Value| {
            dispatch(
                ctx,
                "set_plugin_editor_enabled",
                &json!({
                    "instance_id":instance,"enabled":enabled,"base_revision":revision
                }),
            )
        };
        let off = set(false, &before["revision"]).unwrap();
        assert_eq!(off["enabled"], false);
        assert_eq!(off["parameters"], before["parameters"]);
        assert!(set(true, &before["revision"]).is_err());
        assert_eq!(current()["revision"], off["revision"]);
        dispatch(ctx, "undo", &json!({"approve":false})).unwrap();
        assert_eq!(current()["enabled"], true);
        dispatch(ctx, "redo", &json!({"approve":false})).unwrap();
        assert_eq!(current()["enabled"], false);
    });
}

#[test]
fn app_update_never_checks_downloads_or_restarts_through_rpc() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    headless_rpc(|_, ctx| {
        let status = dispatch(ctx, "app_update_status", &json!({})).unwrap();
        assert_eq!(status["unavailable"], "desktop_only");
        assert_eq!(status["offer"], serde_json::Value::Null);
        for method in [
            "check_app_update",
            "download_app_update",
            "apply_app_update",
        ] {
            let params = if method == "apply_app_update" {
                json!({"version": "9.9.9"})
            } else {
                json!({})
            };
            assert_eq!(
                dispatch(ctx, method, &params).unwrap_err().message,
                "application updates require the interactive desktop"
            );
        }
    });
}

#[test]
fn every_tauri_command_is_registered_for_automation() {
    let source = include_str!("../src/lib.rs");
    let commands = source
        .lines()
        .filter_map(|line| line.trim().strip_prefix("commands::"))
        .filter_map(|line| line.strip_suffix(',').or_else(|| line.strip_suffix(",\r")))
        .filter(|name| *name != "event_name()")
        .filter(|name| {
            cfg!(feature = "e2e")
                || !matches!(
                    *name,
                    "ui_health_enabled" | "frontend_log" | "report_ui_health"
                )
        })
        .collect::<BTreeSet<_>>();
    let methods = float_desktop::automation::METHODS
        .iter()
        .copied()
        .collect::<BTreeSet<_>>();
    let missing = commands.difference(&methods).copied().collect::<Vec<_>>();
    assert!(
        missing.is_empty(),
        "Tauri commands missing from Automation RPC: {missing:?}"
    );

    // RPC-only methods are deliberately excluded. All other registered methods must remain a
    // Tauri command, preventing stale names from silently becoming a second API.
    let rpc_only: BTreeSet<_> = [
        "ping",
        "describe",
        "get_command_schema",
        "subscribe",
        "shutdown",
        "capture_start",
        "capture_stop",
        "capture_status",
        "runtime_metrics",
        "wait_revision",
        "wait_transport",
    ]
    .into_iter()
    .collect();
    let stale = methods
        .difference(&commands)
        .filter(|name| !rpc_only.contains(**name))
        .copied()
        .collect::<Vec<_>>();
    assert!(
        stale.is_empty(),
        "Automation mirror methods absent from Tauri: {stale:?}"
    );
}

#[test]
fn commands_state_parameters_use_arc_desktop_runtime() {
    let source = include_str!("../src/commands.rs");
    for (line_num, line) in source.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        assert!(
            !trimmed.contains("State<'_, DesktopRuntime>")
                && !trimmed.contains("State<'_, crate::DesktopRuntime>"),
            "Line {}: DesktopRuntime state must be wrapped in Arc<DesktopRuntime> to match managed state type",
            line_num + 1
        );
    }
}

/// Facade methods that never wait on the Service thread, the filesystem, a decoder, or a device.
/// Every other `.facade.<method>(` call inside a `#[tauri::command]` body must be wrapped in
/// `run_service_call` (or `spawn_blocking`) through a cloned facade handle.
const CHEAP_FACADE_METHODS: &[(&str, &str)] = &[
    (
        "clone",
        "Arc/handle clone used to move the facade into a blocking closure",
    ),
    ("project_dir", "returns a borrowed field; no I/O"),
    ("action_registry", "pure static registry; no Service access"),
    (
        "cancel_import",
        "sets an atomic flag under a short in-process mutex",
    ),
    (
        "set_metronome",
        "stores two atomics on the shared TransportControl; no Service round trip",
    ),
];

/// Returns `(name, body)` for every `#[tauri::command]` function in `source`.
fn tauri_command_bodies(source: &str) -> Vec<(String, String)> {
    let normalized = source.replace("\r\n", "\n");
    let source = normalized.as_str();
    let mut out = Vec::new();
    let mut parts = source.split("#[tauri::command]");
    parts.next();
    for part in parts {
        let Some(fn_at) = part.find("fn ") else {
            continue;
        };
        let after = &part[fn_at + 3..];
        let name: String = after
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        // The body ends where the next top-level item starts; commands are separated by
        // blank-line-delimited top-level items, so cut at the first column-0 `}` line.
        let end = part.find("\n}\n").map_or(part.len(), |at| at + 3);
        out.push((name, part[..end].to_owned()));
    }
    out
}

fn async_function_body(source: &str, name: &str) -> String {
    let normalized = source.replace("\r\n", "\n");
    let source = normalized.as_str();
    let marker = format!("fn {name}(");
    let start = source
        .find(&marker)
        .unwrap_or_else(|| panic!("async helper {name} missing"));
    let body = &source[start..];
    let end = body
        .find("\n}\n")
        .unwrap_or_else(|| panic!("could not find end of async helper {name}"));
    body[..end].to_owned()
}

#[test]
fn source_extractors_keep_the_same_boundaries_with_crlf() {
    let source = "#[tauri::command]\nasync fn save() {\n    run_service_call();\n}\n\nfn helper() {\n    facade.save();\n}\n\n#[tauri::command]\nasync fn query() {\n    run_service_call();\n}\n";
    let crlf = source.replace('\n', "\r\n");
    let bodies = tauri_command_bodies(source);
    assert_eq!(tauri_command_bodies(&crlf), bodies);
    assert_eq!(bodies.len(), 2);
    assert!(!bodies[0].1.contains("facade.save"));
    assert_eq!(
        async_function_body(&crlf, "save"),
        async_function_body(source, "save")
    );
    assert!(!async_function_body(&crlf, "save").contains("fn helper"));
}

/// Checks only synchronous Facade method calls. Provider `.await` expressions are intentionally
/// outside this rule: they are the work that should remain cancellable on the async executor.
fn assert_async_facade_calls_are_offloaded(name: &str, body: &str) {
    let squashed: String = body
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    let mut rest = squashed.as_str();
    while let Some(at) = rest.find("facade.") {
        let method_start = at + "facade.".len();
        let tail = &rest[method_start..];
        let method: String = tail
            .chars()
            .take_while(|character| character.is_alphanumeric() || *character == '_')
            .collect();
        if tail[method.len()..].starts_with('(') && method != "clone" {
            let absolute_at = squashed.len() - rest.len() + at;
            let before = &squashed[..absolute_at];
            let service_start = before.rfind("run_service_call(");
            let closure_end = before.rfind("}).await");
            assert!(
                service_start.is_some_and(|start| {
                    closure_end.is_none_or(|end| start > end) && before[start..].contains("move||")
                }),
                "{name}: synchronous facade.{method}() must run inside run_service_call"
            );
        }
        rest = &tail[method.len()..];
    }
}

#[test]
fn service_waiting_gui_commands_yield_the_async_executor() {
    let source = include_str!("../src/commands.rs");
    let bodies = tauri_command_bodies(source);
    assert!(
        bodies.len() >= 90,
        "command extraction regressed: {}",
        bodies.len()
    );
    let cheap: BTreeSet<&str> = CHEAP_FACADE_METHODS.iter().map(|(name, _)| *name).collect();
    let mut violations = Vec::new();
    for (name, body) in &bodies {
        // Strip whitespace so rustfmt line-wrapped `state\n    .facade\n    .method(` is seen.
        let squashed: String = body.chars().filter(|c| !c.is_whitespace()).collect();
        let mut rest = squashed.as_str();
        while let Some(at) = rest.find(".facade.") {
            let tail = &rest[at + ".facade.".len()..];
            let method: String = tail
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if tail[method.len()..].starts_with('(') && !cheap.contains(method.as_str()) {
                violations.push(format!("{name}: direct facade.{method}()"));
            }
            rest = tail;
        }
        // A cloned local `facade` handle must be used only inside an offloaded closure.
        if squashed.contains("letfacade=") || squashed.contains("facade.") {
            let offloaded =
                squashed.contains("run_service_call(") || squashed.contains("spawn_blocking(");
            let uses_local = squashed.match_indices("facade.").any(|(i, _)| {
                i == 0
                    || !squashed[..i]
                        .ends_with(|c: char| c == '.' || c.is_alphanumeric() || c == '_')
            });
            if uses_local && !offloaded {
                violations.push(format!(
                    "{name}: local facade used outside run_service_call"
                ));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "GUI commands must offload Service/I-O waits with run_service_call: {violations:#?}"
    );

    for name in [
        "apply_batch",
        "apply_internal_arrangement_batch",
        "preview_track_param",
        "query_state",
        "reinstantiate_plugins",
        "save_project",
        "save_project_template",
        "convert_project_to_single_file",
        "undo",
        "redo",
        "get_plugin_editor_state",
        "get_audio_runtime_metrics",
        "get_plugin_editor_meters",
        "focus_drum_midi_clip",
        "preview_plugin_editor_parameter",
        "trigger_instrument_note",
        "set_plugin_editor_parameter",
        "plugin_editor_setting",
        "set_plugin_editor_enabled",
        "set_plugin_editor_parameters",
        "load_instrument_sample",
        "clear_instrument_sample",
        "load_factory_drum_kit",
        "load_factory_instrument",
    ] {
        let (_, body) = bodies
            .iter()
            .find(|(candidate, _)| candidate == name)
            .unwrap_or_else(|| panic!("command {name} missing"));
        assert!(
            body.contains("run_service_call("),
            "{name} must offload synchronous Service waits"
        );
    }

    // These async helpers are called from Tauri commands and Automation RPC alike. Keep their
    // synchronous Facade waits off the async executor while leaving provider futures cancellable.
    let source = include_str!("../../../../crates/float-runtime/src/command_core.rs");
    for name in ["refine_ai_draft_core", "chat_ai_core"] {
        let body = async_function_body(source, name);
        assert_async_facade_calls_are_offloaded(name, &body);
    }
}

#[test]
fn shared_production_operations_match_in_process_and_headless() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    headless_rpc(|facade, ctx| {
        let params = json!({"method":"read_production_skill","params":{"skill_id":"production"}});
        let via_rpc = dispatch(ctx, "agent_call", &params).unwrap();
        let direct = facade
            .agent_call(
                "read_production_skill".into(),
                json!({"skill_id":"production"}),
            )
            .unwrap();
        assert_eq!(via_rpc, direct);
        let via_rpc = dispatch(ctx, "get_agent_tools", &json!({})).unwrap();
        assert_eq!(
            via_rpc,
            serde_json::to_value(facade.get_agent_tools()).unwrap()
        );
        let methods: Vec<_> = via_rpc
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["method"].as_str().unwrap())
            .collect();
        for method in [
            "recording_inputs",
            "output_devices",
            "get_runtime_state",
            "query_track_meters",
            "query_master_meter",
            "query_gain_reduction_meters",
            "query_master_spectrum",
            "get_plugin_bus_layouts",
            "get_plugin_editor_meters",
            "get_plugin_editor_state",
            "preview_plugin_editor_parameter",
            "trigger_instrument_note",
            "set_metronome",
            "reinstantiate_plugins",
            "load_instrument_sample",
            "clear_instrument_sample",
            "load_factory_drum_kit",
            "load_factory_instrument",
            "arm_recording",
            "start_recording",
            "stop_recording",
            "inject_midi",
            "get_factory_instrument_catalog",
        ] {
            assert_eq!(
                methods
                    .iter()
                    .filter(|candidate| **candidate == method)
                    .count(),
                1,
                "{method}"
            );
        }
        let created=dispatch(ctx,"agent_call",&json!({"method":"create_production_session","params":{"goal":"Balance lead and bass","constraints":["Keep melody"]}})).unwrap();
        let read = facade
            .agent_call(
                "get_production_session".into(),
                json!({"session_id":created["session_id"]}),
            )
            .unwrap();
        assert_eq!(created, read);
    });
}

#[test]
fn headless_loop_index_status_is_readable_without_refresh_parameters() {
    use float_desktop::automation::dispatch;
    use serde_json::json;

    headless_rpc(|_, ctx| {
        let status = dispatch(ctx, "get_loop_library_index_status", &json!({})).unwrap();
        assert!(status["indexing"].is_boolean());
        assert!(status["total"].is_u64());
        assert!(status["embedded"].is_u64());
        assert!(status["retry_pending"].is_boolean());
        assert!(status["last_error"].is_null() || status["last_error"].is_string());
        assert!(status["retry_after_seconds"].is_null() || status["retry_after_seconds"].is_u64());
    });
}

#[cfg(unix)]
#[test]
fn headless_loop_listing_and_search_share_ids_and_reject_symlink_escapes() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    use std::os::unix::fs::symlink;
    use std::time::Duration;

    headless_rpc_with_config(|facade, ctx, config_dir| {
        let approved = config_dir.join("approved-loops");
        let nested = approved.join("nested");
        let outside = config_dir.join("outside-loops");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let inside_wav = nested.join("warm-bass.wav");
        let outside_wav = outside.join("hidden-bass.wav");
        std::fs::write(
            &inside_wav,
            b"not a decodable wave; listing is metadata-only",
        )
        .unwrap();
        std::fs::write(&outside_wav, b"not a decodable wave").unwrap();
        symlink(&outside, approved.join("external-alias")).unwrap();

        let mut settings =
            float_desktop::settings::load_settings(&config_dir.join("settings.json")).unwrap();
        settings
            .library
            .loop_folders
            .extend([approved.clone(), nested.clone()]);
        float_desktop::settings::save_settings(&config_dir.join("settings.json"), &settings)
            .unwrap();
        let walked = float_desktop::settings::index_loop_library(&settings);
        assert_eq!(
            walked.len(),
            1,
            "the outside symlink and overlapping root must not be walked twice"
        );
        assert!(
            walked
                .iter()
                .all(|entry| !entry.path.contains("outside-loops"))
        );

        let listed = dispatch(ctx, "list_loop_library", &json!({})).unwrap();
        let listed = listed.as_array().unwrap();
        assert_eq!(listed.len(), 1, "overlapping roots must be deduplicated");
        assert_eq!(
            listed[0]["path"],
            inside_wav
                .canonicalize()
                .unwrap()
                .to_string_lossy()
                .as_ref()
        );
        assert!(listed[0]["id"].as_str().unwrap().starts_with("loop:"));
        assert!(
            !listed[0]["path"]
                .as_str()
                .unwrap()
                .contains("outside-loops")
        );

        // The first search asks the background worker to create the persistent
        // snapshot. Wait only for indexing, not model recovery; a missing local
        // runtime still leaves the lexical result available.
        let _ = dispatch(
            ctx,
            "search_loop_library",
            &json!({"query":"warm", "limit":20}),
        )
        .unwrap();
        let mut status = json!({});
        for _ in 0..200 {
            status = dispatch(ctx, "get_loop_library_index_status", &json!({})).unwrap();
            if status["total"].as_u64().unwrap_or_default() == 1
                && status["indexing"].as_bool() == Some(false)
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(status["total"], 1);
        assert!(!status["indexing"].as_bool().unwrap());

        let searched = dispatch(
            ctx,
            "search_loop_library",
            &json!({"query":"warm", "limit":20}),
        )
        .unwrap();
        let results = searched["results"].as_array().unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["id"], listed[0]["id"]);
        let constraints = json!({"query":"", "limit":1, "filters":{"sample_kind":"unknown"}});
        let automation = dispatch(ctx, "search_loop_library", &constraints).unwrap();
        let shared = facade
            .agent_call("search_loop_library".into(), constraints)
            .unwrap();
        for response in [automation, shared] {
            assert_eq!(response["results"][0]["id"], listed[0]["id"]);
            assert_eq!(
                response["results"][0]["analysis"]["musical"]["sample_kind"]["value"],
                "unknown"
            );
        }
        assert_eq!(
            dispatch(
                ctx,
                "search_loop_library",
                &json!({"query":"", "filters":{"sample_kind":"loop"}})
            )
            .unwrap()["results"],
            json!([])
        );
        assert!(
            dispatch(
                ctx,
                "search_loop_library",
                &json!({"query":"", "filters":{"bpm_min":150,"bpm_max":100}})
            )
            .is_err()
        );
        assert!(
            facade
                .agent_call(
                    "search_loop_library".into(),
                    json!({"query":"", "filters":{"key_tonic":12}})
                )
                .is_err()
        );

        assert!(
            !results[0]["path"]
                .as_str()
                .unwrap()
                .contains("outside-loops")
        );
    });
}

#[test]
fn readonly_principal_rejects_persistent_sound_and_recording_before_dispatch() {
    use float_core::{
        MixerState, PermissionLevel, Project, ProjectId, ProjectMeta, TempoMap, TimeSignature,
    };
    use float_engine::{EngineService, EngineServiceThread};
    use float_tools::{DraftStore, ToolApi, ToolErrorCode};
    use std::collections::HashMap;

    let sample_rate = 48_000;
    let meta = ProjectMeta::new(
        1,
        ProjectId::from_uuid(uuid::Uuid::new_v4()),
        sample_rate,
        TempoMap::constant(sample_rate, 120.0).unwrap(),
        TimeSignature::new(4, 4).unwrap(),
    )
    .unwrap();
    let project = Project::new(meta, Vec::new(), MixerState::default(), Vec::new()).unwrap();
    let service =
        EngineService::new(float_core::CommandBus::new(project), HashMap::new(), 32).unwrap();
    let (service, runtime) = EngineServiceThread::spawn(service).unwrap();
    drop(runtime);
    let drafts = DraftStore::default();
    let api = ToolApi::new_with_draft_store(
        std::sync::Arc::new(service),
        "read-only-test",
        PermissionLevel::ReadOnly,
        None,
        drafts,
    );
    let adapter = std::sync::Arc::new(MutatingAgentSpy(std::sync::atomic::AtomicUsize::new(0)));
    let adapter_trait: std::sync::Arc<dyn float_tools::SharedAgentAdapter> = adapter.clone();
    api.install_agent_adapter(&adapter_trait);

    for method in [
        "load_instrument_sample",
        "load_factory_instrument",
        "arm_recording",
        "start_recording",
        "stop_recording",
        "set_metronome",
        "reinstantiate_plugins",
    ] {
        let error = api.agent_call(method, serde_json::json!({})).unwrap_err();
        assert_eq!(error.code(), ToolErrorCode::PermissionDenied, "{method}");
    }
    assert_eq!(adapter.0.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn shared_import_preserves_authenticated_actor_and_source() {
    use float_desktop::automation::dispatch;
    use float_tools::ToolApiBackend;
    use serde_json::json;

    headless_rpc(|facade, ctx| {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("agent-import.wav");
        let mut writer = hound::WavWriter::create(
            &path,
            hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        for sample in [0.0_f32, 0.25, -0.25, 0.0] {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();

        let job_id = uuid::Uuid::new_v4().to_string();
        facade
            .agent_call(
                "import_media_new_track".into(),
                json!({"path":path,"start_sample":0,"job_id":job_id}),
            )
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let status = dispatch(
                ctx,
                "agent_call",
                &json!({
                    "method":"get_import_status", "params":{"job_id":job_id},
                }),
            )
            .unwrap();
            if status["status"] == "completed" {
                assert!(status["error"].is_null());
                assert!(status.get("tool_error").is_none());
                break;
            }
            assert_ne!(status["status"], "failed", "{status}");
            assert!(
                std::time::Instant::now() < deadline,
                "import timed out: {status}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        let bridge = float_tools::BridgeClient::discover(facade.project_dir())
            .unwrap()
            .expect("headless runtime should publish its local MCP bridge");
        let mcp_job_id = uuid::Uuid::new_v4().to_string();
        bridge
            .agent_call(
                "import_media_new_track",
                json!({"path":path,"start_sample":0,"job_id":mcp_job_id}),
            )
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let status = bridge
                .agent_call("get_import_status", json!({"job_id":mcp_job_id}))
                .unwrap();
            if status["status"] == "completed" {
                assert!(status["error"].is_null());
                assert!(status.get("tool_error").is_none());
                break;
            }
            assert_ne!(status["status"], "failed", "{status}");
            assert!(
                std::time::Instant::now() < deadline,
                "MCP import timed out: {status}"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        let history = facade
            .agent_call("get_history".into(), json!({"n":2}))
            .unwrap();
        let mcp_entry = &history["entries"][0];
        assert_eq!(mcp_entry["actor"]["type"], "ai");
        assert_ne!(mcp_entry["actor"]["session_id"], "desktop-ui");
        assert_ne!(mcp_entry["actor"]["session_id"], "agent-media-import");
        assert_eq!(mcp_entry["source"], "mcp");
        let internal_entry = &history["entries"][1];
        assert_eq!(internal_entry["actor"]["type"], "ai");
        assert_eq!(internal_entry["actor"]["session_id"], "desktop-ui");
        assert_eq!(internal_entry["source"], "ai");
    });
}

#[test]
fn empty_single_file_initialization_is_dirty_until_saved() {
    use serde_json::json;

    headless_single_file_rpc_with_master(false, |facade, _ctx| {
        let before = facade.query_state().unwrap();
        assert_eq!(before.revision, 0);
        assert_eq!(before.tracks.len(), 1);
        assert_eq!(before.tracks[0].kind, float_core::TrackKind::Master);
        assert!(before.has_unsaved_changes);
        assert!(facade.has_unsaved_changes().unwrap());
        assert!(before.history.is_empty());
        let master = before.tracks[0].track_id;
        let saved = facade.agent_call("save_project".into(), json!({})).unwrap();
        assert_eq!(saved["manifest"]["project_revision"], before.revision);
        let after = facade.query_state().unwrap();
        assert_eq!(after.revision, before.revision);
        assert_eq!(after.tracks, before.tracks);
        assert!(!after.has_unsaved_changes);
        assert!(!facade.has_unsaved_changes().unwrap());
        let container = facade.container().unwrap();
        let reopened = float_persist::container::open_container(
            container,
            &container.with_extension("initialization-verification-work"),
        )
        .unwrap();
        let project: serde_json::Value =
            serde_json::from_slice(&std::fs::read(reopened.work_dir.join("project.json")).unwrap())
                .unwrap();
        assert_eq!(project["tracks"].as_array().unwrap().len(), 1);
        assert_eq!(project["tracks"][0]["id"], json!(master));
        assert_eq!(project["mixer"]["master_track"], json!(master));
        assert_eq!(project["project_revision"], before.revision);
    });
}

#[test]
fn shared_save_packs_single_file_and_updates_saved_state() {
    use float_core::{AddTrack, Batch, Command, TrackId, TrackKind};
    use serde_json::json;

    headless_single_file_rpc(|facade, _ctx| {
        let container = facade.container().unwrap().to_path_buf();
        assert_eq!(
            facade
                .agent_call("list_production_sessions".into(), json!({}))
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(!facade.has_unsaved_changes().unwrap());
        assert!(!facade.query_state().unwrap().has_unsaved_changes);
        let track_id = TrackId::from_uuid(uuid::Uuid::new_v4());
        facade
            .agent_call(
                "execute_commands".into(),
                json!({
                    "batch": Batch::new(
                        "Save through shared API",
                        vec![Command::AddTrack(AddTrack {
                            id: track_id,
                            kind: TrackKind::Audio,
                            name: "Saved track".into(),
                        })],
                    ),
                    "expected_revision": facade.query_state().unwrap().revision,
                }),
            )
            .unwrap();
        let session = facade
            .agent_call(
                "create_production_session".into(),
                json!({"goal":"Survive shared save","constraints":[]}),
            )
            .unwrap();
        assert!(facade.query_state().unwrap().has_unsaved_changes);

        let first_save = facade.agent_call("save_project".into(), json!({})).unwrap();
        let state = facade.query_state().unwrap();
        assert!(!state.has_unsaved_changes);
        assert_eq!(first_save["manifest"]["project_revision"], state.revision);

        facade
            .agent_call(
                "update_production_session".into(),
                json!({
                    "session_id": session["session_id"],
                    "expected_session_revision": session["revision"],
                    "goal": "Updated goal without a project edit",
                    "append_records": [{
                        "record_id": uuid::Uuid::new_v4(),
                        "kind": "note",
                        "summary": "Saved through the shared path",
                        "revision": state.revision,
                        "references": [],
                        "evidence": null,
                        "created_at_ms": 1
                    }]
                }),
            )
            .unwrap();
        assert_eq!(facade.query_state().unwrap().revision, state.revision);
        assert!(facade.has_unsaved_changes().unwrap());
        assert!(facade.query_state().unwrap().has_unsaved_changes);
        let second_save = facade.agent_call("save_project".into(), json!({})).unwrap();
        assert_eq!(facade.query_state().unwrap().revision, state.revision);
        assert!(!facade.query_state().unwrap().has_unsaved_changes);
        assert_eq!(second_save["manifest"]["project_revision"], state.revision);

        let reopened = float_persist::container::open_container(
            &container,
            &container.with_extension("verification-work"),
        )
        .unwrap();
        let manifest: serde_json::Value = serde_json::from_slice(
            &std::fs::read(reopened.work_dir.join("manifests/current.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(manifest["project_revision"], state.revision);
        let production: serde_json::Value = serde_json::from_slice(
            &std::fs::read(reopened.work_dir.join("production-state.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            production["sessions"][session["session_id"].as_str().unwrap()]["goal"],
            "Updated goal without a project edit"
        );
        assert_eq!(
            production["sessions"][session["session_id"].as_str().unwrap()]["records"][0]["summary"],
            "Saved through the shared path"
        );
    });
}

#[test]
fn duplicate_tracks_rpc_is_revision_fenced_atomic_and_returns_commit_view() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    headless_rpc(|facade, ctx| {
        let a = uuid::Uuid::new_v4();
        let b = uuid::Uuid::new_v4();
        let initial = facade.query_state().unwrap();
        let masters = initial
            .tracks
            .iter()
            .filter(|track| track.kind == float_core::TrackKind::Master)
            .collect::<Vec<_>>();
        assert_eq!(masters.len(), 1);
        let master = masters[0].track_id;
        dispatch(
            ctx,
            "apply_batch",
            &json!({"batch":{"label":"Duplicate fixture","commands":[
                {"kind":"add_track","payload":{"id":a,"kind":"midi","name":"A"}},
                {"kind":"add_track","payload":{"id":b,"kind":"bus","name":"B"}}
            ]}}),
        )
        .unwrap();
        dispatch(
            ctx,
            "create_midi_clip",
            &json!({"track_id":a,"clip_id":uuid::Uuid::new_v4(),"start_sample":0,"bars":1}),
        )
        .unwrap();
        let before = facade.query_state().unwrap();
        let revision = before.revision;
        let count = before.tracks.len();
        for params in [
            json!({"trackIds":[a,b],"baseRevision":revision-1,"includeClips":true}),
            json!({"trackIds":[a,uuid::Uuid::new_v4()],"baseRevision":revision}),
            json!({"trackIds":[a,a],"baseRevision":revision}),
            json!({"trackIds":[master],"baseRevision":revision}),
            json!({"trackIds":[],"baseRevision":revision}),
            json!({"trackIds":[a]}),
        ] {
            assert!(dispatch(ctx, "duplicate_tracks", &params).is_err());
            let state = facade.query_state().unwrap();
            assert_eq!(state.revision, revision);
            assert_eq!(state.tracks.len(), count);
        }
        let result = dispatch(
            ctx,
            "duplicate_tracks",
            &json!({"track_ids":[a,b],"base_revision":revision,"include_clips":true}),
        )
        .unwrap();
        let commit: float_tools::CommitView = serde_json::from_value(result).unwrap();
        assert_eq!(commit.revision, revision + 1);
        assert_eq!(commit.action.action_id.as_str(), "command.duplicate_tracks");
        let state = facade.query_state().unwrap();
        let clips = state
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .collect::<Vec<_>>();
        assert_eq!(clips.len(), 2);
        assert_ne!(clips[0].clip_id, clips[1].clip_id);
        assert_eq!(state.tracks.len(), count + 2);
        dispatch(ctx, "undo", &json!({})).unwrap();
        assert_eq!(facade.query_state().unwrap().tracks.len(), count);
        dispatch(ctx, "redo", &json!({})).unwrap();
        assert_eq!(facade.query_state().unwrap().tracks.len(), count + 2);
        let description = dispatch(ctx, "describe", &json!({})).unwrap();
        assert_eq!(
            description["params"]["duplicate_tracks"],
            json!(["track_ids", "base_revision", "include_clips?"])
        );
    });
}

#[test]
fn query_state_exposes_redo_in_replay_order_until_a_new_edit() {
    use float_desktop::automation::dispatch;
    use serde_json::json;
    headless_rpc(|_, ctx| {
        let add = |label: &str| {
            dispatch(
                ctx,
                "apply_batch",
                &json!({"batch":{"label":label,"commands":[
                    {"kind":"add_track","payload":{"id":uuid::Uuid::new_v4(),"kind":"audio","name":label}}
                ]}}),
            )
            .unwrap();
        };
        let state = || dispatch(ctx, "query_state", &json!({})).unwrap();
        for label in ["A", "B", "C"] {
            add(label);
        }
        assert_eq!(state()["redo_history"], json!([]));
        for _ in 0..2 {
            let revision = state()["revision"].as_u64().unwrap();
            dispatch(
                ctx,
                "undo",
                &json!({"base_revision":revision,"approve":true}),
            )
            .unwrap();
        }
        let undone = state();
        assert_eq!(undone["history"][0]["label"], "A");
        assert_eq!(undone["redo_history"][0]["label"], "B");
        assert_eq!(undone["redo_history"][1]["label"], "C");
        let stale = undone["revision"].as_u64().unwrap() - 1;
        assert!(dispatch(ctx, "redo", &json!({"base_revision":stale})).is_err());
        assert_eq!(state()["redo_history"], undone["redo_history"]);
        dispatch(ctx, "redo", &json!({"base_revision":undone["revision"]})).unwrap();
        let redone = state();
        assert_eq!(redone["history"][0], undone["redo_history"][0]);
        assert_eq!(redone["redo_history"], json!([undone["redo_history"][1]]));
        assert!(
            redone["tracks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|track| track["name"] == "B")
        );
        add("D");
        let branched = state();
        assert_eq!(branched["redo_history"], json!([]));
        assert_eq!(branched["can_redo"], false);
    });
}

#[test]
fn duplicate_tracks_permission_and_invocation_are_registered() {
    let permissions = include_str!("../permissions/desktop-commands.toml");
    assert!(permissions.contains("identifier = \"allow-duplicate-tracks\""));
    assert!(permissions.contains("commands.allow = [\"duplicate_tracks\"]"));
    let capability = include_str!("../capabilities/main.json");
    assert!(capability.contains("\"allow-duplicate-tracks\""));
    let registration = include_str!("../src/lib.rs");
    assert_eq!(
        registration.matches("commands::duplicate_tracks,").count(),
        2
    );
}
