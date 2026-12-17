//! Automation RPC: the full desktop command surface for coding agents and CI.
//!
//! Design: `docs/design/0081_agent_autonomous_verification.md` (layer 2).
//!
//! * Transport: Unix domain socket on Unix and authenticated loopback HTTP on Windows.
//!   Discovery file `<automation_dir>/automation.json` (mode 0600 on Unix) holds the available
//!   endpoint, per-launch bearer token, pid, and project path.
//! * Method names are identical to the Tauri command names in `commands.rs`; params use the
//!   same snake_case field names the command functions declare. `automation_contract.rs`
//!   asserts every Tauri command has a dispatch arm here.
//! * Permission: the RPC acts as the trusted UI (`ExecuteSafe`), as does authenticated external MCP. It therefore never leaves the local machine and always
//!   requires the launch token.
//!
//! Request  `{"id": <any>, "token": "…", "method": "<name>", "params": {…}}`
//! Response `{"id": <any>, "result": …}` | `{"id": <any>, "error": {"message": "…"}}`
//! Events   `{"event": "<name>", "payload": …}` after `{"method": "subscribe"}` on that connection.

use std::io::Write;
#[cfg(unix)]
use std::io::{BufRead, BufReader, Read};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(unix)]
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use axum::{
    Json, Router,
    extract::{Path as AxumPath, State},
    http::{HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use float_core::{ActionId, ActionSource, Batch, ClipId, InstanceId, MediaId, TrackId, TrackParam};
use float_engine::InjectedMidiEvent;
use float_tools::SampleRange;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::DesktopRuntime;
use crate::events::{BroadcastEvent, DynEventSink, EventBroadcaster, EventSink, FanOutSink};
use crate::facade::{DesktopFacade, MediaResolutionAction, TransportAction};
use crate::launch::LaunchArgs;

const MAX_RPC_LINE_BYTES: usize = 1024 * 1024;
#[cfg(unix)]
const MAX_SOCKET_CLIENTS: usize = 32;
#[cfg(unix)]
const SOCKET_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Discovery file name inside the automation directory.
pub const DISCOVERY_FILE: &str = "automation.json";

/// On-disk discovery data for one running automation server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutomationDiscovery {
    /// Absolute Unix socket path, empty when the platform uses HTTP only.
    pub socket_path: PathBuf,
    /// Per-launch bearer token required on every request.
    pub token: String,
    /// Process id of the runtime.
    pub pid: u32,
    /// Loopback HTTP base URL (`http://127.0.0.1:PORT`) when the HTTP shim is enabled.
    pub http_url: Option<String>,
    /// Project directory the runtime has open.
    pub project_dir: PathBuf,
}

/// Server configuration derived from launch flags.
#[derive(Clone)]
pub struct AutomationConfig {
    /// Directory for the socket discovery file (default `<project>/.floatdaw`).
    pub dir: PathBuf,
    /// Loopback HTTP port (`Some(0)` = ephemeral). `None` disables HTTP.
    pub http_port: Option<u16>,
    /// Project directory (for discovery metadata).
    pub project_dir: PathBuf,
    /// Directory holding `settings.json` (same one the runtime booted with).
    pub config_dir: PathBuf,
    /// Shell sink (e.g. the webview) that RPC-initiated progress events are mirrored to.
    pub mirror_sink: Option<Arc<dyn DynEventSink>>,
    /// Desktop shell handle used by GUI automation for native and detached editor windows.
    pub app_handle: Option<tauri::AppHandle>,
}

impl AutomationConfig {
    /// Mirrors RPC-initiated import/export progress into `sink` as well as RPC subscribers.
    pub fn with_mirror_sink(mut self, sink: Arc<dyn DynEventSink>) -> Self {
        self.mirror_sink = Some(sink);
        self
    }

    /// Enables GUI-only RPC operations that need the desktop window manager.
    pub fn with_app_handle(mut self, app: tauri::AppHandle) -> Self {
        self.app_handle = Some(app);
        self
    }

    /// Builds the configuration from parsed launch arguments and the open facade.
    pub fn from_launch(args: &LaunchArgs, facade: &DesktopFacade, config_dir: PathBuf) -> Self {
        let project_dir = facade.project_dir().to_path_buf();
        Self {
            dir: args
                .automation_dir
                .clone()
                .unwrap_or_else(|| project_dir.join(".floatdaw")),
            http_port: args.automation_http_port,
            project_dir,
            config_dir,
            mirror_sink: None,
            app_handle: None,
        }
    }
}

/// Shared state every connection and the HTTP shim dispatch against.
pub struct AutomationContext {
    runtime: Arc<DesktopRuntime>,
    events: EventBroadcaster,
    shutdown: AtomicBool,
    started: Instant,
    config_dir: PathBuf,
    secrets: crate::secrets::AiSecretManager,
    mirror_sink: Option<Arc<dyn DynEventSink>>,
    ai_provider: Arc<dyn crate::ai_provider::AiProvider>,
    ai_registry: crate::ai_provider::AiRequestRegistry,
    catalog: crate::plugin_catalog::PluginCatalogManager,
    app_handle: Option<tauri::AppHandle>,
}

impl AutomationContext {
    /// The facade all methods are routed through.
    pub fn facade(&self) -> &DesktopFacade {
        &self.runtime.facade
    }

    /// Whether an RPC client requested process shutdown.
    pub fn shutdown_requested(&self) -> bool {
        self.shutdown.load(Ordering::Relaxed)
    }

    /// Subscribes to backend events (revision, transport, import/export progress).
    pub fn subscribe(&self) -> std::sync::mpsc::Receiver<BroadcastEvent> {
        self.events.subscribe()
    }

    fn settings_path(&self) -> PathBuf {
        self.config_dir.join("settings.json")
    }

    /// Sink for RPC-initiated progress: subscribers plus the mirrored shell sink.
    fn progress_sink(&self) -> FanOutSink<EventBroadcaster> {
        FanOutSink::new(self.events.clone(), self.mirror_sink.clone())
    }

    /// Runs one provider future on a dedicated thread with its own Tokio runtime, so the
    /// call is safe from socket threads and from inside the HTTP server's runtime alike.
    fn block_on_ai<T: Send + 'static>(
        &self,
        future: impl std::future::Future<Output = T> + Send + 'static,
    ) -> Result<T, RpcError> {
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map(|runtime| runtime.block_on(future))
                })
                .join()
                .map_err(|_| RpcError::new("AI call panicked"))?
                .map_err(|error| RpcError::new(format!("AI runtime: {error}")))
        })
    }
}

/// One RPC request line.
#[cfg(unix)]
#[derive(Debug, Deserialize)]
struct Request {
    #[serde(default)]
    id: Value,
    #[serde(default)]
    token: Option<String>,
    method: String,
    #[serde(default)]
    params: Value,
}

/// Structured RPC error.
#[derive(Clone, Debug, Serialize)]
pub struct RpcError {
    /// Human-readable message (never includes secrets or internal paths beyond the project).
    pub message: String,
    /// Structured Tool API failure, preserved for machine clients when available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_error: Option<float_tools::ToolError>,
    /// Typed reason for a confirmation-required edit.
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub confirmation: Option<Box<crate::facade::EditConfirmationDetails>>,
}

impl RpcError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            tool_error: None,
            confirmation: None,
        }
    }

    fn from_edit(error: crate::facade::DesktopError) -> Self {
        Self {
            message: error.to_string(),
            tool_error: None,
            confirmation: error.edit_confirmation().map(Box::new),
        }
    }

    fn from_tool(error: float_tools::ToolError) -> Self {
        Self {
            message: error.to_string(),
            tool_error: Some(error),
            confirmation: None,
        }
    }
}

impl<E: std::fmt::Display> From<E> for RpcError {
    fn from(error: E) -> Self {
        Self::new(error.to_string())
    }
}

/// Result type of every dispatch arm.
pub type RpcResult = Result<Value, RpcError>;

/// Names of every method the dispatcher understands, for `describe` and the contract test.
pub const METHODS: &[&str] = &[
    // RPC-only helpers
    "ping",
    "describe",
    "get_command_schema",
    "subscribe",
    "shutdown",
    "capture_start",
    "capture_stop",
    "capture_status",
    "get_audio_runtime_metrics",
    "runtime_metrics",
    "wait_revision",
    "wait_transport",
    // Tauri command mirror (kept in sync by automation_contract.rs)
    "wait_until_ready",
    "get_startup_state",
    "list_project_templates",
    "list_partner_memory",
    "review_partner_memory",
    "create_startup_from_template",
    "create_project_from_template",
    "save_project_template",
    "get_project_storage",
    "convert_project_to_single_file",
    "open_plugin_editor",
    "close_plugin_editor",
    "transport_register",
    "transport_release",
    "transport_toggle",
    "get_plugin_editor_state",
    "get_plugin_editor_meters",
    "focus_drum_midi_clip",
    "preview_plugin_editor_parameter",
    "trigger_instrument_note",
    "load_instrument_sample",
    "load_factory_drum_kit",
    "load_factory_instrument",
    "clear_instrument_sample",
    "set_plugin_editor_parameter",
    "plugin_editor_setting",
    "set_plugin_editor_enabled",
    "set_plugin_editor_parameters",
    "get_plugin_catalog",
    "start_plugin_scan",
    "get_plugin_scan_status",
    "set_plugin_preferences",
    "choose_startup_project",
    "return_to_startup_hub",
    "open_musical_typing",
    "close_musical_typing",
    "musical_typing_input",
    "musical_typing_state",
    "get_recent_projects",
    "remove_recent_project",
    "apply_batch",
    "duplicate_tracks",
    "query_state",
    "get_plugin_bus_layouts",
    "transport_control",
    "save_project",
    "app_update_status",
    "check_app_update",
    "download_app_update",
    "apply_app_update",
    "undo",
    "redo",
    "confirm_destructive",
    "preview_track_param",
    "preview_automation_value",
    "reinstantiate_plugins",
    "subscribe_events",
    "import_media",
    "pick_audio_file",
    "pick_import_files",
    "inspect_import_files",
    "apply_import_tempo",
    "import_midi_file",
    "import_media_to_track",
    "import_media_new_track",
    "cancel_import",
    "create_midi_clip",
    "resolve_missing_media",
    "relink_missing_media",
    "query_peaks",
    "query_peaks_with_coverage",
    "query_track_meters",
    "query_master_meter",
    "query_gain_reduction_meters",
    "query_master_spectrum",
    "list_drafts",
    "list_action_registry",
    "edit_draft_plan",
    "propose_ai_batch",
    "retry_draft",
    "cancel_draft",
    "semantic_summary",
    "render_preview",
    "analyze_project",
    "compare_preview",
    "get_preview_audio",
    "clean_drafts",
    "refine_draft",
    "refine_ai_draft",
    "get_parameter_metadata",
    "adopt_draft",
    "reject_draft",
    "apply_internal_arrangement_batch",
    "approve_http_grant",
    "list_http_grants",
    "revoke_http_grant",
    "set_metronome",
    "export_audio",
    "export_midi",
    "cancel_export",
    "consolidate_clips",
    "recording_inputs",
    "arm_recording",
    "start_recording",
    "stop_recording",
    "inject_midi",
    "get_app_settings",
    "set_app_settings",
    "list_loop_library",
    "read_audio_preview",
    "search_loop_library",
    "get_loop_library_index_status",
    "inspect_loop_library_item",
    "refresh_loop_library_index",
    "reanalyze_loop_library",
    "get_loop_waveform",
    "get_embedding_model_status",
    "download_embedding_model",
    "add_loop_folder",
    "remove_loop_folder",
    "output_devices",
    "save_ai_secret",
    "delete_ai_secret",
    "has_ai_secret",
    "ai_secret_source",
    "save_jev_secret",
    "delete_jev_secret",
    "jev_secret_source",
    "chatgpt_plan_sign_in",
    "chatgpt_plan_cancel_sign_in",
    "chatgpt_plan_status",
    "chatgpt_plan_sign_out",
    "chatgpt_plan_acknowledge_welcome",
    "open_chatgpt_usage",
    "list_ai_models",
    "chat_ai",
    "acp_request",
    "agent_call",
    "get_agent_tools",
    "test_ai_provider",
    "mcp_endpoint_info",
    "cancel_ai_request",
    #[cfg(feature = "e2e")]
    "ui_health_enabled",
    #[cfg(feature = "e2e")]
    "frontend_log",
    #[cfg(feature = "e2e")]
    "report_ui_health",
];

/// Namespace of every transport ledger source that comes from the Automation RPC.
const AUTOMATION_SOURCE_PREFIX: &str = "automation:";

/// Internal boundary between Automation RPC and the transport toggle ledger: the only way an Automation
/// `source` param reaches `transport_register` / `transport_release` / `transport_toggle`.
///
/// The ledger identifies owners by string and gives `main` special reload semantics, while `native:*` and
/// `plugin-editor-<UUID>` are owned by the app's own windows and plugin editors. A caller-chosen name must
/// therefore never be passed through unchanged: it is always placed under [`AUTOMATION_SOURCE_PREFIX`]
/// (a name that already starts with it is prefixed again, so no input is an exception). The raw length is
/// checked on the borrowed param before anything is built, so the allocation is bounded by the ledger's
/// `MAX_SOURCE_LEN`. Empty or too long names are rejected here and leave the ledger untouched.
fn automation_transport_source(params: &Value) -> Result<String, RpcError> {
    let raw = match params.get("source") {
        None => return Err(RpcError::new("missing param \"source\"")),
        Some(Value::String(raw)) => raw,
        Some(other) => {
            return Err(RpcError::new(format!(
                "invalid param \"source\": expected a string, got {}",
                match other {
                    Value::Null => "null",
                    Value::Bool(_) => "a boolean",
                    Value::Number(_) => "a number",
                    Value::Array(_) => "an array",
                    _ => "an object",
                }
            )));
        }
    };
    let longest = crate::transport_toggle::MAX_SOURCE_LEN - AUTOMATION_SOURCE_PREFIX.len();
    if raw.is_empty() || raw.len() > longest {
        return Err(RpcError::new(format!(
            "invalid param \"source\": must be 1..={longest} bytes"
        )));
    }
    Ok(format!("{AUTOMATION_SOURCE_PREFIX}{raw}"))
}

fn param<T: serde::de::DeserializeOwned>(params: &Value, name: &str) -> Result<T, RpcError> {
    let value = params
        .get(name)
        .ok_or_else(|| RpcError::new(format!("missing param {name:?}")))?;
    serde_json::from_value(value.clone())
        .map_err(|error| RpcError::new(format!("invalid param {name:?}: {error}")))
}

fn param_opt<T: serde::de::DeserializeOwned>(
    params: &Value,
    name: &str,
) -> Result<Option<T>, RpcError> {
    match params.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|error| RpcError::new(format!("invalid param {name:?}: {error}"))),
    }
}

fn param_with_legacy_alias<T: serde::de::DeserializeOwned>(
    params: &Value,
    canonical: &str,
    legacy: &str,
) -> Result<T, RpcError> {
    match (params.get(canonical), params.get(legacy)) {
        (Some(value), Some(alias)) if value != alias => Err(RpcError::new(format!(
            "conflicting params {canonical:?} and {legacy:?}"
        ))),
        (None, Some(_)) => param(params, legacy),
        _ => param(params, canonical),
    }
}

fn duplicate_tracks_params(params: &Value) -> Result<(Vec<TrackId>, u64, bool), RpcError> {
    let include_clips =
        if params.get("include_clips").is_some() || params.get("includeClips").is_some() {
            param_with_legacy_alias(params, "include_clips", "includeClips")?
        } else {
            false
        };
    Ok((
        param_with_legacy_alias(params, "track_ids", "trackIds")?,
        param_with_legacy_alias(params, "base_revision", "baseRevision")?,
        include_clips,
    ))
}

fn history_move_params(params: &Value) -> Result<(bool, Option<u64>), RpcError> {
    // Missing optional fields preserve the legacy API; explicitly malformed values fail closed.
    let approve = params
        .get("approve")
        .map(|_| param(params, "approve"))
        .transpose()?
        .unwrap_or(false);
    let base_revision = if approve {
        Some(param(params, "base_revision")?)
    } else {
        params
            .get("base_revision")
            .map(|_| param(params, "base_revision"))
            .transpose()?
    };
    Ok((approve, base_revision))
}

fn ok<T: Serialize>(value: T) -> RpcResult {
    serde_json::to_value(value).map_err(RpcError::from)
}

fn method_params() -> Value {
    // Kept deliberately compact: the Tauri command signatures remain the type authority.
    let mut params = json!({
        "get_command_schema":["kind"],
        "apply_batch":["batch","source?","action_id?","base_revision?"],
        "transport_control":["action"], "capture_start":["path","sample_rate?"],
        "wait_revision":["min_revision","timeout_ms?"], "wait_transport":["playing","timeout_ms?"],
        "import_media":["path"], "import_media_to_track":["path","track_id","start_sample","job_id","stretch_factor?","base_revision?"],
        "import_media_new_track":["path","start_sample","job_id","stretch_factor?","base_revision?"], "export_audio":["config"], "cancel_export":[],
        "create_midi_clip":["track_id","clip_id","start_sample","bars"],
        "relink_missing_media":["media_id","path"],
        "inject_midi":["events"],
        "get_startup_state":[], "get_recent_projects":[],
        "get_plugin_bus_layouts":[],
        "choose_startup_project":["kind","path?"], "remove_recent_project":["path"],
        "list_project_templates":[],
        "get_plugin_editor_state":["instance_id","known_revision?","known_generation?"],
        "get_plugin_editor_meters":["instance_id"],
        "preview_automation_value":["target","value","end"],
        "preview_plugin_editor_parameter":["instance_id","param_id","value"],
        "trigger_instrument_note":["instance_id","note","velocity"],
        "load_instrument_sample":["instance_id","slot","path"],
        "load_factory_drum_kit":["instance_id"],
        "load_factory_instrument":["instance_id","instrument_id"],
        "clear_instrument_sample":["instance_id","slot"],
        "set_plugin_editor_parameters":["instance_id","parameters","base_revision"],
        "set_plugin_editor_parameter":["instance_id","param_id","value","base_revision"],
        "open_plugin_editor":["instance_id"], "close_plugin_editor":["instance_id"],
        "create_startup_from_template":["template_id","path?"],
        "create_project_from_template":["template_id","path"],
        "save_project_template":["name","description"],

        "get_plugin_catalog":[], "start_plugin_scan":[],
        "get_plugin_scan_status":[], "set_plugin_preferences":["preferences"]
    });
    params["apply_app_update"] = json!(["version"]);
    params["export_midi"] = json!([
        "output_path",
        "track_ids?",
        "include_muted?",
        "range_kind?",
        "overwrite?"
    ]);
    params["focus_drum_midi_clip"] = json!(["instance_id", "clip_id"]);
    params["plugin_editor_setting"] = json!(["instance_id", "base_revision", "request"]);
    params["set_plugin_editor_enabled"] = json!(["instance_id", "enabled", "base_revision"]);
    params["duplicate_tracks"] = json!(["track_ids", "base_revision", "include_clips?"]);
    params["confirm_destructive"] =
        json!(["batch", "approve", "source?", "action_id?", "base_revision"]);
    params["undo"] = json!(["approve?", "base_revision?"]);
    params["redo"] = json!(["approve?", "base_revision?"]);
    let object = params
        .as_object_mut()
        .expect("method params must be an object");
    object.insert("list_partner_memory".to_owned(), json!([]));
    object.insert(
        "review_partner_memory".to_owned(),
        json!(["id", "approve", "text?"]),
    );
    object.insert("get_project_storage".to_owned(), json!([]));
    object.insert(
        "inspect_import_files".to_owned(),
        json!(["paths", "anchor_sample"]),
    );
    object.insert(
        "apply_import_tempo".to_owned(),
        json!(["path", "anchor_sample"]),
    );
    object.insert(
        "import_midi_file".to_owned(),
        json!(["path", "track_id?", "start_sample"]),
    );
    object.insert("return_to_startup_hub".to_owned(), json!([]));
    object.insert("open_musical_typing".to_owned(), json!(["title"]));
    object.insert("close_musical_typing".to_owned(), json!([]));
    object.insert("musical_typing_input".to_owned(), json!(["input"]));
    object.insert("musical_typing_state".to_owned(), json!(["state"]));
    object.insert("transport_register".to_owned(), json!(["source"]));
    object.insert("transport_release".to_owned(), json!(["source", "ticket"]));
    object.insert(
        "transport_toggle".to_owned(),
        json!(["source", "request_id"]),
    );
    object.insert("convert_project_to_single_file".to_owned(), json!(["path"]));
    object.insert("list_loop_library".to_owned(), json!([]));
    object.insert("read_audio_preview".to_owned(), json!(["path"]));
    object.insert(
        "search_loop_library".to_owned(),
        json!(["query", "limit?", "filters?"]),
    );
    object.insert("get_loop_library_index_status".to_owned(), json!([]));
    object.insert("inspect_loop_library_item".to_owned(), json!(["id"]));
    object.insert("refresh_loop_library_index".to_owned(), json!([]));
    object.insert("reanalyze_loop_library".to_owned(), json!([]));
    object.insert("get_loop_waveform".to_owned(), json!(["path", "bins?"]));
    object.insert("get_embedding_model_status".to_owned(), json!([]));
    object.insert("download_embedding_model".to_owned(), json!([]));
    object.insert("add_loop_folder".to_owned(), json!(["folder"]));
    object.insert("remove_loop_folder".to_owned(), json!(["folder"]));
    object.insert(
        "list_ai_models".to_owned(),
        json!([
            "provider",
            "endpoint?",
            "timeout_seconds?",
            "test_secret?",
            "retry_credential?"
        ]),
    );
    object.insert("ai_secret_source".to_owned(), json!(["provider"]));
    object.insert(
        "save_jev_secret".to_owned(),
        json!(["secret", "session_only?"]),
    );
    object.insert("delete_jev_secret".to_owned(), json!([]));
    object.insert("jev_secret_source".to_owned(), json!([]));
    object.insert(
        "refine_ai_draft".to_owned(),
        json!([
            "parent_draft_id",
            "routing",
            "feedback",
            "request_id",
            "provider",
            "endpoint?",
            "model"
        ]),
    );
    params
}

/// Routes one method call. Pure with respect to transport: used by the socket loop, the
/// HTTP shim, and tests.
pub fn dispatch(ctx: &AutomationContext, method: &str, params: &Value) -> RpcResult {
    let facade = ctx.facade();
    match method {
        "ping" => ok(json!({
            "pong": true,
            "uptime_ms": ctx.started.elapsed().as_millis() as u64,
            "pid": std::process::id(),
        })),
        "describe" => ok(json!({
            "methods": METHODS,
            "params": method_params(),
            "command_schema_version": float_tools::COMMAND_SCHEMA_VERSION,
            "command_capabilities": float_core::COMMAND_KINDS.iter().copied()
                .map(float_core::command_capability).collect::<Vec<_>>(),
            "command_schema_method": "get_command_schema",
            "result_fields": {"shutdown": ["shutting_down", "unsaved_changes_discarded", "recovery_location_kind", "autosave_available"]},
            "project_dir": facade.project_dir(),
            "app_version": crate::headless::APP_VERSION,
        })),
        "get_command_schema" => {
            let kind: float_core::CommandKind = param(params, "kind")?;
            ok(json!({
                "command_schema_version": float_tools::COMMAND_SCHEMA_VERSION,
                "schema": float_tools::command_schema(kind)?,
            }))
        }
        "shutdown" => {
            let unsaved_changes_discarded = facade.has_unsaved_changes()?;
            let autosave_available =
                float_persist::latest_valid_autosave(facade.project_dir()).is_some();
            ctx.shutdown.store(true, Ordering::Relaxed);
            ok(json!({
                "shutting_down": true,
                "unsaved_changes_discarded": unsaved_changes_discarded,
                "recovery_location_kind": "project_autosave",
                "autosave_available": autosave_available,
            }))
        }
        "wait_until_ready" => ok(Value::Null),
        // A runtime-scoped RPC is already past the projectless hub handshake.
        // Only the native shell's startup query may acknowledge a visible hub.
        "get_startup_state" => ok(crate::StartupState {
            phase: crate::StartupPhase::Ready,
            non_interactive: true,
            error: None,
        }),
        "choose_startup_project" => Err(RpcError::new(
            "startup hub is no longer active after project runtime is ready",
        )),
        "return_to_startup_hub" => Err(RpcError::new(
            "returning to the project hub is unavailable in non-interactive mode",
        )),
        // Musical Typing is a keyboard window owned by the desktop shell and authorized by
        // its window label. Automation plays notes through `inject_midi` instead.
        "open_musical_typing"
        | "close_musical_typing"
        | "musical_typing_input"
        | "musical_typing_state" => Err(RpcError::new(
            "the Musical Typing window is unavailable in non-interactive mode; use inject_midi",
        )),
        "focus_drum_midi_clip" => Err(RpcError::new("clip focus is a graphical editor operation")),
        "open_plugin_editor" => {
            let app = ctx
                .app_handle
                .as_ref()
                .ok_or_else(|| RpcError::new("plugin editor windows require the desktop shell"))?;
            let instance = param(params, "instance_id")?;
            crate::plugin_editors::open(app, facade, instance)
                .map_err(RpcError::new)
                .and_then(|opened| {
                    serde_json::to_value(opened).map_err(|error| RpcError::new(error.to_string()))
                })
        }
        "close_plugin_editor" => {
            let app = ctx
                .app_handle
                .as_ref()
                .ok_or_else(|| RpcError::new("plugin editor windows require the desktop shell"))?;
            crate::plugin_editors::close(app, param(params, "instance_id")?)
                .map_err(RpcError::new)?;
            ok(Value::Null)
        }
        "get_plugin_editor_state" => ok(facade.plugin_editor_state_if_changed(
            param(params, "instance_id")?,
            param_opt(params, "known_revision")?,
            param_opt(params, "known_generation")?,
        )?),
        "get_plugin_editor_meters" => {
            ok(facade.plugin_editor_meters(param(params, "instance_id")?)?)
        }
        "preview_plugin_editor_parameter" => ok(facade.preview_plugin_editor_parameter(
            param(params, "instance_id")?,
            param(params, "param_id")?,
            param(params, "value")?,
        )?),
        "trigger_instrument_note" => ok(facade.trigger_instrument_note(
            param(params, "instance_id")?,
            param(params, "note")?,
            param(params, "velocity")?,
        )?),
        "load_instrument_sample" => {
            let slot: u32 = param(params, "slot")?;
            let path: String = param(params, "path")?;
            ok(facade.load_instrument_media(
                param(params, "instance_id")?,
                &[(slot, std::path::PathBuf::from(path))],
                "Load sample",
            )?)
        }
        "clear_instrument_sample" => {
            let slot: u32 = param(params, "slot")?;
            ok(facade.clear_instrument_media(
                param(params, "instance_id")?,
                slot,
                "Clear sample",
            )?)
        }
        "load_factory_drum_kit" => {
            let staged = crate::factory_kit::stage_drum_kit().map_err(RpcError::from)?;
            let result = facade.load_instrument_media(
                param(params, "instance_id")?,
                staged.assignments(),
                "Load factory kit",
            );
            drop(staged);
            ok(result?)
        }
        "load_factory_instrument" => {
            let id: String = param(params, "instrument_id")?;
            let staged = crate::factory_instruments::stage_factory_instrument(&id)
                .map_err(RpcError::from)?;
            let result = facade.load_instrument_zones(
                param(params, "instance_id")?,
                staged.assignments(),
                staged.parameters(),
                staged.clear_slots(),
                staged.label(),
            );
            drop(staged);
            ok(result?)
        }
        "plugin_editor_setting" => ok(crate::agent_plugin_presets::editor::execute(
            facade,
            &ctx.catalog.snapshot().plugins,
            &ctx.config_dir,
            param(params, "instance_id")?,
            param(params, "base_revision")?,
            param(params, "request")?,
        )?),
        "set_plugin_editor_enabled" => ok(facade.set_plugin_editor_enabled(
            param(params, "instance_id")?,
            param(params, "enabled")?,
            param(params, "base_revision")?,
        )?),
        "set_plugin_editor_parameters" => ok(facade.set_plugin_editor_parameters(
            param(params, "instance_id")?,
            param(params, "parameters")?,
            param(params, "base_revision")?,
        )?),
        "set_plugin_editor_parameter" => ok(facade.set_plugin_editor_parameter(
            param(params, "instance_id")?,
            param(params, "param_id")?,
            param(params, "value")?,
            param(params, "base_revision")?,
        )?),
        "list_project_templates" => ok(float_tools::list_project_templates(&ctx.config_dir)?),
        "list_partner_memory" => ok(crate::commands::list_partner_memory_in(&ctx.config_dir)),
        "review_partner_memory" => {
            let id: String = param(params, "id")?;
            let approve: bool = param(params, "approve")?;
            let text: Option<String> = param_opt(params, "text")?;
            ok(crate::commands::review_partner_memory_in(
                &ctx.config_dir,
                &id,
                approve,
                text.as_deref(),
            )?)
        }
        "create_startup_from_template" => Err(RpcError::new(
            "startup hub is not active; use create_project_from_template to create a separate project copy",
        )),
        "create_project_from_template" => {
            let id: String = param(params, "template_id")?;
            let path: PathBuf = param(params, "path")?;
            float_tools::create_project_from_template(
                &ctx.config_dir,
                &id,
                &path,
                crate::headless::APP_VERSION,
            )?;
            ok(json!({"path": path}))
        }
        "save_project_template" => ok(crate::commands::save_template_snapshot(
            &ctx.runtime,
            &ctx.config_dir,
            &param::<String>(params, "name")?,
            &param_opt::<String>(params, "description")?.unwrap_or_default(),
        )?),
        "get_project_storage" => ok(crate::commands::project_storage_json(facade)),
        "convert_project_to_single_file" => {
            let path: PathBuf = param(params, "path")?;
            facade.convert_to_single_file(&path)?;
            ok(json!({"cancelled": false, "path": path}))
        }
        "get_plugin_catalog" => {
            let settings = crate::settings::load_settings(&ctx.settings_path())?;
            ctx.catalog
                .restore_cache(&ctx.config_dir, &settings.plugins.disabled)?;
            ok(ctx.catalog.snapshot())
        }
        "get_plugin_scan_status" => ok(ctx.catalog.snapshot().status),
        "start_plugin_scan" => {
            let settings = crate::settings::load_settings(&ctx.settings_path())?;
            ctx.catalog
                .restore_cache(&ctx.config_dir, &settings.plugins.disabled)?;
            ctx.catalog.start_scan(&settings.plugins)?;
            ok(ctx.catalog.snapshot().status)
        }
        "set_plugin_preferences" => {
            let preferences: crate::settings::PluginSettings = param(params, "preferences")?;
            let settings_path = ctx.settings_path();
            crate::settings::update_settings(&settings_path, |settings| {
                settings.plugins = preferences;
                Ok(())
            })?;
            let settings = crate::settings::load_settings(&settings_path)?;
            ctx.catalog.apply_disabled(&settings.plugins.disabled)?;
            ok(Value::Null)
        }
        "get_recent_projects" => {
            let settings = crate::settings::load_settings(&ctx.settings_path())?;
            ok(settings
                .recent_projects
                .into_iter()
                .map(|entry| {
                    json!({
                        "path": entry.path,
                        "name": entry.name,
                        "last_opened_unix": entry.last_opened_unix,
                        "available": entry.path.exists(),
                    })
                })
                .collect::<Vec<_>>())
        }
        "remove_recent_project" => {
            let path: String = param(params, "path")?;
            let settings_path = ctx.settings_path();
            crate::settings::update_settings(&settings_path, |settings| {
                settings
                    .recent_projects
                    .retain(|entry| entry.path.to_string_lossy() != path);
                Ok(())
            })?;
            ok(Value::Null)
        }
        "capture_start" => ok(facade.agent_call(
            "capture_start".into(),
            json!({"path": param::<PathBuf>(params, "path")?, "sample_rate": param_opt::<u32>(params, "sample_rate")?}),
        )?),
        "capture_stop" => ok(facade.agent_call("capture_stop".into(), json!({}))?),
        "capture_status" => ok(facade.agent_call("capture_status".into(), json!({}))?),
        "wait_revision" => {
            let min_revision: u64 = param(params, "min_revision")?;
            let timeout_ms: u64 = param_opt(params, "timeout_ms")?.unwrap_or(5_000);
            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            loop {
                let revision = facade.revision()?;
                if revision >= min_revision {
                    return ok(json!({ "revision": revision }));
                }
                if Instant::now() >= deadline {
                    return Err(RpcError::new(format!(
                        "timed out waiting for revision >= {min_revision} (current {revision})"
                    )));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        "wait_transport" => {
            let projection = facade.ui_event_projection()?;
            let playing: bool = param(params, "playing")?;
            let timeout_ms: u64 = param_opt(params, "timeout_ms")?.unwrap_or(5_000);
            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            loop {
                let transport = facade.query_ui_transport(&projection);
                if transport.playing == playing {
                    return ok(transport);
                }
                if Instant::now() >= deadline {
                    return Err(RpcError::new("timed out waiting for transport state"));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        "get_audio_runtime_metrics" => ok(ctx.runtime.service().runtime_metrics()?),
        "runtime_metrics" => {
            let tap = ctx.runtime.service().output_tap();
            let metrics = ctx.runtime.service().runtime_metrics()?;
            let backend = facade
                .backend_status()
                .lock()
                .map_err(|_| RpcError::new("backend status unavailable"))?
                .clone();
            ok(json!({
                "revision": facade.revision()?,
                "engine": metrics,
                "backend": backend,
                "capture": {
                    "enabled": tap.is_enabled(),
                    "captured_samples": tap.captured_samples(),
                    "dropped_samples": tap.dropped_samples(),
                },
            }))
        }
        "duplicate_tracks" => {
            let (track_ids, base_revision, include_clips) = duplicate_tracks_params(params)?;
            ok(facade.duplicate_tracks(track_ids, base_revision, include_clips)?)
        }
        "apply_batch" => {
            let batch: Batch = param(params, "batch")?;
            let source: Option<ActionSource> = param_opt(params, "source")?;
            let action_id: Option<String> = param_opt(params, "action_id")?;
            let base_revision: Option<u64> = param_opt(params, "base_revision")?;
            ok(facade.apply_batch_with_metadata(
                batch,
                source.unwrap_or(ActionSource::Ui),
                action_id.map(ActionId::new),
                base_revision,
            ).map_err(RpcError::from_edit)?)
        }
        "confirm_destructive" => {
            let batch: Batch = param(params, "batch")?;
            // Fail closed: the GUI shows a native confirmation here, so automation must state
            // the decision explicitly instead of inheriting an implicit "yes".
            let approve: bool = param(params, "approve")?;
            let base_revision: u64 = param(params, "base_revision")?;
            if !approve {
                return ok(Value::Null);
            }
            let source: Option<ActionSource> = param_opt(params, "source")?;
            let action_id: Option<String> = param_opt(params, "action_id")?;
            ok(facade.apply_confirmed_destructive_with_metadata(
                batch,
                true,
                source.unwrap_or(ActionSource::Ui),
                action_id.map(ActionId::new),
                base_revision,
            )?)
        }
        "query_state" => ok(facade.query_state()?),
        "get_plugin_bus_layouts" => ok(facade.query_plugin_bus_layouts()?),
        "transport_control" => {
            let action: TransportAction = param(params, "action")?;
            ok(facade.transport_control(action)?)
        }
        // Automation clients name their own source, but the ledger only ever sees it inside the
        // `automation:` namespace, so it can never equal a window label or a native instance source.
        "transport_register" => {
            let source = automation_transport_source(params)?;
            ok(facade.transport_register(&source)?)
        }
        "transport_release" => {
            let source = automation_transport_source(params)?;
            let ticket: String = param(params, "ticket")?;
            ok(facade.transport_release(&source, &ticket)?)
        }
        "transport_toggle" => {
            let source = automation_transport_source(params)?;
            let request_id: String = param(params, "request_id")?;
            ok(facade.transport_toggle(&source, &request_id)?)
        }
        "save_project" => ok(facade.save_project()?),
        "app_update_status" => ok(crate::app_update::headless_status()),
        "check_app_update" | "download_app_update" | "apply_app_update" => {
            Err(RpcError::new("application updates require the interactive desktop"))
        }
        // `approve` defaults to false: a destructive history move returns the facade's
        // "requires explicit confirmation" error until the caller passes `approve: true`.
        // Unlike the native dialog command, automation only needs the approval scope;
        // the browser renders its localized confirmation from the structured error.
        "undo" => {
            let (approve, base_revision) = history_move_params(params)?;
            ok(match base_revision {
                Some(revision) => facade.undo_at_revision(revision, approve),
                None => facade.undo(approve),
            }.map_err(RpcError::from_edit)?)
        }
        "redo" => {
            let (approve, base_revision) = history_move_params(params)?;
            ok(match base_revision {
                Some(revision) => facade.redo_at_revision(revision, approve),
                None => facade.redo(approve),
            }.map_err(RpcError::from_edit)?)
        }
        "apply_internal_arrangement_batch" => {
            ok(facade.apply_internal_arrangement_batch(param(params, "batch")?)?)
        }
        "preview_automation_value" => ok(facade.preview_automation_value(param(params, "target")?, param(params, "value")?, param(params, "end")?).map_err(|error| error.to_string())?),
        "preview_track_param" => {
            let applied = facade.preview_track_param(
                param::<TrackId>(params, "track")?,
                param::<TrackParam>(params, "value")?,
            )?;
            if applied {
                ok(Value::Null)
            } else {
                Err(RpcError::new(
                    "track parameter is not previewable in the active graph",
                ))
            }
        }
        "reinstantiate_plugins" => {
            let instance_id: Option<InstanceId> = param_opt(params, "instance_id")?;
            ok(facade.reinstantiate_plugins(instance_id)?)
        }
        "subscribe_events" => ok(json!({"event_name":"float://event", "transport_hz":15})),
        "import_media" => {
            let path: String = param(params, "path")
                .map_err(|_| RpcError::new("unavailable in automation; pass path"))?;
            ok(facade.import_media_path(Path::new(&path))?)
        }
        "pick_audio_file" | "pick_import_files" => {
            Err(RpcError::new("unavailable in automation; pass path"))
        }
        "inspect_import_files" => ok(facade.inspect_import_files(
            &param::<Vec<String>>(params, "paths")?
                .into_iter()
                .map(std::path::PathBuf::from)
                .collect::<Vec<_>>(),
            param(params, "anchor_sample")?,
        )?),
        "apply_import_tempo" => ok(facade.apply_import_tempo(
            Path::new(&param::<String>(params, "path")?),
            param(params, "anchor_sample")?,
        )?),
        "import_midi_file" => ok(facade.import_midi_file(
            Path::new(&param::<String>(params, "path")?),
            param_opt::<TrackId>(params, "track_id")?,
            param(params, "start_sample")?,
        )?),
        "import_media_to_track" => ok(facade.import_media_at(
            ctx.progress_sink(),
            Path::new(&param::<String>(params, "path")?),
            Some(param(params, "track_id")?),
            param(params, "start_sample")?,
            param(params, "job_id")?,
            param_opt(params, "stretch_factor")?,
            param_opt(params, "base_revision")?,
        )?),
        "import_media_new_track" => ok(facade.import_media_at(
            ctx.progress_sink(),
            Path::new(&param::<String>(params, "path")?),
            None,
            param(params, "start_sample")?,
            param(params, "job_id")?,
            param_opt(params, "stretch_factor")?,
            param_opt(params, "base_revision")?,
        )?),
        "cancel_import" => {
            facade.cancel_import(&param::<String>(params, "job_id")?);
            ok(Value::Null)
        }
        "create_midi_clip" => ok(facade.create_midi_clip(
            param::<TrackId>(params, "track_id")?,
            param::<ClipId>(params, "clip_id")?,
            param(params, "start_sample")?,
            param(params, "bars")?,
        )?),
        "resolve_missing_media" => ok(facade.resolve_missing_media(
            param::<MediaId>(params, "media_id")?,
            param::<MediaResolutionAction>(params, "action")?,
        )?),
        "relink_missing_media" => {
            let path: String = param(params, "path")
                .map_err(|_| RpcError::new("unavailable in automation; pass path"))?;
            ok(facade.resolve_missing_media(
                param::<MediaId>(params, "media_id")?,
                MediaResolutionAction::Relink {
                    path: PathBuf::from(path),
                },
            )?)
        }
        "query_peaks" => ok(facade.query_peaks(
            param(params, "media_id")?,
            param(params, "channel")?,
            param(params, "start_frame")?,
            param(params, "end_frame")?,
            param(params, "bins")?,
        )?),
        "query_peaks_with_coverage" => ok(facade.query_peaks_with_coverage(
            param(params, "media_id")?,
            param(params, "channel")?,
            param(params, "start_frame")?,
            param(params, "end_frame")?,
            param(params, "bins")?,
        )?),
        "query_track_meters" => ok(facade.query_track_meters()?),
        "query_master_meter" => ok(facade.query_master_meter()?),
        "query_gain_reduction_meters" => ok(facade.query_gain_reduction_meters()?),
        "query_master_spectrum" => ok(facade.query_master_spectrum()?),
        "list_drafts" => ok(facade.list_drafts()?),
        "list_action_registry" => ok(facade.action_registry()),
        "edit_draft_plan" => ok(facade.edit_draft_plan(
            param(params, "draft_id")?,
            param(params, "enabled_command_indices")?,
            param(params, "strength")?,
        )?),
        "propose_ai_batch" => ok(facade.propose_ai_batch(param(params, "batch")?)?),
        "retry_draft" => ok(facade.retry_draft(param(params, "draft_id")?)?),
        "cancel_draft" => ok(facade.cancel_draft(param(params, "draft_id")?)?),
        "semantic_summary" => ok(facade.semantic_summary()?),
        "render_preview" => ok(facade.render_preview(param::<SampleRange>(params, "range")?)?),
        "analyze_project" => {
            ok(facade.analyze_project(param_opt::<SampleRange>(params, "range")?)?)
        }
        "compare_preview" => ok(facade.compare_preview(
            param(params, "draft_id")?,
            param_opt::<SampleRange>(params, "range")?,
        )?),
        "get_preview_audio" => {
            let target_str: String = param(params, "target")?;
            let target = match target_str.as_str() {
                "base" => float_tools::PreviewAudioTarget::Base,
                "proposed" => float_tools::PreviewAudioTarget::Proposed,
                other => {
                    return Err(RpcError::new(format!(
                        "Invalid preview audio target: {other}"
                    )));
                }
            };
            ok(facade.get_preview_audio(
                param(params, "draft_id")?,
                target,
                param_opt::<SampleRange>(params, "range")?,
            )?)
        }
        "clean_drafts" => ok(facade.clean_drafts()?),
        "refine_draft" => ok(facade.refine_draft(
            param(params, "parent_draft_id")?,
            param(params, "routing")?,
            param(params, "batch_delta")?,
            param(params, "rationale_ref")?,
        )?),
        "get_parameter_metadata" => ok(facade.parameter_metadata()?),
        "adopt_draft" => {
            let draft_id: Uuid = param(params, "draft_id")?;
            let approve: bool = param_opt(params, "approve")?.unwrap_or(false);
            if facade.draft_requires_confirmation(draft_id)? && !approve {
                return Err(RpcError::new(
                    "draft cannot be fully undone; pass approve: true to adopt it",
                ));
            }
            ok(facade.adopt_draft(draft_id, approve)?)
        }
        "reject_draft" => ok(facade.reject_draft(param(params, "draft_id")?)?),
        "set_metronome" => {
            facade.set_metronome(param(params, "enabled")?, param(params, "volume")?)?;
            ok(Value::Null)
        }
        "export_audio" => {
            facade.export_audio(ctx.progress_sink(), param(params, "config")?)?;
            ok(Value::Null)
        }
        "export_midi" => {
            let args = float_media::MidiExportArgs {
                output_path: param(params, "output_path")?,
                track_ids: param_opt(params, "track_ids")?,
                include_muted: param_opt(params, "include_muted")?.unwrap_or(false),
                range_kind: param_opt(params, "range_kind")?.unwrap_or_default(),
            };
            let overwrite = param_opt(params, "overwrite")?.unwrap_or(false);
            ok(facade.export_midi(&args, overwrite).map_err(|error| match error {
                crate::facade::DesktopError::Tool(tool) => RpcError::from_tool(tool),
                other => RpcError::new(other.to_string()),
            })?)
        }
        "cancel_export" => ok(facade.cancel_export()?),
        "consolidate_clips" => ok(facade.consolidate_clips(param(params, "clip_ids")?)?),
        "recording_inputs" => ok(facade.recording_inputs()?),
        "arm_recording" => ok(facade.arm_recording_with_channels(
            param_opt(params, "track")?,
            param_opt(params, "input_source")?,
            param(params, "count_in_bars")?,
            param_opt(params, "capture_channels")?.unwrap_or(1),
        )?),
        "start_recording" => ok(facade.start_recording()?),
        "stop_recording" => ok(facade.stop_recording()?),
        "inject_midi" => {
            ok(facade.inject_midi(param::<Vec<InjectedMidiEvent>>(params, "events")?)?)
        }
        "mcp_endpoint_info" => Ok(
            json!({"url": ctx.runtime.http.lock().ok().and_then(|h| h.as_ref().and_then(|s| s.address())).map(|a| format!("http://{a}/mcp")), "executable_path": std::env::current_exe().ok(), "project_path": facade.project_dir()}),
        ),
        "approve_http_grant" => {
            let label: String = param(params, "label")?;
            let (grant, token) = ctx.runtime.http_auth().issue_named_connection_token(label);
            ok(json!({ "grant": grant, "token": token }))
        }
        "list_http_grants" => ok(ctx.runtime.http_auth().grants()),
        "revoke_http_grant" => {
            let grant_id: String = param(params, "grant_id")?;
            ok(ctx.runtime.http_auth().revoke_grant(&grant_id))
        }
        "get_app_settings" => ok(crate::settings::load_settings(&ctx.settings_path())?),
        "set_app_settings" => {
            let settings: crate::settings::AppSettings = param(params, "settings")?;
            let apply_audio: bool = param_opt(params, "apply_audio")?.unwrap_or(false);
            crate::settings::validate_audio_settings(&settings.audio)?;
            if apply_audio {
                if let Some(audio_host) = ctx
                    .runtime
                    .audio
                    .lock()
                    .map_err(|_| RpcError::new("audio host lock poisoned"))?
                    .as_ref()
                {
                    audio_host.reconfigure(
                        settings.audio.output_device.clone(),
                        settings.audio.master_output,
                        settings.audio.sample_rate_for_project(
                            ctx.runtime
                                .service()
                                .snapshot()?
                                .project()
                                .meta()
                                .sample_rate(),
                        ),
                        settings.audio.buffer_size.unwrap_or(256),
                    )?;
                }
                let metronome_enabled = ctx.runtime.service().transport().is_metronome_enabled();
                facade.set_metronome(metronome_enabled, settings.audio.metronome_volume)?;
            }
            crate::settings::update_panel_settings(&ctx.settings_path(), &settings)?;
            ok(Value::Null)
        }
        "list_loop_library" => {
            let settings = crate::settings::load_settings(&ctx.settings_path())?;
            ok(crate::loop_search::list_approved_library(&settings))
        }
        "read_audio_preview" => {
            let path: String = param(params, "path")?;
            ok(crate::commands::read_audio_preview_bytes(std::path::Path::new(&path))
                .map_err(RpcError::new)?)
        }
        "search_loop_library" => {
            let query: String = param(params, "query")?;
            let limit: Option<usize> = param_opt(params, "limit")?;
            let settings_path = ctx.settings_path();
            let config_dir = settings_path.parent().ok_or_else(|| RpcError::new("settings path unavailable"))?;
            let filters: Option<crate::sample_musical::SampleFilters> = param_opt(params, "filters")?;
            ok(crate::loop_search::search_filtered(config_dir, &query, limit.unwrap_or(20), &filters.unwrap_or_default()).map_err(RpcError::new)?)
        }
        "get_loop_library_index_status" => {
            let settings_path = ctx.settings_path();
            let config_dir = settings_path.parent().ok_or_else(|| RpcError::new("settings path unavailable"))?;
            ok(crate::loop_search::get_loop_library_index_status(config_dir))
        }
        "inspect_loop_library_item" => {
            let id: String = param(params, "id")?;
            let settings_path = ctx.settings_path();
            let config_dir = settings_path.parent().ok_or_else(|| RpcError::new("settings path unavailable"))?;
            ok(crate::loop_search::inspect(config_dir, &id).map_err(RpcError::new)?)
        }
        "refresh_loop_library_index" => {
            let settings_path = ctx.settings_path();
            let config_dir = settings_path.parent().ok_or_else(|| RpcError::new("settings path unavailable"))?;
            ok(crate::loop_search::request_refresh(config_dir, true))
        }
        "reanalyze_loop_library" => {
            let settings_path = ctx.settings_path();
            let config_dir = settings_path.parent().ok_or_else(|| RpcError::new("settings path unavailable"))?;
            ok(crate::loop_search::request_reanalysis(config_dir))
        }
        "get_embedding_model_status" => {
            let settings_path = ctx.settings_path();
            let config_dir = settings_path.parent().ok_or_else(|| RpcError::new("settings path unavailable"))?;
            ok(crate::model_download::status(config_dir))
        }
        "download_embedding_model" => {
            let settings_path = ctx.settings_path();
            let config_dir = settings_path.parent().ok_or_else(|| RpcError::new("settings path unavailable"))?;
            ok(crate::model_download::start(config_dir).map_err(RpcError::new)?)
        }
        "get_loop_waveform" => {
            let path: String = param(params, "path")?;
            let bins: Option<u32> = param_opt(params, "bins")?;
            let settings = crate::settings::load_settings(&ctx.settings_path())?;
            ok(crate::loop_waveform::waveform(&settings, std::path::Path::new(&path), bins).map_err(RpcError::new)?)
        }
        "add_loop_folder" => {
            // The GUI opens a folder picker; automation passes the folder explicitly.
            let folder: PathBuf = param(params, "folder")
                .map_err(|_| RpcError::new("unavailable in automation; pass folder"))?;
            let path = ctx.settings_path();
            let changed = crate::settings::add_loop_folder(&path, folder)?;
            let settings = crate::settings::load_settings(&path)?;
            if let Some(config_dir) = path.parent() {
                crate::loop_search::refresh_after_folder_change(config_dir, changed);
            }
            ok(crate::loop_search::list_approved_library(&settings))
        }
        "remove_loop_folder" => {
            let folder: String = param(params, "folder")?;
            let path = ctx.settings_path();
            crate::settings::update_settings(&path, |settings| {
                settings
                    .library
                    .loop_folders
                    .retain(|candidate| candidate.to_string_lossy() != folder);
                Ok(())
            })?;
            let settings = crate::settings::load_settings(&path)?;
            if let Some(config_dir) = path.parent() { let _ = crate::loop_search::request_refresh(config_dir, true); }
            ok(crate::loop_search::list_approved_library(&settings))
        }
        "output_devices" => {
            use float_engine::AudioBackendAdapter;
            let mut backend = float_engine::CpalBackend::new();
            let devices = backend.enumerate_devices()?;
            ok(devices
                .into_iter()
                .map(|device| {
                    json!({
                        "id": device.id,
                        "name": device.name,
                        "is_default_output": device.is_default_output,
                    })
                })
                .collect::<Vec<_>>())
        }
        "chatgpt_plan_sign_in" => {
            let reconsent = param_opt(params, "reconsent")?.unwrap_or(false);
            ok(ctx.block_on_ai(crate::chatgpt_auth::sign_in(reconsent))??)
        }
        "chatgpt_plan_cancel_sign_in" => {
            crate::chatgpt_auth::cancel_sign_in();
            ok(Value::Null)
        }
        "chatgpt_plan_status" => {
            ok(ctx.block_on_ai(crate::chatgpt_auth::status())??)
        }
        "chatgpt_plan_sign_out" => {
            ok(ctx.block_on_ai(crate::chatgpt_auth::sign_out())??)
        }
        "chatgpt_plan_acknowledge_welcome" => {
            ok(ctx.block_on_ai(crate::chatgpt_auth::acknowledge_welcome())??)
        }
        "has_ai_secret" => {
            let provider: crate::ai_provider::AiProviderKind = param(params, "provider")?;
            ok(ctx.secrets.has_secret(&provider))
        }
        "ai_secret_source" => {
            let provider: crate::ai_provider::AiProviderKind = param(params, "provider")?;
            ok(ctx.secrets.secret_source(&provider))
        }
        "save_jev_secret" => {
            let secret: String = param(params, "secret")?;
            let session_only: bool = param_opt(params, "session_only")?.unwrap_or(true);
            if secret.trim().is_empty() {
                return Err(RpcError::new("Secret key cannot be empty"));
            }
            ctx.secrets.save_jev_secret(&secret, session_only)?;
            ok(Value::Null)
        }
        "delete_jev_secret" => {
            ctx.secrets.delete_jev_secret()?;
            ok(Value::Null)
        }
        "jev_secret_source" => ok(ctx.secrets.jev_secret_source()),
        "save_ai_secret" => {
            let provider: crate::ai_provider::AiProviderKind = param(params, "provider")?;
            let secret: String = param(params, "secret")?;
            let session_only: bool = param_opt(params, "session_only")?.unwrap_or(true);
            if secret.trim().is_empty() {
                return Err(RpcError::new("Secret key cannot be empty"));
            }
            ctx.secrets.save_secret(&provider, &secret, session_only)?;
            ok(Value::Null)
        }
        "delete_ai_secret" => {
            let provider: crate::ai_provider::AiProviderKind = param(params, "provider")?;
            ctx.secrets.delete_secret(&provider)?;
            ok(Value::Null)
        }
        "open_chatgpt_usage" => {
            ok(ctx.block_on_ai(crate::commands::open_chatgpt_usage())??)
        }
        "list_ai_models" => {
            let provider: crate::ai_provider::AiProviderKind = param(params, "provider")?;
            let endpoint: Option<String> = param_opt(params, "endpoint")?;
            let timeout_seconds: Option<u32> = param_opt(params, "timeout_seconds")?;
            let test_secret: Option<String> = param_opt(params, "test_secret")?;
            let retry_credential: bool = param_opt(params, "retry_credential")?.unwrap_or(false);
            let redacted = match test_secret {
                Some(secret) if matches!(provider, crate::ai_provider::AiProviderKind::OpenAiCompatible(_) | crate::ai_provider::AiProviderKind::AnthropicCompatible(_)) => Some(secret),
                Some(_) => return Err(RpcError::new("Temporary credentials are only allowed for compatible connections")),
                None if retry_credential => ctx.secrets.retry_provider_secret(&provider)?,
                None => ctx.secrets.read_secret(&provider)?,
            }.map(crate::secrets::RedactedSecret);
            let boundary = Arc::clone(&ctx.ai_provider);
            let models = ctx.block_on_ai(async move {
                boundary
                    .list_models(
                        &provider,
                        &endpoint.unwrap_or_default(),
                        redacted.as_ref(),
                        Duration::from_secs(u64::from(timeout_seconds.unwrap_or(30))),
                        false,
                    )
                    .await
            })??;
            ok(models)
        }
        "test_ai_provider" => {
            let provider: crate::ai_provider::AiProviderKind = param(params, "provider")?;
            let endpoint: Option<String> = param_opt(params, "endpoint")?;
            let model: Option<String> = param_opt(params, "model")?;
            let timeout_seconds: Option<u32> = param_opt(params, "timeout_seconds")?;
            let redacted = ctx
                .secrets
                .retry_provider_secret(&provider)?
                .map(crate::secrets::RedactedSecret);
            let boundary = Arc::clone(&ctx.ai_provider);
            let models = ctx.block_on_ai(async move {
                boundary
                    .list_models(
                        &provider,
                        &endpoint.unwrap_or_default(),
                        redacted.as_ref(),
                        Duration::from_secs(u64::from(timeout_seconds.unwrap_or(10))),
                        false,
                    )
                    .await
            })??;
            ok(match model {
                Some(model) if models.iter().any(|entry| entry.id == model) => {
                    format!("Successfully connected to provider. Model '{model}' is available.")
                }
                Some(model) => format!(
                    "Successfully connected, but model '{model}' was not found in the available list."
                ),
                None => "Successfully connected to provider and retrieved model list.".to_owned(),
            })
        }
        "get_agent_tools" => ok(facade.get_agent_tools()),
        "agent_call" => {
            let method = param(params, "method")?;
            let arguments = param(params, "params")?;
            let result = facade.agent_call(method, arguments).map_err(|error| match error {
                crate::facade::DesktopError::Tool(tool_error) => RpcError::from_tool(tool_error),
                other => RpcError::new(other.to_string()),
            })?;
            ok(result)
        }
        "acp_request" => {
            let request: crate::acp::Request = param(params, "request")?;
            let runtime = Arc::clone(&ctx.runtime);
            let facade = facade.clone();
            ok(ctx.block_on_ai(async move { runtime.acp.request(request, facade).await })??)
        }
        "chat_ai" => {
            let provider: crate::ai_provider::AiProviderKind = param(params, "provider")?;
            let model: String = param(params, "model")?;
            if model.trim().is_empty() {
                return Err(RpcError::new("Model ID must be provided"));
            }
            let raw_secret = ctx.secrets.read_secret(&provider)?;
            let request_id: String = param(params, "request_id")?;
            let endpoint: Option<String> = param_opt(params, "endpoint")?;
            let messages: Vec<crate::ai_provider::AiChatRole> = param(params, "messages")?;
            let _system_instruction: Option<String> = param_opt(params, "system_instruction")?;
            let _allow_proposal: Option<bool> = param_opt(params, "allow_proposal")?;
            let timeout_seconds: Option<u32> = param_opt(params, "timeout_seconds")?;
            let scope_track_id: Option<String> = param_opt(params, "scope_track_id")?;
            let scope_clip_id: Option<String> = param_opt(params, "scope_clip_id")?;
            let facade = facade.clone();
            let boundary = Arc::clone(&ctx.ai_provider);
            let registry = ctx.ai_registry.clone();
            let settings = crate::settings::load_settings(&ctx.settings_path())?;
            let provider_secret = raw_secret.clone().map(crate::secrets::RedactedSecret);
            let jev_secret = crate::jev_router::resolve_jev_secret(&settings.ai, || ctx.secrets.read_jev_secret())?;
            let provider_endpoint = endpoint.clone().unwrap_or_default();
            let config_dir = ctx.config_dir.clone();
            let event_sink = ctx.progress_sink();
            let log = crate::conversation_log::ConversationLog::chat(
                &config_dir,
                crate::conversation_log::Origin::Automation,
                &request_id,
                &provider,
                endpoint.as_deref(),
                &model,
                &messages,
                scope_track_id.as_deref(),
                scope_clip_id.as_deref(),
            );
            let result = ctx.block_on_ai(async move {
                let (generation, cancellation_token) = registry.register(request_id.clone());
                let _guard = crate::commands::UnregisterGuard {
                    registry: &registry,
                    request_id: &request_id,
                    generation,
                };
                // AI requests have no time limit; `timeout_seconds` is accepted and ignored.
                let _ = timeout_seconds;
                let deadline =
                    tokio::time::Instant::now() + crate::ai_provider::NO_AI_TIME_LIMIT;
                registry.with_current_request(&request_id, generation, || {
                    event_sink.emit_event(
                        "float://ai-progress",
                        json!({"request_id": request_id, "stage":"routing"}),
                    );
                });
                let route_timeout = crate::commands::remaining_ai_timeout(deadline)?;
                let route = tokio::select! {
                    route = crate::jev_router::route_prompt(
                        &messages,
                        facade.query_state().is_ok(),
                        scope_track_id.is_some(),
                        scope_clip_id.is_some(),
                        jev_secret
                            .as_ref()
                            .map(|secret| crate::jev_router::JevConfig {
                                endpoint: &settings.ai.jev_endpoint,
                                model: &settings.ai.jev_model,
                                secret,
                            }),
                        &*boundary,
                        &provider,
                        &provider_endpoint,
                        &model,
                        provider_secret.as_ref(),
                        route_timeout,
                    ) => route,
                    _ = cancellation_token.cancelled() => {
                        return Err("AI request was cancelled by user".to_owned());
                    }
                };
                let callback_cancellation_token = cancellation_token.clone();
                let on_text_delta = automation_text_delta_callback(
                    event_sink.clone(),
                    request_id.clone(),
                    registry.clone(),
                    generation,
                    callback_cancellation_token.clone(),
                );
                let on_progress = automation_ai_progress_callback(
                    event_sink,
                    request_id.clone(),
                    registry.clone(),
                    generation,
                    callback_cancellation_token,
                );
                crate::commands::chat_ai_core(
                    &facade,
                    &*boundary,
                    raw_secret,
                    cancellation_token,
                    provider,
                    endpoint,
                    model,
                    messages,
                    route,
                    Some(on_text_delta),
                    deadline,
                    scope_track_id,
                    scope_clip_id,
                    Some(on_progress),
                    jev_secret.map(|secret| crate::partner::JevSkillConfig {
                        endpoint: settings.ai.jev_endpoint.clone(),
                        model: settings.ai.jev_model.clone(),
                        secret,
                    }),
                    crate::partner::PartnerEnvironment {
                        config_dir: Some(config_dir),
                        reasoning: settings.ai.partner_reasoning,
                    },
                )
                .await
            });
            let result = result.map_err(|error| error.message).and_then(|result| result);
            log.finish(&result);
            ok(result?)
        }
        "refine_ai_draft" => {
            let parent_draft_id: uuid::Uuid = param(params, "parent_draft_id")?;
            let routing: float_core::RefineRouting = param(params, "routing")?;
            let feedback: String = param(params, "feedback")?;
            if feedback.trim().is_empty() {
                return Err(RpcError::new("Refine feedback must not be empty"));
            }
            let request_id: String = param(params, "request_id")?;
            let provider: crate::ai_provider::AiProviderKind = param(params, "provider")?;
            let endpoint: Option<String> = param_opt(params, "endpoint")?;
            let model: String = param(params, "model")?;
            if model.trim().is_empty() {
                return Err(RpcError::new("Model ID must be provided"));
            }
            let secret = ctx
                .secrets
                .read_secret(&provider)?
                .map(crate::secrets::RedactedSecret);
            let timeout = crate::ai_provider::NO_AI_TIME_LIMIT;
            let facade = facade.clone();
            let boundary = Arc::clone(&ctx.ai_provider);
            let registry = ctx.ai_registry.clone();
            let log = crate::conversation_log::ConversationLog::refine(
                &ctx.config_dir,
                crate::conversation_log::Origin::Automation,
                &request_id,
                &provider,
                endpoint.as_deref(),
                &model,
                parent_draft_id,
                &routing,
                &feedback,
            );
            let result = ctx.block_on_ai(async move {
                let (generation, cancellation_token) = registry.register(request_id.clone());
                let _guard = crate::commands::UnregisterGuard {
                    registry: &registry,
                    request_id: &request_id,
                    generation,
                };
                crate::commands::refine_ai_draft_core(
                    &facade,
                    &*boundary,
                    secret,
                    cancellation_token,
                    parent_draft_id,
                    routing,
                    feedback,
                    provider,
                    endpoint.unwrap_or_default(),
                    model,
                    timeout,
                    None,
                )
                .await
            });
            let result = result.map_err(|error| error.message).and_then(|result| result);
            log.finish_refine(&result);
            ok(result?)
        }
        "cancel_ai_request" => {
            let request_id: String = param(params, "request_id")?;
            ctx.ai_registry.cancel(&request_id);
            ok(Value::Null)
        }
        #[cfg(feature = "e2e")]
        "ui_health_enabled" => ok(true),
        #[cfg(feature = "e2e")]
        "frontend_log" | "report_ui_health" => Err(RpcError::new("not supported in automation")),
        other => Err(RpcError::new(format!("unknown method {other:?}"))),
    }
}

fn automation_ai_progress_callback(
    sink: FanOutSink<EventBroadcaster>,
    request_id: String,
    registry: crate::ai_provider::AiRequestRegistry,
    generation: u64,
    cancellation_token: tokio_util::sync::CancellationToken,
) -> crate::commands::AiProgressCallback {
    Arc::new(move |update| {
        if cancellation_token.is_cancelled() {
            return;
        }
        let mut payload = serde_json::to_value(update).unwrap_or_default();
        if let Some(object) = payload.as_object_mut() {
            object.insert("request_id".into(), json!(request_id));
        }
        registry.with_current_request(&request_id, generation, || {
            sink.emit_json("float://ai-progress", payload);
        });
    })
}

fn automation_text_delta_callback(
    sink: FanOutSink<EventBroadcaster>,
    request_id: String,
    registry: crate::ai_provider::AiRequestRegistry,
    generation: u64,
    cancellation_token: tokio_util::sync::CancellationToken,
) -> crate::ai_provider::TextDeltaCallback {
    Arc::new(move |delta| {
        if cancellation_token.is_cancelled() {
            return;
        }
        registry.with_current_request(&request_id, generation, || {
            sink.emit_event(
                "float://ai-text-delta",
                json!({"request_id": request_id, "delta": delta}),
            );
        });
    })
}

#[cfg(test)]
mod ai_progress_tests {
    use super::*;

    #[test]
    fn headless_ai_callbacks_emit_the_native_progress_and_text_payloads() {
        let broadcaster = EventBroadcaster::default();
        let events = broadcaster.subscribe();
        let sink = FanOutSink::new(broadcaster, None);
        let registry = crate::ai_provider::AiRequestRegistry::default();
        let (generation, _token) = registry.register("request-1".into());
        let progress = automation_ai_progress_callback(
            sink.clone(),
            "request-1".into(),
            registry.clone(),
            generation,
            tokio_util::sync::CancellationToken::new(),
        );
        progress(crate::commands::AiProgressUpdate {
            stage: "partner_plan_updated".into(),
            plan: Some(vec![crate::commands::AiProgressPlanStep {
                text: "Mix kick and bass".into(),
                status: "in_progress".into(),
            }]),
            summary: Some("Measure low frequencies first.".into()),
            detail: None,
        });
        let event = events.recv().unwrap();
        assert_eq!(event.event, "float://ai-progress");
        assert_eq!(event.payload["request_id"], "request-1");
        assert_eq!(event.payload["stage"], "partner_plan_updated");
        assert_eq!(event.payload["plan"][0]["text"], "Mix kick and bass");
        assert_eq!(event.payload["summary"], "Measure low frequencies first.");

        let text = automation_text_delta_callback(
            sink,
            "request-1".into(),
            registry,
            generation,
            tokio_util::sync::CancellationToken::new(),
        );
        text("A streamed answer".into());
        let event = events.recv().unwrap();
        assert_eq!(event.event, "float://ai-text-delta");
        assert_eq!(event.payload["request_id"], "request-1");
        assert_eq!(event.payload["delta"], "A streamed answer");
    }

    #[test]
    fn callbacks_from_replaced_request_id_do_not_emit_stale_events() {
        let broadcaster = EventBroadcaster::default();
        let events = broadcaster.subscribe();
        let sink = FanOutSink::new(broadcaster, None);
        let registry = crate::ai_provider::AiRequestRegistry::default();
        let (old_generation, old_registered_token) = registry.register("reused-id".into());
        let old_token_observer = old_registered_token.clone();
        // Keep the callbacks' cancellation check clear so this test proves that the
        // registry generation rejects stale events even during token cancellation races.
        let old_token = tokio_util::sync::CancellationToken::new();
        let old_progress = automation_ai_progress_callback(
            sink.clone(),
            "reused-id".into(),
            registry.clone(),
            old_generation,
            old_token.clone(),
        );
        let old_text = automation_text_delta_callback(
            sink.clone(),
            "reused-id".into(),
            registry.clone(),
            old_generation,
            old_token,
        );

        let (new_generation, new_token) = registry.register("reused-id".into());
        assert!(old_token_observer.is_cancelled());
        old_progress(crate::commands::AiProgressUpdate {
            stage: "stale".into(),
            plan: None,
            summary: None,
            detail: None,
        });
        old_text("stale text".into());
        assert!(events.try_recv().is_err());

        let new_progress = automation_ai_progress_callback(
            sink,
            "reused-id".into(),
            registry,
            new_generation,
            new_token,
        );
        new_progress(crate::commands::AiProgressUpdate {
            stage: "current".into(),
            plan: None,
            summary: None,
            detail: None,
        });
        let event = events.recv().unwrap();
        assert_eq!(event.payload["stage"], "current");
    }
}

/// Running automation server. Dropping it stops the accept loop and removes the discovery
/// file and socket.
pub struct AutomationServer {
    ctx: Arc<AutomationContext>,
    discovery: AutomationDiscovery,
    discovery_path: PathBuf,
    stop: Arc<AtomicBool>,
    #[cfg(unix)]
    accept_thread: Option<JoinHandle<()>>,
    _http: Option<AutomationHttpServer>,
}

/// Lifetime owner for the optional loopback HTTP compatibility endpoint.
struct AutomationHttpServer {
    runtime: tokio::runtime::Runtime,
    cancellation: tokio_util::sync::CancellationToken,
    join: tokio::task::JoinHandle<()>,
    address: std::net::SocketAddr,
    token: Arc<Mutex<String>>,
}

impl Drop for AutomationHttpServer {
    fn drop(&mut self) {
        self.cancellation.cancel();
        self.runtime.block_on(async {
            self.join.abort();
        });
    }
}

impl AutomationServer {
    /// Binds the socket, publishes discovery, and starts accepting clients.
    #[cfg(unix)]
    pub fn start(
        runtime: Arc<DesktopRuntime>,
        events: EventBroadcaster,
        config: AutomationConfig,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        use std::os::unix::fs::OpenOptionsExt;

        std::fs::create_dir_all(&config.dir)?;
        let socket_path = short_socket_path();
        let listener = UnixListener::bind(&socket_path)?;
        // Same-user only, like the discovery file: the token is the credential, the socket
        // mode keeps other local users from even reaching the token check.
        std::fs::set_permissions(
            &socket_path,
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o600),
        )?;
        listener.set_nonblocking(true)?;
        let catalog = runtime.catalog.clone();
        runtime
            .agent_adapter
            .set_event_sink(Arc::new(FanOutSink::new(
                events.clone(),
                config.mirror_sink.clone(),
            )));
        let ctx = Arc::new(AutomationContext {
            runtime,
            events,
            shutdown: AtomicBool::new(false),
            started: Instant::now(),
            config_dir: config.config_dir.clone(),
            secrets: crate::secrets::AiSecretManager::new(),
            mirror_sink: config.mirror_sink.clone(),
            ai_provider: Arc::new(crate::ai_provider::RealAiProvider),
            ai_registry: crate::ai_provider::AiRequestRegistry::new(),
            catalog,
            app_handle: config.app_handle.clone(),
        });
        let http = match config.http_port {
            Some(port) => Some(AutomationHttpServer::start(
                Arc::clone(&ctx),
                String::new(),
                port,
            )?),
            None => None,
        };
        let http_url = http.as_ref().map(|server| server.url());
        let discovery = AutomationDiscovery {
            socket_path: socket_path.clone(),
            token: Uuid::new_v4().to_string(),
            pid: std::process::id(),
            http_url,
            project_dir: config.project_dir.clone(),
        };
        if let Some(server) = http.as_ref() {
            server.set_token(discovery.token.clone());
        }
        let discovery_path = config.dir.join(DISCOVERY_FILE);
        let tmp = config
            .dir
            .join(format!("automation-{}.tmp", Uuid::new_v4()));
        {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .mode(0o600)
                .open(&tmp)?;
            serde_json::to_writer_pretty(&mut file, &discovery)?;
            file.write_all(b"\n")?;
            file.sync_all()?;
        }
        std::fs::rename(&tmp, &discovery_path)?;

        let stop = Arc::new(AtomicBool::new(false));
        let accept_ctx = Arc::clone(&ctx);
        let accept_stop = Arc::clone(&stop);
        let token = discovery.token.clone();
        let accept_thread = std::thread::Builder::new()
            .name("float-automation".to_owned())
            .spawn(move || accept_loop(listener, accept_stop, token, accept_ctx))?;
        Ok(Self {
            ctx,
            discovery,
            discovery_path,
            stop,
            accept_thread: Some(accept_thread),
            _http: http,
        })
    }

    /// Starts the loopback HTTP transport on Windows, where Unix sockets are unavailable.
    #[cfg(windows)]
    pub fn start(
        runtime: Arc<DesktopRuntime>,
        events: EventBroadcaster,
        config: AutomationConfig,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        std::fs::create_dir_all(&config.dir)?;
        let catalog = runtime.catalog.clone();
        runtime
            .agent_adapter
            .set_event_sink(Arc::new(FanOutSink::new(
                events.clone(),
                config.mirror_sink.clone(),
            )));
        let ctx = Arc::new(AutomationContext {
            runtime,
            events,
            shutdown: AtomicBool::new(false),
            started: Instant::now(),
            config_dir: config.config_dir.clone(),
            secrets: crate::secrets::AiSecretManager::new(),
            mirror_sink: config.mirror_sink.clone(),
            ai_provider: Arc::new(crate::ai_provider::RealAiProvider),
            ai_registry: crate::ai_provider::AiRequestRegistry::new(),
            catalog,
            app_handle: config.app_handle.clone(),
        });
        let http = AutomationHttpServer::start(
            Arc::clone(&ctx),
            String::new(),
            config.http_port.unwrap_or(0),
        )?;
        let discovery = AutomationDiscovery {
            socket_path: PathBuf::new(),
            token: Uuid::new_v4().to_string(),
            pid: std::process::id(),
            http_url: Some(http.url()),
            project_dir: config.project_dir,
        };
        http.set_token(discovery.token.clone());
        let discovery_path = config.dir.join(DISCOVERY_FILE);
        let tmp = config
            .dir
            .join(format!("automation-{}.tmp", Uuid::new_v4()));
        {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&tmp)?;
            serde_json::to_writer_pretty(&mut file, &discovery)?;
            file.write_all(b"\n")?;
            file.sync_all()?;
        }
        std::fs::rename(&tmp, &discovery_path)?;
        Ok(Self {
            ctx,
            discovery,
            discovery_path,
            stop: Arc::new(AtomicBool::new(false)),
            _http: Some(http),
        })
    }

    /// Discovery data published for clients.
    pub fn discovery(&self) -> &AutomationDiscovery {
        &self.discovery
    }

    /// Whether a client asked the process to exit.
    pub fn shutdown_requested(&self) -> bool {
        self.ctx.shutdown_requested()
    }

    /// Shared dispatch context (for the HTTP shim and tests).
    pub fn context(&self) -> Arc<AutomationContext> {
        Arc::clone(&self.ctx)
    }

    /// Removes the discovery file and socket now. Used by the GUI exit path, where managed
    /// state is not dropped before the process ends.
    pub fn remove_discovery(&self) {
        let _ = std::fs::remove_file(&self.discovery_path);
        let _ = std::fs::remove_file(&self.discovery.socket_path);
    }
}

impl AutomationHttpServer {
    fn start(
        ctx: Arc<AutomationContext>,
        token: String,
        port: u16,
    ) -> Result<Self, std::io::Error> {
        let runtime = tokio::runtime::Runtime::new()?;
        let cancellation = tokio_util::sync::CancellationToken::new();
        let cancellation_for_server = cancellation.clone();
        let token = Arc::new(Mutex::new(token));
        let state = HttpState {
            ctx,
            token: Arc::clone(&token),
        };
        let listener = runtime.block_on(tokio::net::TcpListener::bind((
            std::net::Ipv4Addr::LOCALHOST,
            port,
        )))?;
        let address = listener.local_addr()?;
        let join = runtime.spawn(async move {
            let app = Router::new()
                .route(
                    "/invoke/{method}",
                    post(http_invoke).options(http_preflight),
                )
                .route("/events", get(http_events).options(http_preflight))
                .layer(axum::extract::DefaultBodyLimit::max(MAX_RPC_LINE_BYTES))
                .with_state(state);
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(cancellation_for_server.cancelled_owned())
                .await;
        });
        Ok(Self {
            runtime,
            cancellation,
            join,
            address,
            token,
        })
    }

    fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    fn set_token(&self, token: String) {
        if let Ok(mut current) = self.token.lock() {
            *current = token;
        }
    }
}

#[derive(Clone)]
struct HttpState {
    ctx: Arc<AutomationContext>,
    token: Arc<Mutex<String>>,
}

async fn http_invoke(
    AxumPath(method): AxumPath<String>,
    State(state): State<HttpState>,
    headers: HeaderMap,
    Json(params): Json<Value>,
) -> Response {
    if !http_authorized(&headers, &state.token) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error":{"message":"invalid or missing token"}})),
        )
            .into_response();
    }
    let context = Arc::clone(&state.ctx);
    let body = match tokio::task::spawn_blocking(move || dispatch(&context, &method, &params)).await
    {
        Ok(Ok(result)) => json!({"result":result}),
        Ok(Err(error)) => json!({"error":error}),
        Err(error) => json!({"error":{"message":format!("request worker failed: {error}")}}),
    };
    with_cors(Json(body).into_response())
}

async fn http_events(State(state): State<HttpState>, headers: HeaderMap) -> Response {
    if !http_authorized(&headers, &state.token) {
        return (StatusCode::UNAUTHORIZED, "invalid or missing token").into_response();
    }
    // Bridge the std mpsc subscriber into an async body: a blocking thread forwards each event
    // as one SSE frame; a 15 s keep-alive comment lets proxies and clients detect dead streams.
    let receiver = state.ctx.subscribe();
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<String, std::io::Error>>(256);
    std::thread::Builder::new()
        .name("float-automation-sse".to_owned())
        .spawn(move || {
            if tx.blocking_send(Ok(": connected\n\n".to_owned())).is_err() {
                return;
            }
            loop {
                match receiver.recv_timeout(Duration::from_secs(15)) {
                    Ok(event) => {
                        let frame = match serde_json::to_string(&json!({
                            "event": event.event,
                            "payload": event.payload,
                        })) {
                            Ok(data) => format!("data: {data}\n\n"),
                            Err(_) => continue,
                        };
                        if tx.blocking_send(Ok(frame)).is_err() {
                            return;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        if tx.blocking_send(Ok(": keep-alive\n\n".to_owned())).is_err() {
                            return;
                        }
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
        })
        .ok();
    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    let mut response = Response::new(axum::body::Body::from_stream(stream));
    *response.status_mut() = StatusCode::OK;
    response.headers_mut().insert(
        "content-type",
        HeaderValue::from_static("text/event-stream"),
    );
    response
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-cache"));
    with_cors(response)
}

/// CORS preflight for the browser IPC shim (`POST` with `Authorization` triggers one).
async fn http_preflight() -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    response.headers_mut().insert(
        "access-control-allow-methods",
        HeaderValue::from_static("GET, POST, OPTIONS"),
    );
    response
        .headers_mut()
        .insert("access-control-max-age", HeaderValue::from_static("600"));
    with_cors(response)
}

fn http_authorized(headers: &HeaderMap, token: &Arc<Mutex<String>>) -> bool {
    headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|candidate| {
            token
                .lock()
                .is_ok_and(|expected| candidate == expected.as_str())
        })
}

fn with_cors(mut response: Response) -> Response {
    // Loopback only: the shim runs from a Vite dev server on 127.0.0.1/localhost, and the
    // bearer token (never exposed to other origins) is the actual access control.
    response
        .headers_mut()
        .insert("access-control-allow-origin", HeaderValue::from_static("*"));
    response.headers_mut().insert(
        "access-control-allow-headers",
        HeaderValue::from_static("authorization, content-type"),
    );
    response
}

impl Drop for AutomationServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        #[cfg(unix)]
        {
            if let Some(thread) = self.accept_thread.take() {
                let _ = thread.join();
            }
            let _ = std::fs::remove_file(&self.discovery.socket_path);
        }
        let _ = std::fs::remove_file(&self.discovery_path);
    }
}

/// Unix socket paths are limited to ~104 bytes on macOS; `temp_dir()` there is already long,
/// so fall back to `/tmp` with a short random name when needed.
#[cfg(unix)]
fn short_socket_path() -> PathBuf {
    let name = format!("fa-{}.sock", &Uuid::new_v4().simple().to_string()[..12]);
    let candidate = std::env::temp_dir().join(&name);
    if candidate.as_os_str().len() < 90 {
        candidate
    } else {
        PathBuf::from("/tmp").join(name)
    }
}

#[cfg(unix)]
fn accept_loop(
    listener: UnixListener,
    stop: Arc<AtomicBool>,
    token: String,
    ctx: Arc<AutomationContext>,
) {
    let active_clients = Arc::new(AtomicUsize::new(0));
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                // Accepted sockets inherit the listener's non-blocking flag on some platforms;
                // per-connection threads want blocking reads.
                if stream.set_nonblocking(false).is_err() {
                    continue;
                }
                if stream.set_read_timeout(Some(SOCKET_READ_TIMEOUT)).is_err() {
                    continue;
                }
                if active_clients.fetch_add(1, Ordering::AcqRel) >= MAX_SOCKET_CLIENTS {
                    active_clients.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                let ctx = Arc::clone(&ctx);
                let token = token.clone();
                let stop = Arc::clone(&stop);
                let clients = Arc::clone(&active_clients);
                let spawn = std::thread::Builder::new()
                    .name("float-automation-client".to_owned())
                    .spawn(move || {
                        handle_client(stream, &token, ctx, stop);
                        clients.fetch_sub(1, Ordering::AcqRel);
                    });
                if spawn.is_err() {
                    active_clients.fetch_sub(1, Ordering::AcqRel);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

#[cfg(unix)]
fn write_line(stream: &Mutex<UnixStream>, value: &Value) -> bool {
    let Ok(mut stream) = stream.lock() else {
        return false;
    };
    // JSON serialization emits many tiny writes. Buffer them before entering
    // the kernel, then explicitly flush the complete newline-delimited frame.
    let mut buffered = std::io::BufWriter::new(&mut *stream);
    serde_json::to_writer(&mut buffered, value).is_ok()
        && buffered.write_all(b"\n").is_ok()
        && buffered.flush().is_ok()
}

#[cfg(unix)]
fn handle_client(
    stream: UnixStream,
    token: &str,
    ctx: Arc<AutomationContext>,
    stop: Arc<AtomicBool>,
) {
    let Ok(reader) = stream.try_clone() else {
        return;
    };
    let writer = Arc::new(Mutex::new(stream));
    let mut subscribed = false;
    let mut reader = BufReader::new(reader);
    loop {
        let mut line = String::new();
        let read = (&mut reader)
            .take((MAX_RPC_LINE_BYTES + 1) as u64)
            .read_line(&mut line);
        let Ok(read) = read else { break };
        if read == 0 {
            break;
        }
        if line.len() > MAX_RPC_LINE_BYTES || !line.ends_with('\n') {
            let _ = write_line(
                &writer,
                &json!({ "id": Value::Null, "error": RpcError::new("request line exceeds the limit or timed out") }),
            );
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        let request: Request = match serde_json::from_str(&line) {
            Ok(request) => request,
            Err(error) => {
                let _ = write_line(
                    &writer,
                    &json!({ "id": Value::Null, "error": RpcError::new(format!("invalid request: {error}")) }),
                );
                continue;
            }
        };
        if request.token.as_deref() != Some(token) {
            let _ = write_line(
                &writer,
                &json!({ "id": request.id, "error": RpcError::new("invalid or missing token") }),
            );
            continue;
        }
        if request.method == "subscribe" {
            if !subscribed {
                subscribed = true;
                let receiver = ctx.subscribe();
                let writer = Arc::clone(&writer);
                let stop = Arc::clone(&stop);
                let _ = std::thread::Builder::new()
                    .name("float-automation-events".to_owned())
                    .spawn(move || {
                        while !stop.load(Ordering::Relaxed) {
                            match receiver.recv_timeout(Duration::from_millis(100)) {
                                Ok(event) => {
                                    if !write_line(
                                        &writer,
                                        &json!({ "event": event.event, "payload": event.payload }),
                                    ) {
                                        break;
                                    }
                                }
                                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                            }
                        }
                    });
            }
            let _ = write_line(
                &writer,
                &json!({ "id": request.id, "result": { "subscribed": true } }),
            );
            continue;
        }
        let response = match dispatch(&ctx, &request.method, &request.params) {
            Ok(result) => json!({ "id": request.id, "result": result }),
            Err(error) => json!({ "id": request.id, "error": error }),
        };
        if !write_line(&writer, &response) {
            break;
        }
    }
}

/// Reads the discovery file for a project (client side).
pub fn read_discovery(automation_dir: &Path) -> Result<AutomationDiscovery, std::io::Error> {
    let text = std::fs::read_to_string(automation_dir.join(DISCOVERY_FILE))?;
    serde_json::from_str(&text).map_err(std::io::Error::other)
}

#[cfg(all(test, unix))]
mod framing_tests {
    use super::*;

    #[test]
    fn buffered_rpc_frames_are_complete_and_flushed_without_closing_the_connection() {
        let (writer, reader) = UnixStream::pair().unwrap();
        reader
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let large = json!({"id": 1, "result": "notes".repeat(200_000)});
        let expected = large.clone();
        let receive = std::thread::spawn(move || {
            let mut reader = BufReader::new(reader);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), expected);
            line.clear();
            reader.read_line(&mut line).unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&line).unwrap(),
                json!({"id": 2, "result": true})
            );
        });
        let writer = Mutex::new(writer);
        assert!(write_line(&writer, &large));
        assert!(write_line(&writer, &json!({"id": 2, "result": true})));
        // Keep the socket open: success must come from an explicit frame flush.
        receive.join().unwrap();
    }
}

#[cfg(test)]
mod method_params_tests {
    use super::*;

    #[test]
    fn describe_duplicate_tracks_requires_snake_case_revision_and_selection() {
        assert!(METHODS.contains(&"duplicate_tracks"));
        assert_eq!(
            method_params()["duplicate_tracks"],
            json!(["track_ids", "base_revision", "include_clips?"])
        );
    }

    #[test]
    fn describe_publishes_loop_library_parameter_contracts() {
        let params = method_params();
        let expected = [
            ("list_loop_library", json!([])),
            (
                "search_loop_library",
                json!(["query", "limit?", "filters?"]),
            ),
            ("get_loop_library_index_status", json!([])),
            ("inspect_loop_library_item", json!(["id"])),
            ("refresh_loop_library_index", json!([])),
            ("add_loop_folder", json!(["folder"])),
            ("remove_loop_folder", json!(["folder"])),
        ];

        for (method, contract) in expected {
            assert!(METHODS.contains(&method), "{method} must be discoverable");
            assert_eq!(params[method], contract, "incorrect params for {method}");
        }
    }
}

#[cfg(test)]
#[path = "../tests/automation_remote/params.rs"]
mod remote_param_contract_tests;
