//! Session-local, typed MCP tools. Authority stays in Float, never in ACP permissions.
use float_tools::ToolApi;
use rmcp::{ErrorData, RoleServer, ServerHandler, model::*, service::RequestContext};
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::{future::Future, time::Duration};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(super) struct Gate {
    pub api: Option<Arc<ToolApi>>,
    pub run_api: Option<Arc<ToolApi>>,
    pub visual_stop: CancellationToken,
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
            | "analyze_audio_bulk"
            | "render_visual"
            | "analyze_project"
            | "start_analysis_job"
            | "get_analysis_job_status"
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
            | "reanalyze_loop_library"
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
            | "export_midi"
            | "get_export_status"
            | "get_import_status"
    )
}

impl Gate {
    /// Copy only the read-only call context. Job ownership and mutation
    /// serialization remain with the connection gate.
    fn visual_context(&self) -> Self {
        Self {
            api: self.api.clone(),
            trace: self.trace.clone(),
            activity: self.activity.clone(),
            visual_stop: self.visual_stop.clone(),
            ..Self::default()
        }
    }

    fn call(&self, name: &str, params: Value) -> CallToolResult {
        self.call_inner(name, params, None)
    }

    fn call_inner(
        &self,
        name: &str,
        params: Value,
        flag: Option<Arc<AtomicBool>>,
    ) -> CallToolResult {
        let stopped = || {
            flag.as_ref()
                .is_some_and(|flag| flag.load(Ordering::Acquire))
                || (name == "render_visual" && self.visual_stop.is_cancelled())
        };
        let cancelled = || CallToolResult::error(vec![Content::text("Visualization cancelled.")]);
        if stopped() {
            return cancelled();
        }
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
        } else if let Some(flag) = &flag {
            api.agent_call_with_visual_cancellation(name, params, Arc::clone(flag))
        } else {
            api.agent_call(name, params)
        };
        if stopped() {
            return cancelled();
        }
        // Keep raw bytes out of trace and activity serialization.
        let visual_image = if name == "render_visual" {
            result
                .as_mut()
                .ok()
                .and_then(Value::as_object_mut)
                .and_then(|value| value.remove("image"))
        } else {
            None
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
                "result":result.as_ref().ok(), "error":result.as_ref().err().map(|error| {
                    let mut trace_error = crate::agent_trace::tool_error_diagnostics(error);
                    trace_error["message"] = json!(error.message());
                    trace_error["hint"] = json!(error.hint());
                    trace_error
                }),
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
            Ok(mut result) if name == "render_visual" => {
                if let Some(image) = visual_image {
                    result["image"] = image;
                }
                float_tools::render_visual_mcp_result(result)
            }
            Ok(result) if name == "get_plugin_editor_snapshot" => image_result(result),
            Ok(result) if result.is_object() => CallToolResult::structured(result),
            Ok(result) => CallToolResult::success(vec![Content::text(result.to_string())]),
            Err(error) => CallToolResult::structured_error(public_error(&error)),
        }
    }
}

async fn wait_for_tool_worker<F, Fut>(
    mut worker: tokio::task::JoinHandle<Result<CallToolResult, ErrorData>>,
    mut progress_token: Option<ProgressToken>,
    progress_interval: Duration,
    mut notify: F,
) -> Result<CallToolResult, ErrorData>
where
    F: FnMut(ProgressNotificationParam) -> Fut,
    Fut: Future<Output = Result<(), rmcp::ServiceError>>,
{
    let Some(token) = progress_token.as_ref() else {
        return worker
            .await
            .map_err(|_| ErrorData::internal_error("Tool worker failed", None))?;
    };
    let token = token.clone();
    let mut interval = tokio::time::interval_at(
        tokio::time::Instant::now() + progress_interval,
        progress_interval,
    );
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut progress = 1.0;
    loop {
        tokio::select! {
            result = &mut worker => {
                return result.map_err(|_| ErrorData::internal_error("Tool worker failed", None))?;
            }
            _ = interval.tick(), if progress_token.is_some() => {
                let notification = ProgressNotificationParam::new(token.clone(), progress)
                    .with_message("Float tool is still running");
                progress += 1.0;
                // Backpressure on notifications must not hide a completed result.
                tokio::select! {
                    result = &mut worker => {
                        return result.map_err(|_| ErrorData::internal_error("Tool worker failed", None))?;
                    }
                    sent = notify(notification) => {
                        if sent.is_err() { progress_token = None; }
                    }
                }
            }
        }
    }
}

fn annotate_revision(result: &mut Value, revision: u64) {
    if let Some(fields) = result.as_object_mut() {
        fields.insert("observed_revision".into(), json!(revision));
        let committed = fields.get("revision").and_then(Value::as_u64);
        let measured = fields
            .get("summary")
            .and_then(|summary| summary.get("revision"))
            .and_then(Value::as_u64);
        if committed
            .or(measured)
            .is_some_and(|source| source != revision)
        {
            fields.insert("state_changed_since_commit".into(), json!(true));
            fields.insert("revision_hint".into(), json!(if committed.is_some() {
                "The commit revision is retained for provenance. The current state has advanced; read get_project_overview or inspect_track before the next edit."
            } else {
                "The measurement revision is retained for provenance. The current state has advanced; re-render before assessing the current project."
            }));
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
    // These reasons are fixed identifiers, never filesystem error text.
    if let Some(
        reason @ ("invalid_track_ids"
        | "invalid_midi_range"
        | "invalid_midi_output_path"
        | "nothing_to_export"
        | "output_exists"
        | "output_location_unsupported"
        | "midi_encoding_failed"
        | "midi_write_failed"
        | "graph_activation_busy"
        | "plugin_recovery_required"
        | "clap_restore_unavailable"),
    ) = error.details().get("reason").and_then(Value::as_str)
    {
        details.insert("reason".into(), json!(reason));
    }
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
    if error.code() == float_tools::ToolErrorCode::Validation
        && error.details().get("field").and_then(Value::as_str) == Some("instance_id")
        && let Some(candidates) = error.details().get("candidates").and_then(Value::as_array)
    {
        let candidates: Vec<_> = candidates
            .iter()
            .take(32)
            .filter_map(|candidate| {
                let instance_id = candidate
                    .get("instance_id")?
                    .as_str()?
                    .parse::<uuid::Uuid>()
                    .ok()?;
                let position = candidate
                    .get("position")?
                    .as_u64()
                    .filter(|position| *position > 0)?;
                let name = candidate.get("plugin_name")?.as_str()?;
                // A vendor display name (or the fallback plug-in ID) may itself contain a path.
                let name = if name.contains(['/', '\\']) || name.chars().any(char::is_control) {
                    "[redacted plugin name]".into()
                } else {
                    name.chars().take(160).collect::<String>()
                };
                Some(json!({"instance_id":instance_id, "plugin_name":name, "position":position}))
            })
            .collect();
        if !candidates.is_empty() {
            details.insert("candidates".into(), json!(candidates));
        }
    }
    if error.code() == float_tools::ToolErrorCode::Validation
        && error.details().get("field").and_then(Value::as_str) == Some("name")
        && let Some(candidates) = error.details().get("candidates").and_then(Value::as_array)
    {
        // Parameter IDs are generated as "<instance UUID>:<host parameter ID>"; anything
        // else is dropped so a candidate can never carry a free-form string.
        let candidates: Vec<_> = candidates
            .iter()
            .take(32)
            .filter_map(|candidate| {
                let id = candidate.get("id")?.as_str()?;
                let (instance, parameter) = id.split_once(':')?;
                instance.parse::<uuid::Uuid>().ok()?;
                if parameter.is_empty()
                    || parameter.len() > 64
                    || !parameter
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                {
                    return None;
                }
                let name = candidate.get("name")?.as_str()?;
                let name = if name.contains(['/', '\\']) || name.chars().any(char::is_control) {
                    "[redacted parameter name]".into()
                } else {
                    name.chars().take(160).collect::<String>()
                };
                Some(json!({"parameter_id":id, "name":name}))
            })
            .collect();
        if !candidates.is_empty() {
            details.insert("candidates".into(), json!(candidates));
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
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let request_stop = context.ct.child_token();
        let _cancel_on_drop = request_stop.clone().drop_guard();
        let worker = spawn_tool_worker(
            self.gate.clone(),
            request.name.into_owned(),
            Value::Object(request.arguments.unwrap_or_default()),
            request_stop,
        );
        let peer = context.peer;
        wait_for_tool_worker(
            worker,
            context.meta.get_progress_token(),
            Duration::from_secs(10),
            move |notification| {
                let peer = peer.clone();
                async move { peer.notify_progress(notification).await }
            },
        )
        .await
    }
}

pub(super) fn spawn_tool_worker(
    gate: Arc<Mutex<Gate>>,
    name: String,
    args: Value,
    request_stop: CancellationToken,
) -> tokio::task::JoinHandle<Result<CallToolResult, ErrorData>> {
    if name == "render_visual" {
        tokio::spawn(async move {
            let visual = tokio::task::spawn_blocking(move || {
                gate.lock().ok().map(|gate| gate.visual_context())
            })
            .await
            .ok()
            .flatten()
            .ok_or_else(|| ErrorData::internal_error("Tool gate unavailable", None))?;
            let turn_stop = visual.visual_stop.clone();
            // A dropped MCP handler also cancels this request, but cannot
            // cancel the rest of the ACP turn.
            let render = crate::agent_visual::run(turn_stop, move |flag| {
                visual.call_inner(&name, args, Some(flag))
            });
            tokio::select! {
                biased;
                _ = request_stop.cancelled() => Err(ErrorData::internal_error("Visualization cancelled", None)),
                result = render => result.map_err(|_| ErrorData::internal_error("Tool worker failed", None)),
            }
        })
    } else {
        tokio::task::spawn_blocking(move || {
            let guard = gate
                .lock()
                .map_err(|_| ErrorData::internal_error("Tool gate unavailable", None))?;
            Ok(guard.call(&name, args))
        })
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
    fn ambiguous_plugin_instance_exposes_candidates_in_acp_result() {
        use float_core::{
            AddTrack, Batch, Command, InsertEffect, InstanceId, PermissionLevel, TrackId, TrackKind,
        };

        let dir = tempfile::tempdir().unwrap();
        let (service, runtime, _) =
            float_tools::open_project_service(dir.path(), "acp-candidates").unwrap();
        drop(runtime);
        let track = TrackId::from_uuid(uuid::Uuid::from_u128(901));
        let first = InstanceId::from_uuid(uuid::Uuid::from_u128(902));
        let second = InstanceId::from_uuid(uuid::Uuid::from_u128(903));
        let writer = ToolApi::new(
            Arc::clone(&service),
            "setup",
            PermissionLevel::ExecuteSafe,
            None,
        );
        writer
            .execute_commands(Batch::new(
                "Candidate fixture",
                vec![
                    Command::AddTrack(AddTrack {
                        id: track,
                        kind: TrackKind::Audio,
                        name: "Keys".into(),
                    }),
                    Command::InsertEffect(InsertEffect {
                        track,
                        instance: first,
                        plugin_id: "builtin:float.reverb".into(),
                        at: 0,
                    }),
                    Command::InsertEffect(InsertEffect {
                        track,
                        instance: second,
                        plugin_id: "builtin:float.reverb".into(),
                        at: 1,
                    }),
                ],
            ))
            .unwrap();
        let gate = Gate {
            api: Some(Arc::new(ToolApi::new(
                service,
                "acp",
                PermissionLevel::ReadOnly,
                None,
            ))),
            ..Gate::default()
        };
        let result = gate.call("get_parameter_metadata", json!({"instance_id":track}));
        assert_eq!(result.is_error, Some(true));
        let error = result.structured_content.unwrap();
        assert_eq!(error["code"], "validation");
        assert_eq!(
            error["details"]["candidates"],
            json!([
                {"instance_id": first, "plugin_name": "float.reverb", "position": 1},
                {"instance_id": second, "plugin_name": "float.reverb", "position": 2}
            ])
        );
    }

    #[test]
    fn offline_bulk_analysis_is_catalogued_and_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let (service, runtime, _) =
            float_tools::open_project_service(dir.path(), "bulk-read-only").unwrap();
        drop(runtime);
        let api = Arc::new(ToolApi::new(
            service,
            "bulk-read-only",
            float_core::PermissionLevel::ReadOnly,
            None,
        ));
        assert!(allowed("analyze_audio_bulk"));
        let gate = Gate {
            api: Some(api),
            ..Gate::default()
        };
        let schema = gate.call(
            "get_agent_tool_schema",
            json!({"method":"analyze_audio_bulk"}),
        );
        assert_ne!(schema.is_error, Some(true));
        let result = gate.call(
            "analyze_audio_bulk",
            json!({
                "targets":[{"type":"range","range":{"start_sample":0,"end_sample":128}}],
                "kind":"full"
            }),
        );
        assert_ne!(result.is_error, Some(true), "{result:?}");
        let value = result.structured_content.unwrap();
        assert_eq!(value["results"][0]["revision"], 0);
    }

    #[test]
    fn offline_bulk_source_tracks_dispatch_with_read_only_permissions() {
        use float_core::{AddTrack, Batch, Command, PermissionLevel, TrackId, TrackKind};

        let dir = tempfile::tempdir().unwrap();
        let (service, runtime, _) =
            float_tools::open_project_service(dir.path(), "bulk-source-read-only").unwrap();
        drop(runtime);
        let writer = ToolApi::new(
            Arc::clone(&service),
            "setup",
            PermissionLevel::ExecuteSafe,
            None,
        );
        let midi = TrackId::from_uuid(uuid::Uuid::from_u128(802));
        let len = float_core::BeatTick::new(float_core::TICKS_PER_QUARTER).unwrap();
        writer
            .execute_commands(Batch::new(
                "Fixture source track",
                vec![
                    Command::AddTrack(AddTrack {
                        id: midi,
                        kind: TrackKind::Midi,
                        name: "MIDI".into(),
                    }),
                    Command::AddClip(float_core::AddClip {
                        track: midi,
                        clip: float_core::ClipId::from_uuid(uuid::Uuid::from_u128(803)),
                        placement: float_core::ClipPlacement::Musical {
                            start: float_core::BeatTick::ZERO,
                        },
                        extent: float_core::ClipExtent::Musical { len },
                        content: float_core::ClipContent::Midi(float_core::MidiClipContent {
                            notes: vec![],
                            events: vec![],
                            local_start: float_core::BeatTick::ZERO,
                            local_len: len,
                        }),
                    }),
                ],
            ))
            .unwrap();
        let before = service.snapshot().unwrap();
        let api = Arc::new(ToolApi::new(
            Arc::clone(&service),
            "bulk-source-read-only",
            PermissionLevel::ReadOnly,
            None,
        ));
        let trace = crate::agent_trace::TraceWriter::open(dir.path(), uuid::Uuid::new_v4());
        let trace_path = trace.path().unwrap().to_owned();
        let gate = Gate {
            trace: Some(Arc::new(Mutex::new(trace))),
            api: Some(api),
            ..Gate::default()
        };
        let result = gate.call(
            "analyze_audio_bulk",
            json!({
                "targets":[{"type":"track","track_id":midi}],
                "kind":"full", "range":{"start_sample":0,"end_sample":128}
            }),
        );
        assert_ne!(result.is_error, Some(true), "{result:?}");
        let value = result.structured_content.unwrap();
        assert_eq!(value["revision"], before.revision().get());
        assert_eq!(value["results"].as_array().unwrap().len(), 1);
        for (result, target) in value["results"].as_array().unwrap().iter().zip([midi]) {
            assert_eq!(result["target"]["track_id"], json!(target));
            assert_eq!(result["revision"], before.revision().get());
            assert_eq!(result["render_scope"], "isolated_track");
        }
        let visual = gate.call("render_visual", json!({"kind":"stems", "track_id":midi}));
        assert_ne!(visual.is_error, Some(true), "{visual:?}");
        let payload = serde_json::to_value(visual).unwrap();
        assert_eq!(payload["content"][1]["type"], "image");
        assert_eq!(payload["content"][1]["mimeType"], "image/png");
        let pixels = payload["content"][1]["data"].as_str().unwrap();
        assert!(pixels.starts_with("iVBORw0KGgo"));
        assert!(payload["structuredContent"].get("image").is_none());
        let trace = std::fs::read_to_string(trace_path).unwrap();
        assert!(trace.contains("render_visual"));
        assert!(!trace.contains(pixels));
        assert!(!trace.contains("\"bytes\""));
        let after = service.snapshot().unwrap();
        assert_eq!(after.project(), before.project());
        assert_eq!(after.revision(), before.revision());
        assert_eq!(after.history(), before.history());
    }

    #[test]
    fn analysis_jobs_are_visible_and_dispatch_with_read_only_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let (service, runtime, _) =
            float_tools::open_project_service(dir.path(), "read-only-jobs").unwrap();
        drop(runtime);
        let api = Arc::new(ToolApi::new(
            service,
            "read-only-jobs",
            float_core::PermissionLevel::ReadOnly,
            None,
        ));
        let catalog: Vec<_> = api
            .shared_agent_tool_descriptions()
            .into_iter()
            .filter(|tool| allowed(&tool.method))
            .map(|tool| tool.method)
            .collect();
        for name in ["start_analysis_job", "get_analysis_job_status"] {
            assert!(
                catalog.iter().any(|method| method == name),
                "catalog must expose {name}"
            );
        }
        let mut gate = Gate {
            api: Some(api.clone()),
            ..Gate::default()
        };
        for name in ["start_analysis_job", "get_analysis_job_status"] {
            let schema = gate.call("get_agent_tool_schema", json!({"method":name}));
            assert_ne!(schema.is_error, Some(true));
            assert_eq!(schema.structured_content.unwrap()["method"], name);
        }
        let started = gate.call(
            "start_analysis_job",
            json!({"range":{"start_sample":0,"end_sample":128}}),
        );
        assert_ne!(
            started.is_error,
            Some(true),
            "ReadOnly must allow analysis start: {started:?}"
        );
        let id = started.structured_content.unwrap()["job_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let polled = gate.call("get_analysis_job_status", json!({"job_id":id}));
            assert_ne!(polled.is_error, Some(true), "ReadOnly must allow polling");
            let status = polled.structured_content.unwrap();
            if status["status"] == "completed" {
                assert_eq!(status["result"]["revision"], 0);
                break;
            }
            assert!(
                matches!(status["status"].as_str(), Some("pending" | "running")),
                "analysis failed: {status}"
            );
            assert!(
                std::time::Instant::now() < deadline,
                "analysis job did not finish"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        for name in [
            "get_agent_tools",
            "adopt_draft",
            "request_draft_confirmation",
            "get_export_artifact",
        ] {
            assert!(!catalog.iter().any(|method| method == name));
            assert_eq!(gate.call(name, json!({})).is_error, Some(true));
        }
        use float_core::{AddTrack, Batch, Command, TrackId, TrackKind};
        let batch = Batch::new(
            "denied",
            vec![Command::AddTrack(AddTrack {
                id: TrackId::from_uuid(uuid::Uuid::new_v4()),
                kind: TrackKind::Audio,
                name: "denied".into(),
            })],
        );
        let denied = gate.call(
            "execute_commands",
            json!({"batch":batch,"expected_revision":0}),
        );
        assert_eq!(denied.is_error, Some(true));
        assert_eq!(
            denied.structured_content.unwrap()["code"],
            "permission_denied"
        );
        assert_eq!(api.current_project().unwrap().1, 0);
        gate.api = None;
        assert_eq!(
            gate.call("start_analysis_job", json!({})).is_error,
            Some(true)
        );
    }

    #[test]
    fn import_refusal_matches_acp_mcp_and_automation_rpc() {
        use crate::automation::{AutomationConfig, AutomationServer, dispatch};
        use crate::boot::{BootOptions, NonInteractivePrompter, boot_runtime};
        use float_engine::EngineServiceError;
        use rmcp::ServiceExt;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("import.floatproj");
        let config_dir = directory.path().join("config");
        let booted = boot_runtime(
            &BootOptions {
                project_dir: project.clone(),
                force_new: true,
                app_version: "test".into(),
                config_dir: config_dir.clone(),
                work_root: directory.path().join("work"),
                audio: crate::AudioMode::Null,
                plugin_catalog: None,
            },
            &NonInteractivePrompter::default(),
        )
        .unwrap();
        let runtime = Arc::new(booted.runtime);
        let automation = AutomationServer::start(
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
        let api = Arc::new(
            booted
                .facade
                .agent_run_api(uuid::Uuid::new_v4(), "import test".into()),
        );
        let gate = Gate {
            api: Some(api.clone()),
            ..Gate::default()
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let (client_io, server_io) = tokio::io::duplex(32 * 1024);
                let server =
                    tokio::spawn(float_tools::FloatMcpServer::new(api.clone()).serve(server_io));
                let (reader, mut writer) = tokio::io::split(client_io);
                let mut responses = tokio::io::BufReader::new(reader).lines();
                let initialize = json!({"jsonrpc":"2.0", "id":1, "method":"initialize", "params":{
                    "protocolVersion":"2025-06-18", "capabilities":{},
                    "clientInfo":{"name":"import-contract", "version":"1"},
                }});
                writer
                    .write_all(format!("{initialize}\n").as_bytes())
                    .await
                    .unwrap();
                let initialized: Value = serde_json::from_str(
                    &tokio::time::timeout(Duration::from_secs(5), responses.next_line())
                        .await
                        .unwrap()
                        .unwrap()
                        .unwrap(),
                )
                .unwrap();
                assert!(initialized["result"].is_object(), "{initialized}");
                writer
                    .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
                    .await
                    .unwrap();
                let server = server.await.unwrap().unwrap();
                for (id, error, code, reason) in [
                    (
                        "busy",
                        EngineServiceError::GraphActivationNotAdmissible,
                        "busy",
                        "graph_activation_busy",
                    ),
                    (
                        "recover",
                        EngineServiceError::GraphActivationRecoveryRequired,
                        "internal",
                        "plugin_recovery_required",
                    ),
                    (
                        "restore",
                        EngineServiceError::ClapRestoreUnavailable,
                        "not_available",
                        "clap_restore_unavailable",
                    ),
                ] {
                    let expected = json!(float_tools::graph_activation_refusal(&error).unwrap());
                    runtime.agent_adapter().emit_import_progress_for_test(
                        id,
                        json!({
                            "job_id": id, "stage": "failed", "progress": 1.0,
                            "error": expected["message"], "tool_error": expected,
                        }),
                    );
                    let params = json!({"job_id": id});
                    let call = json!({"method":"get_import_status", "params":params});
                    let acp = gate
                        .call("get_import_status", params)
                        .structured_content
                        .unwrap();
                    let rpc = dispatch(&automation.context(), "agent_call", &call).unwrap();
                    let request = json!({"jsonrpc":"2.0", "id":id, "method":"tools/call", "params":{
                        "name":"agent_call", "arguments":call,
                    }});
                    writer
                        .write_all(format!("{request}\n").as_bytes())
                        .await
                        .unwrap();
                    let mcp: Value = serde_json::from_str(
                        &tokio::time::timeout(Duration::from_secs(5), responses.next_line())
                            .await
                            .unwrap()
                            .unwrap()
                            .unwrap(),
                    )
                    .unwrap();
                    assert_eq!(mcp["id"], id);
                    let mcp = &mcp["result"]["structuredContent"];
                    let mut jobs = super::super::jobs::Jobs::default();
                    jobs.observe("load_loop_into_track", None, &json!({"job_id":id}));
                    let waited = jobs.settle(&api);
                    assert_eq!(waited["settled"], true);
                    assert_eq!(waited["failed"], true);
                    for status in [&acp, &rpc, &mcp["result"], &waited["jobs"][0]["result"]] {
                        assert_eq!(status["status"], "failed");
                        assert_eq!(status["tool_error"]["code"], code);
                        assert_eq!(status["tool_error"]["details"]["reason"], reason);
                        assert_eq!(status["tool_error"]["details"]["commit_applied"], false);
                        assert_eq!(status["tool_error"], expected);
                    }
                }
                server.cancel().await.unwrap();
            });
        drop(automation);
        runtime.shutdown().unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn actual_http_mcp_stream_keeps_progress_and_final_result() {
        use float_core::PermissionLevel;
        use float_tools::{DraftStore, open_project_service};
        let dir = tempfile::tempdir().unwrap();
        let (service, runtime, _) =
            open_project_service(dir.path().join("wire.floatproj"), "wire-test").unwrap();
        drop(runtime);
        let api = Arc::new(ToolApi::new_with_draft_store(
            service,
            "wire-test",
            PermissionLevel::ReadOnly,
            None,
            DraftStore::default(),
        ));
        let gate = Arc::new(Mutex::new(Gate {
            api: Some(api.clone()),
            run_api: Some(api.clone()),
            ..Gate::default()
        }));
        let stop = CancellationToken::new();
        let config = serve(&api, gate.clone(), stop.clone()).await.unwrap();
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(40))
            .build()
            .unwrap();
        let url = config["url"].as_str().unwrap();
        let auth = config["headers"][0]["value"].as_str().unwrap();
        let request = |body: Value| {
            client
                .post(url)
                .header("Authorization", auth)
                .header("Accept", "application/json, text/event-stream")
                .json(&body)
        };
        let init = request(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"wire-regression","version":"1"}}})).send().await.unwrap();
        assert!(init.status().is_success());
        let session = init
            .headers()
            .get("mcp-session-id")
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        let _ = init.text().await.unwrap();
        let initialized = request(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .header("mcp-session-id", &session)
            .send()
            .await
            .unwrap();
        assert!(initialized.status().is_success());
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        // Lock only the dispatcher to simulate a long non-RT operation. The real
        // HTTP server, rmcp context/meta extraction and SSE transport remain live.
        let blocker = tokio::task::spawn_blocking(move || {
            let _guard = gate.lock().unwrap();
            let _ = started_tx.send(());
            std::thread::sleep(std::time::Duration::from_secs(22));
        });
        started_rx.await.unwrap();
        let response = request(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"get_capabilities","arguments":{},"_meta":{"progressToken":"wire-118"}}}))
            .header("mcp-session-id", &session).send().await.unwrap();
        assert!(response.status().is_success());
        let body = response.text().await.unwrap();
        blocker.await.unwrap();
        stop.cancel();
        let messages: Vec<Value> = body
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .filter_map(|data| serde_json::from_str(data.trim()).ok())
            .collect();
        let progress: Vec<_> = messages
            .iter()
            .filter(|v| v["method"] == "notifications/progress")
            .collect();
        assert!(
            progress.len() >= 2,
            "MCP stream lacked keep-alive progress: {body}"
        );
        assert!(
            progress
                .iter()
                .all(|p| p["params"]["progressToken"] == "wire-118")
        );
        assert!(
            progress[1]["params"]["progress"].as_f64().unwrap()
                > progress[0]["params"]["progress"].as_f64().unwrap()
        );
        let finals: Vec<_> = messages.iter().filter(|v| v["id"] == 2).collect();
        assert_eq!(finals.len(), 1, "one final response per actual call");
        assert!(
            finals[0].get("result").is_some(),
            "final tool result must remain available"
        );
    }
    use super::*;
    use std::time::Duration;

    #[tokio::test(start_paused = true)]
    async fn stalled_progress_transport_cannot_hide_a_finished_tool_result() {
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let worker = tokio::spawn(async move {
            release_rx.await.unwrap();
            Ok(CallToolResult::structured(json!({"finished":true})))
        });
        let caller = tokio::spawn(wait_for_tool_worker(
            worker,
            Some(ProgressToken(NumberOrString::Number(17))),
            Duration::from_secs(10),
            |_| std::future::pending::<Result<(), rmcp::ServiceError>>(),
        ));
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(10)).await;
        tokio::task::yield_now().await;
        release_tx.send(()).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(1), caller)
            .await
            .expect("finished worker must not wait for stalled progress transport")
            .unwrap()
            .unwrap();
        assert_eq!(result.structured_content.unwrap()["finished"], true);
    }

    #[tokio::test(start_paused = true)]
    async fn long_worker_emits_increasing_progress_and_returns_its_result() {
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let worker = tokio::task::spawn_blocking(move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            Ok(CallToolResult::structured(json!({"finished":true})))
        });
        tokio::task::spawn_blocking(move || started_rx.recv().unwrap())
            .await
            .unwrap();

        let token = ProgressToken(NumberOrString::String("request-17".into()));
        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let caller = tokio::spawn(async move {
            wait_for_tool_worker(
                worker,
                Some(token),
                Duration::from_secs(10),
                move |progress| {
                    let progress_tx = progress_tx.clone();
                    async move {
                        let _ = progress_tx.send(progress);
                        Ok(())
                    }
                },
            )
            .await
        });
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(10)).await;
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(10)).await;
        tokio::task::yield_now().await;
        let first = progress_rx.try_recv().expect("first progress notification");
        let second = progress_rx
            .try_recv()
            .expect("second progress notification");
        assert_eq!(
            first.progress_token,
            ProgressToken(NumberOrString::String("request-17".into()))
        );
        assert!(second.progress > first.progress);
        release_tx.send(()).unwrap();

        let result = caller.await.unwrap().unwrap();
        assert_eq!(result.structured_content.unwrap()["finished"], true);
    }

    #[tokio::test(start_paused = true)]
    async fn tokenless_calls_return_tool_errors_without_progress() {
        let worker = tokio::task::spawn_blocking(|| {
            Ok(CallToolResult::error(vec![Content::text(
                "tool rejected input",
            )]))
        });
        let sent = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = sent.clone();
        let result = wait_for_tool_worker(worker, None, Duration::from_millis(5), move |_| {
            count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            async { Ok(()) }
        })
        .await
        .unwrap();
        assert_eq!(result.is_error, Some(true));
        assert_eq!(
            result.content[0].as_text().unwrap().text,
            "tool rejected input"
        );
        assert_eq!(sent.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn worker_panic_becomes_a_single_internal_error() {
        let worker = tokio::task::spawn_blocking(|| -> Result<CallToolResult, ErrorData> {
            panic!("worker failed")
        });
        let error =
            wait_for_tool_worker(worker, None, Duration::from_secs(1), |_| async { Ok(()) })
                .await
                .unwrap_err();
        assert_eq!(error.message, "Tool worker failed");
    }

    #[tokio::test(start_paused = true)]
    async fn failed_progress_send_does_not_restart_or_cancel_the_worker() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker_calls = calls.clone();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let worker = tokio::task::spawn_blocking(move || {
            worker_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            Ok(CallToolResult::structured(json!({"finished":true})))
        });
        tokio::task::spawn_blocking(move || started_rx.recv().unwrap())
            .await
            .unwrap();

        let notifications = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let notify_calls = notifications.clone();
        let caller = tokio::spawn(async move {
            wait_for_tool_worker(
                worker,
                Some(ProgressToken(NumberOrString::Number(7))),
                Duration::from_secs(2),
                move |_| {
                    notify_calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    async { Err(rmcp::ServiceError::TransportClosed) }
                },
            )
            .await
        });
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(2)).await;
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(20)).await;
        tokio::task::yield_now().await;
        assert_eq!(notifications.load(std::sync::atomic::Ordering::Relaxed), 1);
        release_tx.send(()).unwrap();
        assert_eq!(
            caller.await.unwrap().unwrap().structured_content.unwrap()["finished"],
            true
        );
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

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
    #[test]
    fn stopped_turns_and_stale_edits_are_rejected_but_reversible_deletion_commits() {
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
        assert_eq!(required, ["expected_revision", "value"]);
        for field in ["parameter_id", "instance_id", "name"] {
            assert!(schema["properties"][field].is_object(), "missing {field}");
        }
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
        assert_ne!(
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
        let (project, revision) = api.current_project().unwrap();
        assert_eq!(revision, 2);
        assert!(project.track(track).is_none());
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
    fn vision_acp_reports_advanced_state_without_rewriting_measurement_revision() {
        let mut result = json!({"summary":{"revision":2}});
        annotate_revision(&mut result, 3);
        assert_eq!(result["summary"]["revision"], 2);
        assert_eq!(result["observed_revision"], 3);
        assert_eq!(result["state_changed_since_commit"], true);
        assert!(
            result["revision_hint"]
                .as_str()
                .unwrap()
                .contains("measurement")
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
    fn public_plugin_candidates_are_bounded_and_strip_paths_and_extra_fields() {
        let id = uuid::Uuid::from_u128(801);
        let mut candidates =
            vec![json!({"instance_id": "not-a-uuid", "plugin_name":"Invalid", "position":1})];
        candidates.extend((2..=40).map(|position| {
            json!({
                "instance_id":id, "plugin_name":"/Users/x/Private.component", "position":position,
                "bundle_path":"/Users/x/Private.component", "reason":"DEMO_ONLY"
            })
        }));
        let error = float_tools::ToolError::new(
            float_tools::ToolErrorCode::Validation,
            "Specify an instance.",
        )
        .with_detail("field", "instance_id")
        .with_detail("candidates", json!(candidates));
        let result = public_error(&error);
        let public = result["details"]["candidates"].as_array().unwrap();
        assert_eq!(public.len(), 31);
        assert_eq!(
            public[0],
            json!({"instance_id":id,"plugin_name":"[redacted plugin name]","position":2})
        );
        let text = result.to_string();
        assert!(!text.contains("/Users/x") && !text.contains("DEMO_ONLY"));
    }

    #[test]
    fn public_parameter_candidates_expose_ids_for_ambiguous_names() {
        let instance = uuid::Uuid::from_u128(802);
        let error = float_tools::ToolError::new(
            float_tools::ToolErrorCode::Validation,
            "Multiple parameters match this name. Use an exact parameter_id from the candidates.",
        )
        .with_detail("field", "name")
        .with_detail(
            "candidates",
            json!([
                {"id": format!("{instance}:7"), "name": "Threshold", "min": 0.0, "max": 1.0},
                {"id": format!("{instance}:9"), "name": "Threshold", "default": 0.5},
                {"id": "/Users/x/secret:1", "name": "Threshold"},
                {"id": format!("{instance}:11"), "name": "/Users/x/Private"}
            ]),
        );
        let result = public_error(&error);
        assert_eq!(
            result["details"]["candidates"],
            json!([
                {"parameter_id": format!("{instance}:7"), "name": "Threshold"},
                {"parameter_id": format!("{instance}:9"), "name": "Threshold"},
                {"parameter_id": format!("{instance}:11"), "name": "[redacted parameter name]"}
            ])
        );
        assert!(!result.to_string().contains("/Users/x"));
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
    fn unsupported_midi_destination_reaches_acp() {
        let error = float_tools::ToolError::new(
            float_tools::ToolErrorCode::PersistenceFailed,
            "MIDI export failed",
        )
        .with_detail("reason", "output_location_unsupported");
        assert_eq!(
            public_error(&error)["details"]["reason"],
            "output_location_unsupported"
        );
    }

    #[test]
    fn retryable_graph_refusal_reaches_acp() {
        let refusal = float_tools::graph_activation_refusal(
            &float_engine::EngineServiceError::GraphActivationNotAdmissible,
        )
        .unwrap();
        let result = public_error(&refusal);
        assert_eq!(result["code"], "busy");
        assert_eq!(result["details"]["reason"], "graph_activation_busy");
        assert_eq!(result["details"]["commit_applied"], false);
    }

    #[test]
    fn clap_restore_refusal_preserves_its_fixed_reason_in_acp() {
        let refusal = float_tools::graph_activation_refusal(
            &float_engine::EngineServiceError::ClapRestoreUnavailable,
        )
        .unwrap();
        let result = public_error(&refusal);
        assert_eq!(result["code"], "not_available");
        assert_eq!(result["details"]["reason"], "clap_restore_unavailable");
        assert_eq!(result["details"]["commit_applied"], false);
        assert_eq!(result, json!(refusal));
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
            "export_midi",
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
