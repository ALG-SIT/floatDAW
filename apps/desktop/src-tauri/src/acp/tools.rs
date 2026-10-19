//! Session-local, typed MCP tools. Authority stays in Float, never in ACP permissions.
use float_tools::ToolApi;
use rmcp::{ErrorData, RoleServer, ServerHandler, model::*, service::RequestContext};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(super) struct Gate {
    pub api: Option<Arc<ToolApi>>,
    pub activity: Option<Arc<dyn Fn(Value) + Send + Sync>>,
}

// Deliberately closed catalog: confirmation receipts and arbitrary file operations cannot
// be obtained by discovering an unfiltered operation catalog or guessing a tool name.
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
        emit("in_progress", Value::Null);
        let result =
            if name == "get_agent_tool_schema" && !params["method"].as_str().is_some_and(allowed) {
                Err(float_tools::ToolError::new(
                    float_tools::ToolErrorCode::PermissionDenied,
                    "Operation is not available to this agent.",
                ))
            } else {
                api.agent_call(name, params)
            };
        emit(
            if result.is_ok() {
                "completed"
            } else {
                "failed"
            },
            super::activity::outcome(api, result.as_ref()),
        );
        match result {
            Ok(result) if result.is_object() => CallToolResult::structured(result),
            Ok(result) => CallToolResult::success(vec![Content::text(result.to_string())]),
            Err(error) => CallToolResult::structured_error(public_error(&error)),
        }
    }
}

fn public_error(error: &float_tools::ToolError) -> Value {
    // Keep commit provenance so an agent never retries an already committed edit. Storage
    // errors may contain private paths, so their free-form `reason` stays inside Float.
    let details: serde_json::Map<String, Value> = [
        "commit_applied",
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
    json!({"code":error.code(), "message":error.message(), "details":details})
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
        let metadata = gate.call("get_parameter_metadata", json!({}));
        assert_ne!(metadata.is_error, Some(true));
        assert!(metadata.structured_content.is_none());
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
}
