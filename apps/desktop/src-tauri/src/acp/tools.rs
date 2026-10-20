//! Session-local, typed MCP tools. Authority stays in Float, never in ACP permissions.
use float_tools::ToolApi;
use rmcp::{ErrorData, RoleServer, ServerHandler, model::*, service::RequestContext};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(super) struct Gate {
    pub api: Option<Arc<ToolApi>>,
    pub run_api: Option<Arc<ToolApi>>,
    pub jobs: Mutex<super::jobs::Jobs>,
    pub trace: Option<Arc<Mutex<crate::agent_trace::TraceWriter>>>,
    pub activity: Option<Arc<dyn Fn(Value) + Send + Sync>>,
}

// Deliberately closed catalog: confirmation receipts and arbitrary file operations cannot
// be obtained by discovering an unfiltered operation catalog or guessing a tool name.
fn image_result(mut result: Value) -> CallToolResult {
    // MCP image blocks are seen as pixels by ACP agents. Never serialize pixels
    // into a text block or retain a second base64 copy in structured content.
    let Some(image) = result
        .as_object_mut()
        .and_then(|object| object.remove("image"))
    else {
        return CallToolResult::error(vec![Content::text("The plug-in image was unavailable.")]);
    };
    let Some(data) = image
        .get("data")
        .and_then(Value::as_str)
        .filter(|data| data.len() <= 700_000)
    else {
        return CallToolResult::error(vec![Content::text(
            "The plug-in image exceeded the transport limit.",
        )]);
    };
    if image["type"] != "image" || image["mimeType"] != "image/png" {
        return CallToolResult::error(vec![Content::text("Unsupported plug-in image format.")]);
    }
    let mut response = CallToolResult::structured(result);
    response.content.push(Content::image(data, "image/png"));
    response
}

fn allowed(name: &str) -> bool {
    matches!(
        name,
        "project_summary"
            | "inspect_track"
            | "read_notes"
            | "list_sounds"
            | "create_midi_part"
            | "write_notes"
            | "set_track_mix"
            | "set_instrument"
            | "add_effect"
            | "set_effect_params"
            | "get_factory_instrument_catalog"
            | "load_factory_instrument"
            | "load_factory_drum_kit"
            | "get_agent_tool_schema"
            | "list_production_skills"
            | "read_production_skill"
            | "get_capabilities"
            | "get_project_overview"
            | "get_track_detail"
            | "get_history"
            | "get_command_schema"
            | "get_parameter_metadata"
            | "set_plugin_parameter"
            | "analyze_audio"
            | "analyze_project"
            | "render_preview"
            | "compare_preview"
            | "propose_commands"
            | "execute_commands"
            | "list_drafts"
            | "explain_last_change"
            | "explain_command_batch"
            | "transport_play"
            | "transport_stop"
            | "transport_seek"
            | "transport_set_loop"
            | "search_loop_library"
            | "load_loop_into_track"
            | "get_loop_library_index_status"
            | "inspect_loop_library_item"
            | "refresh_loop_library_index"
            | "get_plugin_catalog"
            | "get_plugin_scan_status"
            | "open_plugin_editor"
            | "get_plugin_editor_snapshot"
            | "plugin_editor_input"
            | "get_plugin_editor_state"
            | "get_plugin_editor_meters"
            | "preview_plugin_editor_parameter"
            | "get_plugin_bus_layouts"
            | "query_track_meters"
            | "query_master_meter"
            | "query_master_spectrum"
            | "query_gain_reduction_meters"
            | "list_plugin_presets"
            | "load_plugin_preset"
            | "save_plugin_preset"
            | "search_plugin_sounds"
            | "get_plugin_sound"
            | "load_plugin_sound"
            | "get_plugin_sound_capture_status"
            | "index_plugin_sounds"
            | "search_sounds"
            | "save_track_preset"
            | "list_track_presets"
            | "load_track_preset"
            | "export_audio"
            | "get_export_status"
            | "get_import_status"
    )
}

impl Gate {
    fn call(&self, name: &str, params: Value) -> CallToolResult {
        let Some(api) = &self.api else {
            return CallToolResult::error(vec![Content::text(
                "This turn has stopped. No operation was executed.",
            )]);
        };
        if !allowed(name) {
            return CallToolResult::error(vec![Content::text(
                "Operation is not available to this agent. Review changes in Float DAW.",
            )]);
        }
        let id = uuid::Uuid::new_v4().to_string();
        let mut input = super::activity::input(&params);
        super::activity::resolve_target(api, &params, &mut input);
        let emit = |status: &str, outcome: Value| {
            if let Some(sink) = &self.activity {
                sink(
                    json!({"type":"float_tool","id":id,"method":name,"status":status,"input":input,"outcome":outcome}),
                );
            }
        };
        let requested_job = params
            .get("job_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let started = std::time::Instant::now();
        let before_revision = api.current_project().ok().map(|(_, revision)| revision);
        if let Some(trace) = &self.trace
            && let Ok(mut trace) = trace.lock()
        {
            trace.event(
                "tool_start",
                json!({"call_id":id, "name":name,
                "arguments":params, "revision_before":before_revision}),
            );
        }
        emit("in_progress", Value::Null);
        let mut result = if name == "get_agent_tool_schema" && params["method"].as_str().is_none() {
            Err(float_tools::ToolError::new(
                    float_tools::ToolErrorCode::Validation,
                    "get_agent_tool_schema requires a method field, for example {\"method\":\"search_sounds\"}.",
                ).with_hint("Use the required field method. The field operation is not supported."))
        } else if name == "get_agent_tool_schema" && !params["method"].as_str().is_some_and(allowed)
        {
            Err(float_tools::ToolError::new(
                float_tools::ToolErrorCode::PermissionDenied,
                "Operation is not available to this agent.",
            ))
        } else {
            api.agent_call(name, params)
        };
        if let Ok(value) = &mut result
            && let Ok((_, revision)) = api.current_project()
        {
            annotate_revision(value, revision);
        }
        if let Ok(value) = &result
            && let Ok(mut jobs) = self.jobs.lock()
        {
            jobs.observe(name, requested_job.as_deref(), value);
        }
        if let Some(trace) = &self.trace
            && let Ok(mut trace) = trace.lock()
        {
            trace.event(
                "tool",
                json!({"call_id":id, "name":name,
                "result":result.as_ref().ok(), "error":result.as_ref().err().map(public_error),
                "is_error":result.is_err(), "latency_ms":started.elapsed().as_millis() as u64,
                "revision_before":before_revision,
                "revision_after":api.current_project().ok().map(|(_, revision)| revision)}),
            );
        }
        emit(
            if result.is_ok() {
                "completed"
            } else {
                "failed"
            },
            super::activity::outcome(api, result.as_ref()),
        );
        match result {
            Ok(result) if name == "get_plugin_editor_snapshot" => image_result(result),
            Ok(result) if result.is_object() => CallToolResult::structured(result),
            Ok(result) => CallToolResult::success(vec![Content::text(result.to_string())]),
            Err(error) => CallToolResult::structured_error(public_error(&error)),
        }
    }
}

fn annotate_revision(result: &mut Value, revision: u64) {
    if let Some(fields) = result.as_object_mut() {
        fields.insert("observed_revision".into(), json!(revision));
        if fields
            .get("revision")
            .and_then(Value::as_u64)
            .is_some_and(|committed| committed != revision)
        {
            fields.insert("state_changed_since_commit".into(), json!(true));
            fields.insert("revision_hint".into(), json!("The commit revision is retained for provenance. The current state has advanced; read get_project_overview or inspect_track before the next edit."));
        }
    }
}

fn public_error(error: &float_tools::ToolError) -> Value {
    // Keep commit provenance so an agent never retries an already committed edit. Storage
    // errors may contain private paths, so their free-form `reason` stays inside Float.
    let details: serde_json::Map<String, Value> = [
        "actual",
        "maximum",
        "commit_applied",
        "input_dispatched",
        "history_entry_id",
        "before_revision",
        "after_revision",
        "base_revision",
        "current_revision",
    ]
    .into_iter()
    .filter_map(|key| {
        error
            .details()
            .get(key)
            .filter(|value| value.is_number() || value.is_boolean())
            .map(|value| (key.to_owned(), value.clone()))
    })
    .collect();
    let mut details = details;
    // argument_error is explicitly sanitized by the shared decoder. A free-form
    // persistence reason is never forwarded by this path.
    for key in ["field", "argument_error"] {
        if let Some(text) = error.details().get(key).and_then(Value::as_str) {
            details.insert(
                key.into(),
                json!(text.chars().take(300).collect::<String>()),
            );
        }
    }
    json!({"code":error.code(), "message":error.message(), "details":details, "hint":error.hint()})
}

#[derive(Clone)]
struct Tools {
    gate: Arc<Mutex<Gate>>,
    catalog: Vec<Tool>,
}
impl ServerHandler for Tools {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            Implementation::new("float-daw-acp", env!("CARGO_PKG_VERSION")),
        )
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult {
            tools: self.catalog.clone(),
            ..Default::default()
        })
    }
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let gate = self.gate.clone();
        tokio::task::spawn_blocking(move || {
            let guard = gate
                .lock()
                .map_err(|_| ErrorData::internal_error("Tool gate unavailable", None))?;
            Ok(guard.call(
                &request.name,
                Value::Object(request.arguments.unwrap_or_default()),
            ))
        })
        .await
        .map_err(|_| ErrorData::internal_error("Tool worker failed", None))?
    }
}

pub(super) async fn serve(
    api: &ToolApi,
    gate: Arc<Mutex<Gate>>,
    stop: CancellationToken,
) -> Result<Value, String> {
    use axum::{
        Router,
        extract::Request,
        http::{StatusCode, header},
        middleware,
    };
    use rmcp::transport::{
        StreamableHttpServerConfig, StreamableHttpService,
        streamable_http_server::session::local::LocalSessionManager,
    };
    let catalog = api.shared_agent_tool_descriptions().into_iter().filter(|t| allowed(&t.method))
        .map(|t| serde_json::from_value(json!({"name": t.method, "description": t.description, "inputSchema": t.parameters})))
        .collect::<Result<Vec<Tool>, _>>().map_err(|_| "Cannot construct Float tool catalog")?;
    let tools = Tools { gate, catalog };
    let secret = uuid::Uuid::new_v4().to_string();
    let expected = format!("Bearer {secret}");
    let config = StreamableHttpServerConfig::default()
        .with_allowed_hosts(["127.0.0.1"])
        .with_allowed_origins(Vec::<String>::new())
        .with_cancellation_token(stop.clone());
    let service = StreamableHttpService::new(
        move || Ok(tools.clone()),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    let router = Router::new()
        .nest_service("/mcp", service)
        .layer(middleware::from_fn(
            move |request: Request, next: middleware::Next| {
                let expected = expected.clone();
                async move {
                    if request
                        .headers()
                        .get(header::AUTHORIZATION)
                        .and_then(|h| h.to_str().ok())
                        != Some(expected.as_str())
                    {
                        return Err(StatusCode::UNAUTHORIZED);
                    }
                    Ok(next.run(request).await)
                }
            },
        ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|_| "Cannot open Float MCP connection")?;
    let addr = listener
        .local_addr()
        .map_err(|_| "Cannot read Float MCP address")?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(stop.cancelled_owned())
            .await;
    });
    Ok(
        json!({"type":"http", "name":"float-daw", "url":format!("http://{addr}/mcp"), "headers":[{"name":"Authorization", "value":format!("Bearer {secret}")}]}),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn plugin_snapshots_are_mcp_images_with_separate_metadata() {
        let response = super::image_result(
            serde_json::json!({"snapshot_id":"observed", "image":{"type":"image","mimeType":"image/png","data":"cGl4ZWxz"}}),
        );
        let value = serde_json::to_value(response).unwrap();
        assert_eq!(value["structuredContent"]["snapshot_id"], "observed");
        assert!(value["structuredContent"].get("image").is_none());
        let content = value["content"].as_array().unwrap();
        assert!(
            content
                .iter()
                .any(|block| block["type"] == "image" && block["data"] == "cGl4ZWxz")
        );
        assert!(
            !content
                .iter()
                .filter(|block| block["type"] == "text")
                .any(|block| block.to_string().contains("cGl4ZWxz"))
        );
        assert_eq!(
            serde_json::to_value(super::image_result(serde_json::json!({}))).unwrap()["isError"],
            true
        );
    }
    use super::*;
    #[test]
    fn stopped_turns_cannot_edit_and_stale_or_destructive_edits_are_rejected() {
        use float_core::{
            AddTrack, Batch, Command, DeleteTrack, PermissionLevel, TrackId, TrackKind,
        };
        let temp = tempfile::tempdir().unwrap();
        let (service, rt, _) = float_tools::open_project_service(temp.path(), "test").unwrap();
        drop(rt);
        let api = Arc::new(ToolApi::new(
            service,
            "acp-test",
            PermissionLevel::ExecuteSafe,
            None,
        ));
        let track = TrackId::from_uuid(uuid::Uuid::new_v4());
        let batch = Batch::new(
            "ACP test",
            vec![Command::AddTrack(AddTrack {
                id: track,
                kind: TrackKind::Audio,
                name: "ACP track".into(),
            })],
        );
        let params = json!({"batch":batch,"expected_revision":0});
        let mut gate = Gate::default();
        assert_eq!(
            gate.call("execute_commands", params.clone()).is_error,
            Some(true)
        );
        let activity = Arc::new(Mutex::new(Vec::new()));
        let captured = activity.clone();
        gate.activity = Some(Arc::new(move |event| captured.lock().unwrap().push(event)));
        gate.api = Some(api.clone());
        let trace = Arc::new(Mutex::new(crate::agent_trace::TraceWriter::open(
            temp.path(),
            uuid::Uuid::new_v4(),
        )));
        gate.trace = Some(trace.clone());
        let wrong_schema_field = gate.call(
            "get_agent_tool_schema",
            json!({"operation":"search_sounds"}),
        );
        assert_eq!(
            wrong_schema_field.structured_content.as_ref().unwrap()["code"],
            "validation"
        );
        assert!(
            wrong_schema_field.structured_content.as_ref().unwrap()["message"]
                .as_str()
                .unwrap()
                .contains("method")
        );
        let metadata = gate.call("get_parameter_metadata", json!({}));
        assert_ne!(metadata.is_error, Some(true));
        assert!(metadata.structured_content.is_none());
        let parameter_schema = gate.call(
            "get_agent_tool_schema",
            json!({"method":"set_plugin_parameter"}),
        );
        assert_eq!(
            parameter_schema.structured_content.as_ref().unwrap()["method"],
            "set_plugin_parameter"
        );
        let schema = &parameter_schema.structured_content.as_ref().unwrap()["parameters"];
        let mut required = schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|field| field.as_str().unwrap())
            .collect::<Vec<_>>();
        required.sort_unstable();
        assert_eq!(required, ["expected_revision", "parameter_id", "value"]);
        assert_ne!(
            gate.call("execute_commands", params.clone()).is_error,
            Some(true)
        );
        assert_eq!(api.current_project().unwrap().1, 1);
        let events = activity.lock().unwrap();
        let completed = events
            .iter()
            .find(|e| e["method"] == "execute_commands" && e["status"] == "completed")
            .unwrap();
        assert_eq!(completed["input"]["command_count"], 1);
        assert_eq!(completed["outcome"]["revision"], 1);
        assert_eq!(completed["outcome"]["track_count"], 1);
        let mut target = json!({});
        super::super::activity::resolve_target(
            &api,
            &json!({"target":{"type":"track","track_id":track}}),
            &mut target,
        );
        assert_eq!(target["track"], "ACP track");
        drop(events);
        assert_eq!(
            gate.call("get_agent_tool_schema", json!({"method":"adopt_draft"}))
                .is_error,
            Some(true)
        );
        assert_ne!(
            gate.call(
                "get_agent_tool_schema",
                json!({"method":"execute_commands"})
            )
            .is_error,
            Some(true)
        );
        assert_eq!(gate.call("execute_commands", params).is_error, Some(true));
        let delete = Batch::new("Delete", vec![Command::DeleteTrack(DeleteTrack { track })]);
        assert_eq!(
            gate.call(
                "execute_commands",
                json!({"batch":delete,"expected_revision":1})
            )
            .is_error,
            Some(true)
        );
        assert_eq!(
            gate.call(
                "request_draft_confirmation",
                json!({"draft_id":uuid::Uuid::new_v4()})
            )
            .is_error,
            Some(true)
        );
        gate.api = None;
        assert_eq!(
            gate.call("get_project_overview", json!({})).is_error,
            Some(true)
        );
        assert_eq!(api.current_project().unwrap().1, 1);
        let path = trace.lock().unwrap().path().unwrap().to_owned();
        let records: Vec<Value> = std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(records.iter().any(|line| line["kind"] == "tool_start"
            && line["data"]["name"] == "execute_commands"
            && line["data"]["arguments"]["expected_revision"] == 0));
        assert!(records.iter().any(|line| line["kind"] == "tool"
            && line["data"]["name"] == "execute_commands"
            && line["data"]["is_error"] == false
            && line["revision_after"] == 1));
        assert!(
            records.iter().any(
                |line| line["kind"] == "tool" && line["data"]["error"]["code"] == "stale_draft"
            )
        );
    }
    #[test]
    fn post_commit_revision_observation_preserves_commit_provenance() {
        let mut result = json!({"revision":2,"history_entry_id":7});
        annotate_revision(&mut result, 3);
        assert_eq!(result["revision"], 2);
        assert_eq!(result["history_entry_id"], 7);
        assert_eq!(result["observed_revision"], 3);
        assert_eq!(result["state_changed_since_commit"], true);
        assert!(result["revision_hint"].as_str().unwrap().contains("read"));
        let mut unchanged = json!({"revision":3});
        annotate_revision(&mut unchanged, 3);
        assert!(unchanged.get("state_changed_since_commit").is_none());
    }

    #[test]
    fn save_failure_keeps_commit_provenance_without_storage_paths() {
        let error = float_tools::ToolError::new(
            float_tools::ToolErrorCode::PersistenceFailed,
            "The command committed, but the project save failed.",
        )
        .with_detail("commit_applied", json!(true))
        .with_detail("history_entry_id", json!(7))
        .with_detail("after_revision", json!(2))
        .with_detail("reason", json!("/private/storage"));
        let result = public_error(&error);
        assert_eq!(result["details"]["commit_applied"], true);
        assert_eq!(result["details"]["history_entry_id"], 7);
        assert!(!result.to_string().contains("/private"));
    }
    #[test]
    fn sanitized_argument_errors_reach_agents_without_storage_reasons() {
        #[derive(serde::Deserialize)]
        struct Args {
            _role: String,
        }
        let error = float_tools::decode_operation_arguments::<Args>(json!({}), "Invalid arguments")
            .err()
            .unwrap();
        let result = public_error(&error);
        assert!(
            result["details"]["argument_error"]
                .as_str()
                .unwrap()
                .contains("_role")
        );
        let storage = float_tools::ToolError::new(
            float_tools::ToolErrorCode::PersistenceFailed,
            "Save failed",
        )
        .with_detail("reason", "/private/sensitive/file");
        assert!(public_error(&storage)["details"].get("reason").is_none());
    }

    #[test]
    fn external_agents_cannot_confirm_or_discover_privileged_operations() {
        for name in [
            "confirm_draft",
            "request_draft_confirmation",
            "confirm_history",
            "undo",
            "adopt_draft",
            "agent_call",
            "get_agent_tools",
            "save_project",
            "load_instrument_sample",
        ] {
            assert!(!allowed(name), "{name}");
        }
        assert!(allowed("execute_commands"));
        assert!(allowed("propose_commands"));
        assert!(allowed("get_parameter_metadata"));
        assert!(allowed("set_plugin_parameter"));
        for name in [
            "create_midi_part",
            "set_track_mix",
            "list_sounds",
            "get_factory_instrument_catalog",
            "load_factory_drum_kit",
            "get_agent_tool_schema",
        ] {
            assert!(allowed(name));
        }
    }

    #[test]
    fn production_tools_are_explicitly_exposed_with_schema_discovery() {
        for method in [
            "search_loop_library",
            "inspect_loop_library_item",
            "load_loop_into_track",
            "search_sounds",
            "save_track_preset",
            "list_track_presets",
            "load_track_preset",
            "get_plugin_catalog",
            "set_plugin_parameter",
            "get_plugin_editor_state",
            "preview_plugin_editor_parameter",
            "open_plugin_editor",
            "list_plugin_presets",
            "load_plugin_preset",
            "save_plugin_preset",
            "search_plugin_sounds",
            "get_plugin_sound",
            "load_plugin_sound",
            "set_track_mix",
            "export_audio",
        ] {
            assert!(
                allowed(method),
                "{method} must be discoverable and callable"
            );
        }
        for method in [
            "import_media_new_track",
            "import_media_to_track",
            "capture_start",
            "cancel_export",
            "save_project",
            "undo",
            "confirm_draft",
            "request_draft_confirmation",
        ] {
            assert!(!allowed(method), "{method} must remain unavailable");
        }
    }
}
