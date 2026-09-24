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
//! * Permission: the RPC acts as the trusted UI (`ExecuteSafe`), unlike the external MCP
//!   bridge (`ProposeOnly`). It therefore never leaves the local machine and always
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
use float_core::{ActionId, ActionSource, Batch, ClipId, MediaId, TrackId, TrackParam};
use float_engine::{InjectedMidiEvent, OutputCaptureReport, OutputCaptureSession};
use float_tools::SampleRange;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::DesktopRuntime;
use crate::events::{BroadcastEvent, DynEventSink, EventBroadcaster, FanOutSink};
use crate::facade::{DesktopFacade, MediaResolutionAction, TransportAction};
use crate::launch::LaunchArgs;

const MAX_RPC_LINE_BYTES: usize = 1024 * 1024;
const MAX_SOCKET_CLIENTS: usize = 32;
/// A request line that stops making progress for this long closes the connection.
const SOCKET_READ_TIMEOUT: Duration = Duration::from_secs(10);
/// How often a connection blocked in `read` re-checks the stop flag. An idle connection
/// (no partial request buffered) stays open indefinitely, so a client may pause between
/// requests, e.g. `capture_start`, sleep N seconds, `capture_stop`.
#[cfg(unix)]
const SOCKET_POLL_INTERVAL: Duration = Duration::from_millis(250);
/// Upper bound for `wait_revision` / `wait_transport`, so a huge `timeout_ms` cannot
/// overflow the deadline arithmetic.
const MAX_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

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
    /// Process state shared with the webview commands when both shells run in one process.
    pub shared: Option<SharedShellState>,
}

/// State the Tauri shell manages that the automation RPC must operate on too, rather than on
/// private copies: session-only credentials, cancellable AI requests, and the plug-in catalog.
#[derive(Clone)]
pub struct SharedShellState {
    /// Credential manager used by the webview commands.
    pub secrets: crate::secrets::AiSecretManager,
    /// In-flight AI request registry used by the webview commands.
    pub ai_registry: crate::ai_provider::AiRequestRegistry,
    /// App-level plug-in catalog used by the webview commands.
    pub catalog: crate::plugin_catalog::PluginCatalogManager,
}

impl Default for SharedShellState {
    fn default() -> Self {
        Self {
            secrets: crate::secrets::AiSecretManager::new(),
            ai_registry: crate::ai_provider::AiRequestRegistry::new(),
            catalog: crate::plugin_catalog::PluginCatalogManager::default(),
        }
    }
}

impl AutomationConfig {
    /// Mirrors RPC-initiated import/export progress into `sink` as well as RPC subscribers.
    pub fn with_mirror_sink(mut self, sink: Arc<dyn DynEventSink>) -> Self {
        self.mirror_sink = Some(sink);
        self
    }

    /// Makes the RPC operate on the shell's credentials, AI requests, and plug-in catalog.
    pub fn with_shared_state(mut self, shared: SharedShellState) -> Self {
        self.shared = Some(shared);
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
            shared: None,
        }
    }
}

/// Shared state every connection and the HTTP shim dispatch against.
pub struct AutomationContext {
    runtime: Arc<DesktopRuntime>,
    events: EventBroadcaster,
    capture: Mutex<Option<OutputCaptureSession>>,
    shutdown: AtomicBool,
    started: Instant,
    config_dir: PathBuf,
    secrets: crate::secrets::AiSecretManager,
    mirror_sink: Option<Arc<dyn DynEventSink>>,
    ai_provider: Arc<dyn crate::ai_provider::AiProvider>,
    ai_registry: crate::ai_provider::AiRequestRegistry,
    catalog: crate::plugin_catalog::PluginCatalogManager,
}

impl AutomationContext {
    fn new(
        runtime: Arc<DesktopRuntime>,
        events: EventBroadcaster,
        config: &AutomationConfig,
    ) -> Self {
        let shared = config.shared.clone().unwrap_or_default();
        Self {
            runtime,
            events,
            capture: Mutex::new(None),
            shutdown: AtomicBool::new(false),
            started: Instant::now(),
            config_dir: config.config_dir.clone(),
            secrets: shared.secrets,
            mirror_sink: config.mirror_sink.clone(),
            ai_provider: Arc::new(crate::ai_provider::RealAiProvider),
            ai_registry: shared.ai_registry,
            catalog: shared.catalog,
        }
    }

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
}

impl RpcError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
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
    "subscribe",
    "shutdown",
    "capture_start",
    "capture_stop",
    "capture_status",
    "runtime_metrics",
    "wait_revision",
    "wait_transport",
    // Tauri command mirror (kept in sync by automation_contract.rs)
    "wait_until_ready",
    "get_startup_state",
    "list_project_templates",
    "create_startup_from_template",
    "create_project_from_template",
    "save_project_template",
    "open_plugin_editor",
    "close_plugin_editor",
    "get_plugin_editor_state",
    "get_plugin_editor_meters",
    "preview_plugin_editor_parameter",
    "trigger_instrument_note",
    "load_instrument_sample",
    "load_factory_drum_kit",
    "load_factory_instrument",
    "clear_instrument_sample",
    "set_plugin_editor_parameter",
    "set_plugin_editor_parameters",
    "get_plugin_catalog",
    "start_plugin_scan",
    "get_plugin_scan_status",
    "set_plugin_preferences",
    "choose_startup_project",
    "get_recent_projects",
    "remove_recent_project",
    "apply_batch",
    "query_state",
    "get_plugin_bus_layouts",
    "transport_control",
    "save_project",
    "undo",
    "redo",
    "confirm_destructive",
    "preview_track_param",
    "reinstantiate_plugins",
    "subscribe_events",
    "import_media",
    "pick_audio_file",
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
    "list_ai_models",
    "chat_ai",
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

/// Deadline for a `wait_*` method: 5 s by default, capped at [`MAX_WAIT`].
fn wait_deadline(timeout_ms: Option<u64>) -> Instant {
    let timeout = Duration::from_millis(timeout_ms.unwrap_or(5_000)).min(MAX_WAIT);
    Instant::now() + timeout
}

fn ok<T: Serialize>(value: T) -> RpcResult {
    serde_json::to_value(value).map_err(RpcError::from)
}

fn method_params() -> Value {
    // Kept deliberately compact: the Tauri command signatures remain the type authority.
    let mut params = json!({
        "apply_batch":["batch","source?","action_id?","base_revision?"],
        "transport_control":["action"], "capture_start":["path","sample_rate?"],
        "wait_revision":["min_revision","timeout_ms?"], "wait_transport":["playing","timeout_ms?"],
        "import_media":["path"], "import_media_to_track":["path","track_id","start_sample","job_id"],
        "import_media_new_track":["path","start_sample","job_id"], "export_audio":["config"], "cancel_export":[],
        "create_midi_clip":["track_id","clip_id","start_sample","bars"],
        "relink_missing_media":["media_id","path"],
        "inject_midi":["events"],
        "get_startup_state":[], "get_recent_projects":[],
        "get_plugin_bus_layouts":[],
        "choose_startup_project":["kind","path?"], "remove_recent_project":["path"],
        "list_project_templates":[],
        "get_plugin_editor_state":["instance_id"],
        "get_plugin_editor_meters":["instance_id"],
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
    let object = params
        .as_object_mut()
        .expect("method params must be an object");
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
            "project_dir": facade.project_dir(),
            "app_version": crate::headless::APP_VERSION,
        })),
        "shutdown" => {
            ctx.shutdown.store(true, Ordering::Relaxed);
            ok(json!({ "shutting_down": true }))
        }
        "wait_until_ready" => ok(Value::Null),
        "get_startup_state" => ok(crate::StartupState {
            phase: crate::StartupPhase::Ready,
            error: None,
        }),
        "choose_startup_project" => Err(RpcError::new(
            "startup hub is no longer active after project runtime is ready",
        )),
        "open_plugin_editor" | "close_plugin_editor" => Err(RpcError::new(
            "native editor windows require the desktop shell",
        )),
        "get_plugin_editor_state" => ok(facade.plugin_editor_state(param(params, "instance_id")?)?),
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
            let mut settings = crate::settings::load_settings(&settings_path)?;
            settings.plugins = preferences;
            ctx.catalog.apply_disabled(&settings.plugins.disabled)?;
            crate::settings::save_settings(&settings_path, &settings)?;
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
            let mut settings = crate::settings::load_settings(&settings_path)?;
            settings
                .recent_projects
                .retain(|entry| entry.path.to_string_lossy() != path);
            crate::settings::save_settings(&settings_path, &settings)?;
            ok(Value::Null)
        }
        "capture_start" => {
            let path: PathBuf = param(params, "path")?;
            let sample_rate: Option<u32> = param_opt(params, "sample_rate")?;
            let sample_rate = match sample_rate {
                Some(sr) => sr,
                None => facade.query_state()?.sample_rate,
            };
            let mut slot = ctx
                .capture
                .lock()
                .map_err(|_| RpcError::new("capture lock poisoned"))?;
            if slot.is_some() {
                return Err(RpcError::new("a capture session is already active"));
            }
            let session = ctx
                .runtime
                .service()
                .output_tap()
                .start_capture(&path, sample_rate)?;
            *slot = Some(session);
            ok(json!({ "path": path, "sample_rate": sample_rate }))
        }
        "capture_stop" => {
            let session = ctx
                .capture
                .lock()
                .map_err(|_| RpcError::new("capture lock poisoned"))?
                .take()
                .ok_or_else(|| RpcError::new("no capture session is active"))?;
            let report: OutputCaptureReport = session.stop()?;
            ok(report)
        }
        "capture_status" => {
            let tap = ctx.runtime.service().output_tap();
            let active = ctx
                .capture
                .lock()
                .map(|slot| slot.is_some())
                .unwrap_or(false);
            ok(json!({
                "active": active,
                "enabled": tap.is_enabled(),
                "captured_samples": tap.captured_samples(),
                "dropped_samples": tap.dropped_samples(),
            }))
        }
        "wait_revision" => {
            let min_revision: u64 = param(params, "min_revision")?;
            let deadline = wait_deadline(param_opt(params, "timeout_ms")?);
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
            let playing: bool = param(params, "playing")?;
            let deadline = wait_deadline(param_opt(params, "timeout_ms")?);
            loop {
                let state = facade.query_state()?;
                if state.transport.playing == playing {
                    return ok(state.transport);
                }
                if Instant::now() >= deadline {
                    return Err(RpcError::new("timed out waiting for transport state"));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        "runtime_metrics" => {
            let tap = ctx.runtime.service().output_tap();
            let metrics = ctx.runtime.service().runtime_metrics()?;
            let backend = facade.query_state()?.backend;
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
            )?)
        }
        "confirm_destructive" => {
            let batch: Batch = param(params, "batch")?;
            // Fail closed: the GUI shows a native confirmation here, so automation must state
            // the decision explicitly instead of inheriting an implicit "yes".
            let approve: bool = param(params, "approve")?;
            if !approve {
                return ok(Value::Null);
            }
            let source: Option<ActionSource> = param_opt(params, "source")?;
            let action_id: Option<String> = param_opt(params, "action_id")?;
            let base_revision: Option<u64> = param_opt(params, "base_revision")?;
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
        "save_project" => ok(facade.save_project()?),
        // `approve` defaults to false: a destructive history move returns the facade's
        // "requires explicit confirmation" error until the caller passes `approve: true`.
        "undo" => {
            let approve: bool = param_opt(params, "approve")?.unwrap_or(false);
            ok(facade.undo(approve)?)
        }
        "redo" => {
            let approve: bool = param_opt(params, "approve")?.unwrap_or(false);
            ok(facade.redo(approve)?)
        }
        "apply_internal_arrangement_batch" => {
            ok(facade.apply_internal_arrangement_batch(param(params, "batch")?)?)
        }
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
        "reinstantiate_plugins" => ok(facade.reinstantiate_plugins()?),
        "subscribe_events" => ok(json!({"event_name":"float://event", "transport_hz":15})),
        "import_media" => {
            let path: String = param(params, "path")
                .map_err(|_| RpcError::new("unavailable in automation; pass path"))?;
            ok(facade.import_media_path(Path::new(&path))?)
        }
        "pick_audio_file" => Err(RpcError::new("unavailable in automation; pass path")),
        "import_media_to_track" => ok(facade.import_media_to_track(
            ctx.progress_sink(),
            Path::new(&param::<String>(params, "path")?),
            param(params, "track_id")?,
            param(params, "start_sample")?,
            param(params, "job_id")?,
        )?),
        "import_media_new_track" => ok(facade.import_media_new_track(
            ctx.progress_sink(),
            Path::new(&param::<String>(params, "path")?),
            param(params, "start_sample")?,
            param(params, "job_id")?,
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
                    "draft deletes tracks or clips; pass approve: true to adopt it",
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
        "cancel_export" => ok(facade.cancel_export()?),
        "consolidate_clips" => ok(facade.consolidate_clips(param(params, "clip_ids")?)?),
        "recording_inputs" => ok(facade.recording_inputs()?),
        "arm_recording" => ok(facade.arm_recording(
            param_opt(params, "track")?,
            param_opt(params, "input_source")?,
            param(params, "count_in_bars")?,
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
            let mut settings: crate::settings::AppSettings = param(params, "settings")?;
            let apply_audio: bool = param_opt(params, "apply_audio")?.unwrap_or(false);
            // Same stale-snapshot protection as the Tauri command.
            crate::settings::preserve_lifecycle_owned_fields(&mut settings, &ctx.settings_path());
            if !crate::facade::is_valid_metronome_volume(settings.audio.metronome_volume) {
                return Err(crate::facade::DesktopError::InvalidMetronomeVolume.into());
            }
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
                        settings.audio.sample_rate.unwrap_or(44_100),
                        settings.audio.buffer_size.unwrap_or(256),
                    )?;
                }
                let metronome_enabled = facade
                    .query_state()
                    .map(|state| state.transport.metronome_enabled)
                    .unwrap_or(false);
                facade.set_metronome(metronome_enabled, settings.audio.metronome_volume)?;
            }
            crate::settings::save_settings(&ctx.settings_path(), &settings)?;
            ok(Value::Null)
        }
        "list_loop_library" => {
            let settings = crate::settings::load_settings(&ctx.settings_path())?;
            ok(crate::settings::index_loop_library(&settings))
        }
        "add_loop_folder" => {
            // The GUI opens a folder picker; automation passes the folder explicitly.
            let folder: PathBuf = param(params, "folder")
                .map_err(|_| RpcError::new("unavailable in automation; pass folder"))?;
            let path = ctx.settings_path();
            let mut settings = crate::settings::load_settings(&path)?;
            if !settings.library.loop_folders.contains(&folder) {
                settings.library.loop_folders.push(folder);
                crate::settings::save_settings(&path, &settings)?;
            }
            ok(crate::settings::index_loop_library(&settings))
        }
        "remove_loop_folder" => {
            let folder: String = param(params, "folder")?;
            let path = ctx.settings_path();
            let mut settings = crate::settings::load_settings(&path)?;
            settings
                .library
                .loop_folders
                .retain(|candidate| candidate.to_string_lossy() != folder);
            crate::settings::save_settings(&path, &settings)?;
            ok(crate::settings::index_loop_library(&settings))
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
        "list_ai_models" => {
            let provider: crate::ai_provider::AiProviderKind = param(params, "provider")?;
            let endpoint: Option<String> = param_opt(params, "endpoint")?;
            let timeout_seconds: Option<u32> = param_opt(params, "timeout_seconds")?;
            let redacted = ctx
                .secrets
                .read_secret(&provider)?
                .map(crate::secrets::RedactedSecret);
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
            if provider == crate::ai_provider::AiProviderKind::Gemini {
                crate::settings::verify_cloud_consent_from_path(&ctx.settings_path())?;
            }
            let redacted = ctx
                .secrets
                .read_secret(&provider)?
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
        "chat_ai" => {
            let provider: crate::ai_provider::AiProviderKind = param(params, "provider")?;
            if provider == crate::ai_provider::AiProviderKind::Gemini {
                crate::settings::verify_cloud_consent_from_path(&ctx.settings_path())?;
            }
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
            let jev_secret = if settings.ai.jev_enabled && settings.ai.jev_cloud_consent {
                ctx.secrets
                    .read_jev_secret()?
                    .map(crate::secrets::RedactedSecret)
            } else {
                None
            };
            let prompt = messages
                .iter()
                .rev()
                .find(|message| message.role == "user")
                .map(|message| message.content.clone())
                .unwrap_or_default();
            let provider_endpoint = endpoint.clone().unwrap_or_default();
            let result = ctx.block_on_ai(async move {
                let (generation, cancellation_token) = registry.register(request_id.clone());
                let _guard = crate::commands::UnregisterGuard {
                    registry: &registry,
                    request_id: &request_id,
                    generation,
                };
                let timeout = Duration::from_secs(u64::from(
                    timeout_seconds.unwrap_or(crate::ai_provider::DEFAULT_AI_TIMEOUT_SECONDS),
                ));
                let route = tokio::select! {
                    route = crate::jev_router::route_prompt(
                        &prompt,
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
                        timeout,
                    ) => route,
                    _ = cancellation_token.cancelled() => {
                        return Err("AI request was cancelled by user".to_owned());
                    }
                };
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
                    None,
                    timeout_seconds,
                    scope_track_id,
                    scope_clip_id,
                    None,
                )
                .await
            })??;
            ok(result)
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
            let settings_path = ctx.settings_path();
            let settings = crate::settings::load_settings(&settings_path)?;
            if provider == crate::ai_provider::AiProviderKind::Gemini {
                crate::settings::verify_cloud_consent_from_path(&settings_path)?;
            }
            let secret = ctx
                .secrets
                .read_secret(&provider)?
                .map(crate::secrets::RedactedSecret);
            let timeout = Duration::from_secs(u64::from(
                settings
                    .ai
                    .timeout_seconds
                    .unwrap_or(crate::ai_provider::DEFAULT_AI_TIMEOUT_SECONDS),
            ));
            let facade = facade.clone();
            let boundary = Arc::clone(&ctx.ai_provider);
            let registry = ctx.ai_registry.clone();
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
                )
                .await
            })??;
            ok(result)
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
        let ctx = Arc::new(AutomationContext::new(runtime, events, &config));
        // The token exists before any listener accepts a request: an HTTP server started
        // with a placeholder would briefly authorize an empty bearer token.
        let token = Uuid::new_v4().to_string();
        let http = match config.http_port {
            Some(port) => Some(AutomationHttpServer::start(
                Arc::clone(&ctx),
                token.clone(),
                port,
            )?),
            None => None,
        };
        let http_url = http.as_ref().map(|server| server.url());
        let discovery = AutomationDiscovery {
            socket_path: socket_path.clone(),
            token,
            pid: std::process::id(),
            http_url,
            project_dir: config.project_dir.clone(),
        };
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
        let ctx = Arc::new(AutomationContext::new(runtime, events, &config));
        let token = Uuid::new_v4().to_string();
        let http = AutomationHttpServer::start(
            Arc::clone(&ctx),
            token.clone(),
            config.http_port.unwrap_or(0),
        )?;
        let discovery = AutomationDiscovery {
            socket_path: PathBuf::new(),
            token,
            pid: std::process::id(),
            http_url: Some(http.url()),
            project_dir: config.project_dir,
        };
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
        let state = HttpState {
            ctx,
            token: Arc::from(token),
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
        })
    }

    fn url(&self) -> String {
        format!("http://{}", self.address)
    }
}

#[derive(Clone)]
struct HttpState {
    ctx: Arc<AutomationContext>,
    token: Arc<str>,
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

fn http_authorized(headers: &HeaderMap, expected: &str) -> bool {
    headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|candidate| token_matches(candidate, expected))
}

/// Compares a presented token with the launch token. An empty launch token never
/// authorizes anything, and the comparison does not stop at the first differing byte.
fn token_matches(candidate: &str, expected: &str) -> bool {
    if expected.is_empty() || candidate.len() != expected.len() {
        return false;
    }
    candidate
        .bytes()
        .zip(expected.bytes())
        .fold(0_u8, |difference, (left, right)| {
            difference | (left ^ right)
        })
        == 0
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
                // per-connection threads want blocking reads that wake up to check `stop`.
                if stream.set_nonblocking(false).is_err() {
                    continue;
                }
                if stream.set_read_timeout(Some(SOCKET_POLL_INTERVAL)).is_err() {
                    continue;
                }
                let Some(slot) = ClientSlot::acquire(&active_clients) else {
                    continue;
                };
                let ctx = Arc::clone(&ctx);
                let token = token.clone();
                let stop = Arc::clone(&stop);
                // The slot moves into the thread and is released by `Drop`, so a panicking
                // dispatch arm cannot leak it and eventually lock every client out. If the
                // spawn fails the closure (and the slot with it) is dropped right here.
                let _ = std::thread::Builder::new()
                    .name("float-automation-client".to_owned())
                    .spawn(move || {
                        let _slot = slot;
                        handle_client(stream, &token, ctx, stop);
                    });
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// One counted connection; released on drop, including when its thread unwinds.
#[cfg(unix)]
struct ClientSlot(Arc<AtomicUsize>);

#[cfg(unix)]
impl ClientSlot {
    fn acquire(active: &Arc<AtomicUsize>) -> Option<Self> {
        if active.fetch_add(1, Ordering::AcqRel) >= MAX_SOCKET_CLIENTS {
            active.fetch_sub(1, Ordering::AcqRel);
            return None;
        }
        Some(Self(Arc::clone(active)))
    }
}

#[cfg(unix)]
impl Drop for ClientSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(unix)]
fn write_line(stream: &Mutex<UnixStream>, value: &Value) -> bool {
    let Ok(mut stream) = stream.lock() else {
        return false;
    };
    serde_json::to_writer(&mut *stream, value).is_ok() && stream.write_all(b"\n").is_ok()
}

/// Outcome of reading one request line from a client socket.
#[cfg(unix)]
enum LineRead {
    /// A complete line (including the trailing newline).
    Line(Vec<u8>),
    /// The peer closed the connection or the server is stopping.
    Closed,
    /// The line exceeded [`MAX_RPC_LINE_BYTES`] or stalled mid-line for
    /// [`SOCKET_READ_TIMEOUT`].
    Rejected,
}

/// Reads one newline-terminated request.
///
/// The socket has a short read timeout only so the loop can observe `stop`. Waiting between
/// requests is unbounded; only a partially received line is subject to the stall limit, which
/// is what keeps a slow or stuck writer from pinning the connection.
#[cfg(unix)]
fn read_request_line<R: BufRead>(reader: &mut R, stop: &AtomicBool) -> LineRead {
    let mut line = Vec::new();
    let mut last_progress = Instant::now();
    loop {
        if stop.load(Ordering::Acquire) {
            return LineRead::Closed;
        }
        let remaining = (MAX_RPC_LINE_BYTES + 1).saturating_sub(line.len()) as u64;
        let before = line.len();
        let result = reader.by_ref().take(remaining).read_until(b'\n', &mut line);
        if line.len() > before {
            last_progress = Instant::now();
        }
        match result {
            Ok(0) => return LineRead::Closed,
            Ok(_) if line.ends_with(b"\n") => return LineRead::Line(line),
            // Limit reached without a newline, or EOF mid-line (the next read returns 0).
            Ok(_) if line.len() > MAX_RPC_LINE_BYTES => return LineRead::Rejected,
            Ok(_) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) =>
            {
                if line.len() > MAX_RPC_LINE_BYTES {
                    return LineRead::Rejected;
                }
                if !line.is_empty() && last_progress.elapsed() >= SOCKET_READ_TIMEOUT {
                    return LineRead::Rejected;
                }
            }
            Err(_) => return LineRead::Closed,
        }
    }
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
        let line = match read_request_line(&mut reader, &stop) {
            LineRead::Line(line) => line,
            LineRead::Closed => break,
            LineRead::Rejected => {
                let _ = write_line(
                    &writer,
                    &json!({ "id": Value::Null, "error": RpcError::new("request line exceeds the limit or timed out") }),
                );
                break;
            }
        };
        let Ok(line) = String::from_utf8(line) else {
            let _ = write_line(
                &writer,
                &json!({ "id": Value::Null, "error": RpcError::new("invalid request: not UTF-8") }),
            );
            continue;
        };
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
        if !request
            .token
            .as_deref()
            .is_some_and(|candidate| token_matches(candidate, token))
        {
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
                    .spawn(move || forward_events(&receiver, &writer, &stop));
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

/// Pushes broadcast events to one subscribed connection.
///
/// The broadcaster drops a subscriber whose bounded queue overflows. The connection is then
/// shut down, so the client observes the loss as a disconnect (and resyncs from a fresh
/// `query_state`) instead of silently waiting on a stream that will never deliver again.
#[cfg(unix)]
fn forward_events(
    receiver: &std::sync::mpsc::Receiver<BroadcastEvent>,
    writer: &Mutex<UnixStream>,
    stop: &AtomicBool,
) {
    while !stop.load(Ordering::Relaxed) {
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(event) => {
                if !write_line(
                    writer,
                    &json!({ "event": event.event, "payload": event.payload }),
                ) {
                    return;
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                if let Ok(stream) = writer.lock() {
                    let _ = stream.shutdown(std::net::Shutdown::Both);
                }
                return;
            }
        }
    }
}

/// Reads the discovery file for a project (client side).
pub fn read_discovery(automation_dir: &Path) -> Result<AutomationDiscovery, std::io::Error> {
    let text = std::fs::read_to_string(automation_dir.join(DISCOVERY_FILE))?;
    serde_json::from_str(&text).map_err(std::io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bearer(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", HeaderValue::from_str(value).unwrap());
        headers
    }

    #[test]
    fn empty_launch_token_authorizes_nobody() {
        // The HTTP listener used to start with an empty token and receive the real one
        // afterwards; an empty `Bearer ` header was accepted in that window.
        assert!(!http_authorized(&bearer("Bearer "), ""));
        assert!(!http_authorized(&HeaderMap::new(), ""));
    }

    #[test]
    fn http_token_must_match_exactly() {
        let token = "0f7c1e6a-2b1d-4c1e-9f0a-3d7b8c9e1f20";
        assert!(http_authorized(&bearer(&format!("Bearer {token}")), token));
        assert!(!http_authorized(
            &bearer(&format!("Bearer {token}x")),
            token
        ));
        assert!(!http_authorized(
            &bearer(&format!("Bearer {}", &token[1..])),
            token
        ));
        assert!(!http_authorized(&bearer(token), token));
        assert!(!token_matches("", token));
    }
}
