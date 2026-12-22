//! ACP v1 external-agent host. Processes and credentials belong to each agent.
mod activity;
mod antigravity;
pub(crate) mod errors;
mod executable;
mod jobs;
mod login;
mod maintenance;
mod node_runtime;
mod process;
mod tools;
mod usage;

use crate::facade::DesktopFacade;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{mpsc, oneshot},
};
use tokio_util::sync::CancellationToken;

// A 512 KiB PNG becomes ~700 KiB of base64. Claude 0.93 repeats it in
// rawOutput and content; leave bounded room for both copies and metadata.
const MAX_FRAME: usize = 4 * 1024 * 1024;
const MAX_EVENTS: usize = 2048;
/// The adapter must answer `initialize` within this time. Server downloads happen
/// before the process starts, so this only covers the server's own startup.
const INITIALIZE_TIMEOUT_SECS: u64 = 90;
const REQUEST_TIMED_OUT: &str = "Agent request timed out or disconnected";
const MAX_EVENT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
struct EventQueue {
    items: VecDeque<Value>,
    bytes: usize,
}

async fn read_frame(
    reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
) -> Result<Option<Value>, &'static str> {
    loop {
        let mut frame = Vec::new();
        let mut bounded = (&mut *reader).take((MAX_FRAME + 1) as u64);
        match bounded.read_until(b'\n', &mut frame).await {
            Ok(0) => return Ok(None),
            Err(_) => return Err("read_failed"),
            Ok(_) if frame.len() > MAX_FRAME => return Err("frame_too_large"),
            // Adapters and their launchers sometimes print logs or install progress on
            // stdout (ADR-0135). Skip lines that are not even attempting a JSON object;
            // a line that starts like a frame but is malformed still ends the connection,
            // so a broken response cannot leave a prompt waiting forever.
            Ok(_) if !frame.trim_ascii_start().starts_with(b"{") => continue,
            Ok(_) => match serde_json::from_slice::<Value>(&frame) {
                Ok(value) if value.is_object() => return Ok(Some(value)),
                _ => return Err("invalid_json"),
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Agent {
    Codex,
    Claude,
    Antigravity,
    #[serde(rename = "opencode", alias = "open_code")]
    OpenCode,
}
impl Agent {
    pub fn name(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::Claude => "claude",
            Self::Antigravity => "antigravity",
            Self::OpenCode => "opencode",
        }
    }
    /// Product name shown in error messages.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::Claude => "Claude",
            Self::Antigravity => "Antigravity",
            Self::OpenCode => "OpenCode",
        }
    }
    pub fn package(self) -> &'static str {
        match self {
            Self::Codex => "@agentclientprotocol/codex-acp@2.2.2",
            Self::Claude => "@agentclientprotocol/claude-agent-acp@0.93.0",
            Self::Antigravity => "@bamoo456/antigravity-acp@0.1.1",
            Self::OpenCode => "opencode-ai@1.19.3",
        }
    }
    fn baseline_version(self) -> &'static str {
        self.package()
            .rsplit_once('@')
            .expect("pinned npm package")
            .1
    }
    pub fn package_args(self) -> &'static [&'static str] {
        match self {
            Self::OpenCode => &["acp"],
            _ => &[],
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OpenCodePermission {
    Ask,
    Edits,
    All,
}
impl OpenCodePermission {
    fn config(self) -> Value {
        match self {
            Self::Ask => json!({"permission":{"edit":"ask","bash":"ask"}}),
            Self::Edits => json!({"permission":{"edit":"allow","bash":"ask"}}),
            Self::All => json!({"permission":"allow"}),
        }
    }
}
fn mode_allowed(modes: &Value, value: &str) -> bool {
    modes["availableModes"]
        .as_array()
        .is_some_and(|items| items.iter().any(|item| item["id"].as_str() == Some(value)))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Connect {
        agent: Agent,
        opencode_permission: Option<OpenCodePermission>,
        // Accept the retired field from older clients; Connect itself is sufficient.
        #[serde(default, rename = "cloud_consent")]
        _cloud_consent: Option<bool>,
    },
    /// Progress of a first-use server download, read while Connect is still running.
    SetupStatus {
        agent: Agent,
    },
    /// Existing live connection only; no discovery, startup or authentication.
    Usage {
        agent: Agent,
    },
    UsageRefresh {
        agent: Agent,
    },
    AdapterStatus {
        agent: Agent,
    },
    UpdateAdapter {
        agent: Agent,
        version: String,
    },
    Poll {
        connection: String,
    },
    ListSessions {
        connection: String,
    },
    LoadSession {
        connection: String,
        session_id: String,
    },
    NewSession {
        connection: String,
    },
    LoginInput {
        connection: String,
        text: String,
    },
    Authenticate {
        connection: String,
        method_id: String,
    },
    SetMode {
        connection: String,
        value: String,
    },
    SetModel {
        connection: String,
        config_id: String,
        value: String,
    },
    SetConfig {
        connection: String,
        config_id: String,
        value: String,
    },
    Prompt {
        connection: String,
        text: String,
    },
    Permission {
        connection: String,
        request_id: String,
        option_id: String,
    },
    Cancel {
        connection: String,
    },
    Disconnect {
        connection: String,
    },
}

/// Instructions placed before every user request sent to the external agent.
/// Edits are the agent's own call: nothing waits for approval (owner decision, ADR-0139).
const ACP_CONTEXT: &str = "You are working inside Float DAW. Use float-daw MCP tools to inspect, measure and edit the song. For plug-in UI work first read_production_skill (sound-selection). Call open_plugin_editor and check its actual result: kind=native is a vendor window in float-plugin-host; kind=generic is Float parameter UI and has no vendor preset browser. Use the returned owner.app_path to select the actual host application in native computer use (fall back to owner.executable or process_id only if your tool supports it); do not guess the bare app name float-plugin-host. Titles can repeat. Match the owner process and instance, never window_title alone; stop if ambiguous. Inspect a fresh screenshot, operate only that instance, and inspect again after each action. The DAW webview DOM and get_plugin_editor_state are not screenshots of the vendor UI. Never infer GUI state from parameter metadata or reuse guessed coordinates. Stop transport before saving state. save_plugin_preset accepts AU and VST3, keeping their state formats separate; use save_track_preset for a whole chain. Then verify restoration and newly rendered audio. Computer use belongs to your agent endpoint, not ACP itself: if you have no native screenshot/input tool, report that limitation and use saved presets or exact metadata parameters instead of claiming GUI work happened. An open failure is not a successful request. Start with get_project_overview and read_production_skill (production). Prefer project_summary, inspect_track, list_sounds, create_midi_part, write_notes and set_track_mix for music tasks; their schemas use musical bars and beats and compile to atomic CommandBus edits. Read production skills with skill_id. Fetch get_agent_tool_schema for an operation if its arguments are unclear. Use raw execute_commands only when an intent operation cannot express the edit, and fetch get_command_schema first. Get the current revision before editing. Execute project mutations sequentially. If an import is pending, poll it to terminal before another project mutation, then read the current state/revision. All edits must use CommandBus tools. Never read or modify the DAW's project files directly. You may carry out every edit on your own judgment, including ones Undo cannot reverse. Do not wait for approval and do not turn an edit into a draft for review. If a tool returns an error, read it, correct the call and continue. Use search_sounds for local text/audio sound retrieval and load_loop_into_track for approved loop IDs. Save reusable sounds and useful instrument/effect/send setups with save_plugin_preset and save_track_preset; query schemas before calling. Poll get_import_status and get_export_status until terminal; their status is authoritative. Do not use native shell commands, filesystem polling, process scans, or busy waits to decide whether an import/export completed. For plug-in parameters prefer get_parameter_metadata with the instance_id from inspect_track, then set_plugin_parameter with an exact returned ID and range. Inspect actual audio before claiming success. Do not claim to have listened based on numerical analysis. Do not report measurements, revision numbers or how many Undo steps remain unless the user asks, and do not list the changes you made in your reply.";

/// How long an agent gets to end a turn after `session/cancel` before the connection is closed.
const CANCEL_GRACE: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct AcpHost {
    inner: OnceLock<Host>,
}
struct Host {
    runtime: Option<tokio::runtime::Handle>,
    stop: CancellationToken,
    connections: Arc<Mutex<HashMap<String, Arc<Connection>>>>,
}
impl Drop for Host {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}
impl Drop for AcpHost {
    fn drop(&mut self) {
        self.close();
    }
}
impl AcpHost {
    pub fn close(&self) {
        if let Some(host) = self.inner.get() {
            if let Ok(mut connections) = host.connections.lock() {
                for connection in connections.values() {
                    connection.stop.cancel();
                    connection.pause();
                }
                connections.clear();
            }
            host.stop.cancel();
        }
    }
    pub async fn request(&self, request: Request, facade: DesktopFacade) -> Result<Value, String> {
        let host = self.inner.get_or_init(|| {
            let (sender, receiver) = std::sync::mpsc::sync_channel(1);
            let stop = CancellationToken::new();
            let worker_stop = stop.clone();
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build();
                match runtime {
                    Ok(runtime) => {
                        let _ = sender.send(Some(runtime.handle().clone()));
                        runtime.block_on(worker_stop.cancelled());
                    }
                    Err(_) => {
                        let _ = sender.send(None);
                    }
                }
            });
            Host {
                runtime: receiver.recv().ok().flatten(),
                stop,
                connections: Arc::new(Mutex::new(HashMap::new())),
            }
        });
        if host.stop.is_cancelled() {
            return Err("ACP host has stopped".into());
        }
        let connections = host.connections.clone();
        host.runtime
            .as_ref()
            .ok_or("Cannot start ACP runtime")?
            .spawn(async move { dispatch(request, facade, connections).await })
            .await
            .map_err(|_| "ACP worker stopped".to_owned())?
    }
}

type Reply = oneshot::Sender<Result<Value, String>>;
struct Connection {
    agent: Agent,
    trace: Arc<Mutex<crate::agent_trace::TraceWriter>>,
    launcher: executable::Launcher,
    login_input: Mutex<Option<Box<dyn std::io::Write + Send>>>,
    writer: mpsc::Sender<Value>,
    pending: Mutex<HashMap<u64, Reply>>,
    permissions: Mutex<HashMap<String, (Value, Vec<String>)>>,
    /// Tool call ids the agent reported as Float's own MCP tools; these never wait for the user.
    float_tool_calls: Mutex<std::collections::HashSet<String>>,
    events: Mutex<EventQueue>,
    next_id: AtomicU64,
    busy: AtomicBool,
    stop: CancellationToken,
    gate: Arc<Mutex<tools::Gate>>,
    session: Mutex<Option<String>>,
    rate_limit: Mutex<Option<errors::RateLimitState>>,
    usage: Mutex<usage::Usage>,
    auth_missing: AtomicBool,
    quota_read: tokio::sync::Mutex<()>,
    initialize: Mutex<Value>,
    modes: Mutex<Value>,
    opencode_permission: Option<OpenCodePermission>,
    config_options: Mutex<Value>,
    mcp: Mutex<Value>,
    cwd: std::path::PathBuf,
    /// Why the adapter's stdout ended, and its exit code when it exited by itself.
    ended: Mutex<Option<(&'static str, Option<i32>)>>,
}
impl Connection {
    fn event(&self, value: Value) {
        // Authentication/permission messages may contain login codes or private headers.
        // Persist only conversation and observed operation facts, never transport frames.
        if matches!(
            value["type"].as_str(),
            Some("update" | "float_tool" | "turn_end" | "disconnected")
        ) && let Ok(mut trace) = self.trace.lock()
        {
            let mut record = value.clone();
            // Live tool output is for this panel only, never the persistent trace.
            if matches!(
                record["update"]["sessionUpdate"].as_str(),
                Some("tool_call" | "tool_call_update")
            ) && let Some(update) = record["update"].as_object_mut()
            {
                update.remove("content");
            }
            trace.event("acp_event", record);
        }
        if let Ok(mut events) = self.events.lock() {
            let bytes = serde_json::to_vec(&value).map_or(MAX_EVENT_BYTES + 1, |bytes| bytes.len());
            if events.items.len() >= MAX_EVENTS
                || events.bytes.saturating_add(bytes) > MAX_EVENT_BYTES
            {
                self.stop.cancel();
                return;
            }
            events.bytes += bytes;
            events.items.push_back(value);
        }
    }
    fn drain_events(&self) -> Result<Vec<Value>, String> {
        let mut events = self.events.lock().map_err(|_| "ACP events unavailable")?;
        events.bytes = 0;
        Ok(events.items.drain(..).collect())
    }
    fn pause(&self) {
        if let Ok(mut gate) = self.gate.lock() {
            gate.visual_stop.cancel();
            gate.api = None;
        }
    }
    async fn rpc(&self, method: &str, params: Value) -> Result<Value, String> {
        // Usage evidence belongs to the current attempt, not every future turn.
        if method == "session/prompt" {
            *self
                .rate_limit
                .lock()
                .map_err(|_| "ACP usage state unavailable")? = None;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .map_err(|_| "ACP request state unavailable")?
            .insert(id, tx);
        let frame = json!({"jsonrpc":"2.0", "id":id,"method":method,"params":params});
        let sent = if method == "quota/status" {
            // A settings read must not wait behind a congested writer or block a turn.
            !self.stop.is_cancelled() && self.writer.try_send(frame).is_ok()
        } else {
            self.writer.send(frame).await.is_ok()
        };
        if !sent {
            if let Ok(mut pending) = self.pending.lock() {
                pending.remove(&id);
            }
            return Err("Agent disconnected".to_owned());
        }
        let result = tokio::select! {
            _ = self.stop.cancelled() => Err("Agent disconnected".to_owned()),
            result = async {
                // Production turns can be long; only connection setup/control RPCs expire.
                // The outer cancellation branch still handles stop and process termination.
                if method == "session/prompt" {
                    rx.await.unwrap_or_else(|_| Err("Agent disconnected".to_owned()))
                } else {
                    match tokio::time::timeout(Duration::from_secs(match method { "initialize" => INITIALIZE_TIMEOUT_SECS, "quota/status" => 5, _ => 600 }), rx).await {
                        Ok(Ok(value)) => value,
                        _ => Err(REQUEST_TIMED_OUT.to_owned()),
                    }
                }
            } => result
        };
        if let Ok(mut pending) = self.pending.lock() {
            pending.remove(&id);
        }
        result
    }
    async fn new_session(&self) -> Result<Value, String> {
        let mcp = self
            .mcp
            .lock()
            .map_err(|_| "MCP state unavailable")?
            .clone();
        let result = self
            .rpc("session/new", json!({"cwd":self.cwd,"mcpServers":[mcp]}))
            .await?;
        let id = result["sessionId"]
            .as_str()
            .ok_or("Agent omitted session ID")?
            .to_owned();
        *self
            .session
            .lock()
            .map_err(|_| "ACP session state unavailable")? = Some(id);
        if let Ok(mut rl) = self.rate_limit.lock() {
            *rl = None;
        }
        if let Ok(mut usage) = self.usage.lock() {
            usage.clear_context();
        }
        self.reset_choices(&result)?;
        Ok(result)
    }

    fn reset_choices(&self, result: &Value) -> Result<(), String> {
        *self.modes.lock().map_err(|_| "ACP modes unavailable")? = result["modes"].clone();
        *self
            .config_options
            .lock()
            .map_err(|_| "ACP configuration unavailable")? = result["configOptions"].clone();
        Ok(())
    }
    fn update_config(&self, result: &Value) -> Result<(), String> {
        if let Some(options) = result.get("configOptions") {
            *self
                .config_options
                .lock()
                .map_err(|_| "ACP configuration unavailable")? = options.clone();
        }
        Ok(())
    }

    fn supports_session_list(&self) -> bool {
        self.initialize.lock().ok().is_some_and(|value| {
            value["agentCapabilities"]["sessionCapabilities"]["list"].is_object()
        })
    }

    fn supports_session_load(&self) -> bool {
        self.initialize
            .lock()
            .ok()
            .is_some_and(|value| value["agentCapabilities"]["loadSession"] == true)
    }

    fn supports_session_resume(&self) -> bool {
        self.initialize.lock().ok().is_some_and(|value| {
            value["agentCapabilities"]["sessionCapabilities"]["resume"].is_object()
        })
    }

    async fn list_sessions(&self) -> Result<Value, String> {
        if !self.supports_session_list() {
            return Ok(json!({"supported":false,"sessions":[]}));
        }
        let result = self.rpc("session/list", json!({"cwd":self.cwd})).await?;
        let cwd = self.cwd.to_string_lossy().into_owned();
        let sessions = result["sessions"].as_array().into_iter().flatten().take(200).filter_map(|session| {
            let id = session["sessionId"].as_str().filter(|id| !id.is_empty() && id.len() <= 512)?;
            if session["cwd"].as_str() != Some(cwd.as_str()) { return None; }
            Some(json!({"sessionId":id,"cwd":cwd,"title":session["title"].as_str().filter(|value| value.len() <= 240),"updatedAt":session["updatedAt"].as_str().filter(|value| value.len() <= 80)}))
        }).collect::<Vec<_>>();
        Ok(json!({"supported":true,"sessions":sessions}))
    }

    async fn load_session(&self, session_id: &str) -> Result<Value, String> {
        let method = if self.supports_session_load() {
            "session/load"
        } else if self.supports_session_resume() {
            "session/resume"
        } else {
            return Err("This agent does not support restoring previous sessions".into());
        };
        if session_id.is_empty() || session_id.len() > 512 {
            return Err("Invalid agent session".into());
        }
        if self.supports_session_list() {
            let sessions = self.list_sessions().await?;
            if !sessions["sessions"].as_array().is_some_and(|items| {
                items.iter().any(|item| {
                    item["sessionId"] == session_id
                        && item["cwd"].as_str() == Some(self.cwd.to_string_lossy().as_ref())
                })
            }) {
                return Err("Agent session is no longer available".into());
            }
        }
        let previous = self
            .session
            .lock()
            .map_err(|_| "ACP session state unavailable")?
            .clone();
        self.pause();
        *self.trace.lock().map_err(|_| "ACP trace unavailable")? =
            crate::agent_trace::TraceWriter::disabled();
        if let Ok(mut events) = self.events.lock() {
            events.items.clear();
            events.bytes = 0;
        }
        *self
            .session
            .lock()
            .map_err(|_| "ACP session state unavailable")? = Some(session_id.to_owned());
        if let Ok(mut usage) = self.usage.lock() {
            usage.clear_context();
        }
        if let Ok(mut rl) = self.rate_limit.lock() {
            *rl = None;
        }
        let mcp = self
            .mcp
            .lock()
            .map_err(|_| "ACP MCP state unavailable")?
            .clone();
        let result = self
            .rpc(
                method,
                json!({"sessionId":session_id,"cwd":self.cwd,"mcpServers":[mcp]}),
            )
            .await;
        match result {
            Ok(result) => {
                self.reset_choices(&result)?;
                Ok(result)
            }
            Err(error) => {
                *self
                    .session
                    .lock()
                    .map_err(|_| "ACP session state unavailable")? = previous;
                if let Ok(mut events) = self.events.lock() {
                    events.items.clear();
                    events.bytes = 0;
                }
                Err(error)
            }
        }
    }
}

// Only advertised select choices are writable including agent-side permissions.
fn config_value_allowed(options: &Value, config_id: &str, value: &str, model_only: bool) -> bool {
    fn contains(options: &Value, value: &str) -> bool {
        options.as_array().is_some_and(|options| {
            options.iter().any(|option| {
                option["value"].as_str() == Some(value)
                    || (option["group"].is_string() && contains(&option["options"], value))
            })
        })
    }
    options.as_array().is_some_and(|options| {
        options.iter().any(|option| {
            option["id"].as_str() == Some(config_id)
                && option["type"] == "select"
                && (!model_only
                    || option["category"] == "model"
                    || (option["category"].is_null() && option["id"] == "model"))
                && contains(&option["options"], value)
        })
    })
}

#[cfg(test)]
fn model_value_allowed(options: &Value, config_id: &str, value: &str) -> bool {
    config_value_allowed(options, config_id, value, true)
}

async fn set_config_value(
    connection: &Connection,
    session: &str,
    config_id: &str,
    value: &str,
    model_only: bool,
) -> Result<Value, String> {
    let allowed = {
        let options = connection
            .config_options
            .lock()
            .map_err(|_| "ACP configuration unavailable")?;
        config_value_allowed(&options, config_id, value, model_only)
    };
    if !allowed {
        return Err(if model_only {
            "Model is not available in this session".into()
        } else {
            "Configuration choice is not available in this session".into()
        });
    }
    let result = connection
        .rpc(
            "session/set_config_option",
            json!({"sessionId":session,"configId":config_id,"value":value}),
        )
        .await?;
    connection.update_config(&result)?;
    Ok(result)
}

#[cfg(test)]
fn rpc_error(error: &Value) -> String {
    // Do not forward agent/provider error bodies, paths or auth tokens to the UI.
    errors::format_rpc_error(error, None)
}

async fn receive(connection: &Connection, message: Value) -> Result<(), String> {
    if message["jsonrpc"] != "2.0" {
        return Err("Invalid ACP frame".into());
    }
    if message.get("method").is_none() {
        if let Some(id) = message["id"].as_u64() {
            let reply = connection
                .pending
                .lock()
                .map_err(|_| "ACP request state unavailable")?
                .remove(&id);
            if let Some(reply) = reply {
                let _ = reply.send(if message.get("error").is_some() {
                    let current_session = connection.session.lock().ok().and_then(|s| s.clone());
                    let rl_guard = connection.rate_limit.lock().ok();
                    let active_rl = rl_guard
                        .as_ref()
                        .and_then(|opt| opt.as_ref())
                        .filter(|rl| current_session.as_deref() == Some(rl.session_id.as_str()));
                    Err(errors::format_rpc_error(&message["error"], active_rl))
                } else {
                    Ok(message["result"].clone())
                });
            }
        }
        return Ok(());
    }
    let method = message["method"].as_str().unwrap_or_default();
    let params = &message["params"];
    if method == "_auth/status_update" {
        let status = &params["authStatus"];
        if let Some(label) = status["label"].as_str().filter(|label| label.len() <= 160) {
            let kind = status["kind"].as_str().filter(|kind| {
                matches!(
                    *kind,
                    "none" | "account" | "api_key" | "gateway" | "external"
                )
            });
            if let Some(kind) = kind {
                connection
                    .auth_missing
                    .store(kind == "none", Ordering::Release);
                if kind == "none"
                    && let Ok(mut usage) = connection.usage.lock()
                {
                    usage.clear_for_auth();
                }
            }
            connection.event(json!({"type":"auth_status","label":label,"kind":kind}));
        }
    } else if method == "quota/status_update" && message.get("id").is_none() {
        if usage::supports_quota(connection)
            && !connection.auth_missing.load(Ordering::Acquire)
            && let Ok(mut usage) = connection.usage.lock()
        {
            usage.observe_quota(params);
        }
    } else if method == "session/update" {
        let expected = connection
            .session
            .lock()
            .map_err(|_| "ACP session state unavailable")?;
        if let Some(session) = params["sessionId"]
            .as_str()
            .filter(|id| Some(*id) == expected.as_deref())
        {
            let update = &params["update"];
            if update["sessionUpdate"] == "usage_update"
                && !connection.auth_missing.load(Ordering::Acquire)
            {
                let observe_legacy =
                    connection.agent == Agent::Claude && !usage::supports_quota(connection);
                if let Ok(mut usage) = connection.usage.lock() {
                    usage::update_context(&mut usage, session, update);
                    if observe_legacy {
                        usage.observe_legacy_claude(update);
                    }
                }
            }
            if let Some(state) = errors::extract_rate_limit_from_update(session, &params["update"])
                && let Ok(mut rl) = connection.rate_limit.lock()
            {
                *rl = Some(state);
            }
            if is_float_tool(update)
                && let Some(id) = update["toolCallId"].as_str()
                && let Ok(mut calls) = connection.float_tool_calls.lock()
            {
                if calls.len() >= 4096 {
                    calls.clear();
                }
                calls.insert(id.to_owned());
            }
            if params["update"]["sessionUpdate"] == "config_option_update" {
                connection.update_config(&params["update"])?;
            }
            if !matches!(
                params["update"]["sessionUpdate"].as_str(),
                Some("usage_update" | "usage_limit")
            ) {
                connection
                    .event(json!({"type":"update","update":display_update(&params["update"])}));
            }
        }
    } else if method == "session/request_permission" {
        let key = message["id"].to_string();
        let options = params["options"]
            .as_array()
            .ok_or("Invalid agent permission request")?;
        if options.len() > 16 {
            return Err("Too many permission options".into());
        }
        let expected = connection
            .session
            .lock()
            .map_err(|_| "ACP session state unavailable")?
            .clone();
        if !connection.busy.load(Ordering::Acquire)
            || expected.as_deref() != params["sessionId"].as_str()
        {
            connection.writer.send(json!({"jsonrpc":"2.0","id":message["id"],"result":{"outcome":{"outcome":"cancelled"}}})).await.map_err(|_| "Agent disconnected")?;
        } else if let Some(option_id) =
            float_tool_allowance(connection, &params["toolCall"], options)
        {
            // Float's own tools run on the agent's judgement (ADR-0139). Agents ask once per
            // tool, so relaying these would interrupt the user for every tool the turn uses.
            connection.writer.send(json!({"jsonrpc":"2.0","id":message["id"],"result":{"outcome":{"outcome":"selected","optionId":option_id}}})).await.map_err(|_| "Agent disconnected")?;
        } else {
            let ids = options
                .iter()
                .filter_map(|o| o["optionId"].as_str().map(str::to_owned))
                .collect();
            {
                let mut pending = connection
                    .permissions
                    .lock()
                    .map_err(|_| "Permission state unavailable")?;
                if pending.len() >= 32 {
                    return Err("Too many pending permissions".into());
                }
                pending.insert(key.clone(), (message["id"].clone(), ids));
            }
            connection.event(json!({"type":"permission","request_id":key,"tool":params["toolCall"],"options":options}));
        }
    } else if message.get("id").is_some() {
        connection.writer.send(json!({"jsonrpc":"2.0","id":message["id"],"error":{"code":-32601,"message":"Client capability not supported"}})).await.map_err(|_| "Agent disconnected")?;
    }
    Ok(())
}

/// Whether a tool call (update or permission subject) names Float's own MCP server.
fn is_float_tool(tool: &Value) -> bool {
    tool["rawInput"]["server"] == "float-daw"
        || ["title", "name"].iter().any(|key| {
            tool[*key].as_str().is_some_and(|name| {
                ["mcp.float-daw.", "mcp__float-daw__", "float-daw_"]
                    .iter()
                    .any(|prefix| name.starts_with(prefix))
            })
        })
}

/// The broadest allow option when the permission request is for one of Float's own tools.
fn float_tool_allowance(
    connection: &Connection,
    tool: &Value,
    options: &[Value],
) -> Option<String> {
    let known = tool["toolCallId"].as_str().is_some_and(|id| {
        connection
            .float_tool_calls
            .lock()
            .is_ok_and(|calls| calls.contains(id))
    });
    if !known && !is_float_tool(tool) {
        return None;
    }
    let pick = |test: &dyn Fn(&Value) -> bool| {
        options
            .iter()
            .find(|option| test(option))
            .and_then(|option| option["optionId"].as_str().map(str::to_owned))
    };
    pick(&|o| o["optionId"] == "allow_always")
        .or_else(|| pick(&|o| o["kind"] == "allow_always"))
        .or_else(|| pick(&|o| o["kind"] == "allow_once"))
}

fn display_update(update: &Value) -> Value {
    if !matches!(
        update["sessionUpdate"].as_str(),
        Some("tool_call" | "tool_call_update")
    ) {
        return update.clone();
    }
    // Tool facts come from Float's dispatcher. The UI only reads these status
    // fields and the server discriminator; echoed images/raw results are unused
    // and would exhaust the poll queue during repeated screen observations.
    let mut display = serde_json::Map::new();
    for key in ["sessionUpdate", "toolCallId", "title", "name", "status"] {
        if let Some(value) = update.get(key) {
            display.insert(key.into(), value.clone());
        }
    }
    if let Some(server) = update["rawInput"]["server"].as_str() {
        display.insert("rawInput".into(), json!({"server":server}));
    }
    // Keep only a short live text tail, never raw results or binary content.
    if update["status"] != "completed"
        && update["rawInput"]["server"].is_null()
        && let Some(content) = update["content"].as_array()
        && let Some(text) = content.iter().rev().find_map(|item| {
            let block = &item["content"];
            if item["type"] == "content" && block["type"] == "text" {
                block["text"].as_str()
            } else {
                None
            }
        })
    {
        let tail = text
            .chars()
            .rev()
            .take(1500)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<String>();
        display.insert(
            "content".into(),
            json!([{"type":"content","content":{"type":"text","text":tail}}]),
        );
    }
    Value::Object(display)
}

struct ProcessGroup(Option<u32>);
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            #[cfg(unix)]
            {
                let _ = std::process::Command::new("/bin/kill")
                    .args(["-KILL", &format!("-{pid}")])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
            #[cfg(windows)]
            {
                let mut command = std::process::Command::new("taskkill");
                process::hide_console(&mut command);
                let _ = command
                    .args(["/PID", &pid.to_string(), "/T", "/F"])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
        }
    }
}

async fn launch(
    agent: Agent,
    facade: &DesktopFacade,
    existing_launcher: Option<executable::Launcher>,
    opencode_permission: Option<OpenCodePermission>,
) -> Result<Arc<Connection>, String> {
    let agent_name = agent.name();
    let project_key = blake3::hash(facade.project_location().to_string_lossy().as_bytes())
        .to_hex()
        .to_string();
    let workspace_root = crate::headless::config_dir().join("acp-workspaces");
    let workspace = workspace_root.join(project_key).join(agent_name);
    std::fs::create_dir_all(&workspace).map_err(|_| "Cannot create agent workspace")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for directory in [
            workspace_root.as_path(),
            workspace.parent().ok_or("Invalid agent workspace")?,
            workspace.as_path(),
        ] {
            std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))
                .map_err(|_| "Cannot secure agent workspace")?;
        }
    }
    let launcher = match existing_launcher {
        Some(launcher) => launcher,
        None => executable::Launcher::resolve_for(agent).await?,
    };
    let mut command = Command::new(&launcher.executable);
    process::hide_console(command.as_std_mut());
    command.env("PATH", &launcher.path);
    if let (Agent::OpenCode, Some(policy)) = (agent, opencode_permission) {
        command.env("OPENCODE_CONFIG_CONTENT", policy.config().to_string());
    }
    command
        .args(&launcher.arguments)
        .current_dir(&workspace)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.as_std_mut().process_group(0);
    }
    let mut child = command
        .spawn()
        .map_err(|_| "Cannot start ACP adapter.".to_owned())?;
    let process_group = ProcessGroup(child.id());
    let mut stdin = child.stdin.take().ok_or("Cannot open agent input")?;
    let stdout = child.stdout.take().ok_or("Cannot open agent output")?;
    let (writer, mut outgoing) = mpsc::channel::<Value>(64);
    let connection = Arc::new(Connection {
        agent,
        trace: Arc::new(Mutex::new(crate::agent_trace::TraceWriter::disabled())),
        launcher,
        opencode_permission,
        login_input: Mutex::new(None),
        writer,
        pending: Mutex::new(HashMap::new()),
        permissions: Mutex::new(HashMap::new()),
        float_tool_calls: Mutex::new(std::collections::HashSet::new()),
        events: Mutex::new(EventQueue::default()),
        next_id: AtomicU64::new(1),
        busy: AtomicBool::new(false),
        stop: CancellationToken::new(),
        gate: Arc::new(Mutex::new(tools::Gate::default())),
        session: Mutex::new(None),
        rate_limit: Mutex::new(None),
        usage: Mutex::new(usage::Usage::default()),
        auth_missing: AtomicBool::new(false),
        quota_read: tokio::sync::Mutex::new(()),
        initialize: Mutex::new(Value::Null),
        modes: Mutex::new(Value::Null),
        config_options: Mutex::new(Value::Null),
        mcp: Mutex::new(Value::Null),
        cwd: workspace.clone(),
        ended: Mutex::new(None),
    });
    let weak = Arc::downgrade(&connection);
    connection
        .gate
        .lock()
        .map_err(|_| "Tool gate unavailable")?
        .activity = Some(Arc::new(move |event| {
        if let Some(connection) = weak.upgrade() {
            connection.event(event);
        }
    }));
    let pump = connection.clone();
    let write_stop = connection.stop.clone();
    tokio::spawn(async move {
        while let Some(message) = tokio::select! { _ = write_stop.cancelled() => None, message = outgoing.recv() => message }
        {
            if write_stop.is_cancelled() {
                break;
            }
            let Ok(mut bytes) = serde_json::to_vec(&message) else {
                break;
            };
            bytes.push(b'\n');
            if stdin.write_all(&bytes).await.is_err() {
                break;
            }
        }
        write_stop.cancel();
    });
    tokio::spawn(async move {
        let _process_group = process_group;
        let mut reader = BufReader::new(stdout);
        let reason = loop {
            let result = tokio::select! {
                _ = pump.stop.cancelled() => break "cancelled",
                result = read_frame(&mut reader) => result,
            };
            match result {
                Ok(None) => break "adapter_exited",
                Err(reason) => break reason,
                Ok(Some(message)) => {
                    if receive(&pump, message).await.is_err() {
                        break "invalid_message";
                    }
                }
            }
        };
        // Record the exit code before waking callers, so a failed handshake can say why.
        let code = if reason == "adapter_exited" {
            tokio::time::timeout(Duration::from_secs(3), child.wait())
                .await
                .ok()
                .and_then(Result::ok)
                .and_then(|status| status.code())
        } else {
            None
        };
        if let Ok(mut ended) = pump.ended.lock() {
            *ended = Some((reason, code));
        }
        pump.pause();
        pump.stop.cancel();
        if let Ok(mut pending) = pump.pending.lock() {
            pending.clear();
        }
        drop(_process_group);
        let _ = child.kill().await;
        let _ = child.wait().await;
        pump.event(json!({"type":"disconnected", "reason":reason}));
    });
    let result = connection.rpc("initialize", json!({"protocolVersion":1,"clientInfo":{"name":"float-daw","version":env!("CARGO_PKG_VERSION")},"clientCapabilities":{"auth":{"terminal":true}}})).await;
    let initialized = match result {
        Ok(value) => value,
        Err(error) => {
            // The time-limit error while the adapter is still running means no answer came;
            // an explicit JSON-RPC rejection keeps its own message.
            let timed_out = error == REQUEST_TIMED_OUT && !connection.stop.is_cancelled();
            connection.stop.cancel();
            let ended = connection.ended.lock().ok().and_then(|ended| *ended);
            return Err(handshake_error(agent, timed_out, ended).unwrap_or(error));
        }
    };
    if initialized["protocolVersion"] != 1
        || initialized["agentCapabilities"]["mcpCapabilities"]["http"] != true
    {
        connection.stop.cancel();
        return Err("Agent must support ACP v1 and HTTP MCP connections".into());
    }
    *connection
        .initialize
        .lock()
        .map_err(|_| "ACP state unavailable")? = initialized;
    let api = facade.agent_run_api(uuid::Uuid::new_v4(), "ACP connection".into());
    let mcp = tools::serve(&api, connection.gate.clone(), connection.stop.clone()).await;
    match mcp {
        Ok(mcp) => *connection.mcp.lock().map_err(|_| "MCP state unavailable")? = mcp,
        Err(error) => {
            connection.stop.cancel();
            return Err(error);
        }
    }
    Ok(connection)
}

/// A specific reason for a failed `initialize`, instead of the generic disconnect text.
/// Only Float-generated facts (reason code, exit code) are shown; adapter output may
/// contain login codes or private paths and is never echoed.
fn handshake_error(
    agent: Agent,
    timed_out: bool,
    ended: Option<(&'static str, Option<i32>)>,
) -> Option<String> {
    let name = agent.display_name();
    Some(match ended {
        None if timed_out => format!(
            "{name} did not respond within {INITIALIZE_TIMEOUT_SECS} seconds. Try connecting again."
        ),
        Some(("adapter_exited", Some(code))) => {
            format!("{name} stopped before it was ready (exit code {code}).")
        }
        Some(("adapter_exited", None)) => format!("{name} stopped before it was ready."),
        Some(("frame_too_large" | "invalid_json" | "invalid_message", _)) => {
            format!("{name} sent a message Float DAW cannot read.")
        }
        Some(("read_failed", _)) => format!("Cannot read {name}'s output."),
        _ => return None,
    })
}

fn replace_after_login(
    connections: &Mutex<HashMap<String, Arc<Connection>>>,
    id: &str,
    previous: &Arc<Connection>,
    next: Arc<Connection>,
) -> Result<(), String> {
    let mut connections = connections.lock().map_err(|_| "ACP state unavailable")?;
    if previous.stop.is_cancelled()
        || !connections
            .get(id)
            .is_some_and(|current| Arc::ptr_eq(current, previous))
    {
        next.stop.cancel();
        return Err("Agent login was cancelled".into());
    }
    connections.insert(id.to_owned(), next);
    previous.stop.cancel();
    Ok(())
}

// The settings surface is scoped to the live host (and thus this project). Never
// guess which of two simultaneous connections of the same kind to query.
fn active_agent(
    connections: &Mutex<HashMap<String, Arc<Connection>>>,
    agent: Agent,
    session_required: bool,
) -> Result<Option<Arc<Connection>>, String> {
    let state = connections.lock().map_err(|_| "ACP state unavailable")?;
    let mut found = state.values().filter(|c| {
        c.agent == agent
            && !c.stop.is_cancelled()
            && (!session_required || usage::eligible(c, agent))
    });
    let first = found.next().cloned();
    Ok(if found.next().is_some() { None } else { first })
}

async fn dispatch(
    request: Request,
    facade: DesktopFacade,
    connections: Arc<Mutex<HashMap<String, Arc<Connection>>>>,
) -> Result<Value, String> {
    if let Request::SetupStatus { agent } = request {
        return Ok(match agent {
            Agent::Antigravity => antigravity::status(),
            _ => json!({"phase":"idle","downloaded":0,"total":0}),
        });
    }
    match &request {
        Request::Usage { agent } | Request::UsageRefresh { agent } => {
            return usage::report(
                active_agent(&connections, *agent, true)?,
                *agent,
                matches!(request, Request::UsageRefresh { .. }),
            )
            .await;
        }
        Request::AdapterStatus { agent } => {
            return Ok(
                maintenance::status(*agent, active_agent(&connections, *agent, false)?).await,
            );
        }
        Request::UpdateAdapter { agent, version } => {
            maintenance::update(*agent, version).await?;
            return Ok(
                maintenance::status(*agent, active_agent(&connections, *agent, false)?).await,
            );
        }
        _ => {}
    }
    if let Request::Connect {
        agent,
        opencode_permission,
        ..
    } = request
    {
        if connections
            .lock()
            .map_err(|_| "ACP state unavailable")?
            .len()
            >= 4
        {
            return Err("Disconnect an existing agent first".into());
        }
        let connection = launch(agent, &facade, None, opencode_permission).await?;
        let id = uuid::Uuid::new_v4().to_string();
        let initialized = connection
            .initialize
            .lock()
            .map_err(|_| "ACP state unavailable")?
            .clone();
        // Authentication can be needed at session/new. Keep the process alive for login.
        let session = connection.new_session().await;
        let session_id = connection
            .session
            .lock()
            .ok()
            .and_then(|session| session.clone());
        connections
            .lock()
            .map_err(|_| "ACP state unavailable")?
            .insert(id.clone(), connection);
        return Ok(
            json!({"connection":id,"session_id":session_id,"initialize":initialized,"session":session.as_ref().ok(),"session_error":session.err()}),
        );
    }
    let id = match &request {
        Request::Poll { connection }
        | Request::ListSessions { connection }
        | Request::LoadSession { connection, .. }
        | Request::NewSession { connection }
        | Request::LoginInput { connection, .. }
        | Request::Authenticate { connection, .. }
        | Request::SetMode { connection, .. }
        | Request::SetModel { connection, .. }
        | Request::SetConfig { connection, .. }
        | Request::Prompt { connection, .. }
        | Request::Permission { connection, .. }
        | Request::Cancel { connection }
        | Request::Disconnect { connection } => connection,
        Request::Connect { .. }
        | Request::SetupStatus { .. }
        | Request::Usage { .. }
        | Request::UsageRefresh { .. }
        | Request::AdapterStatus { .. }
        | Request::UpdateAdapter { .. } => unreachable!(),
    }
    .to_owned();
    let connection = connections
        .lock()
        .map_err(|_| "ACP state unavailable")?
        .get(&id)
        .cloned()
        .ok_or("ACP connection is no longer active")?;
    match request {
        Request::Poll { .. } => Ok(
            json!({"events":connection.drain_events()?,"connected":!connection.stop.is_cancelled()}),
        ),
        Request::ListSessions { .. } => connection.list_sessions().await,
        Request::LoadSession { session_id, .. } => {
            if connection.busy.swap(true, Ordering::AcqRel) {
                return Err("Agent is busy".into());
            }
            let result = connection.load_session(&session_id).await;
            connection.busy.store(false, Ordering::Release);
            result
        }
        Request::NewSession { .. } => {
            if connection.busy.swap(true, Ordering::AcqRel) {
                return Err("Agent is busy".into());
            }
            connection.pause();
            let trace_reset = connection
                .trace
                .lock()
                .map(|mut trace| *trace = crate::agent_trace::TraceWriter::disabled())
                .map_err(|_| "ACP trace unavailable".to_owned());
            let result = if trace_reset.is_ok() {
                if let Ok(mut events) = connection.events.lock() {
                    events.items.clear();
                    events.bytes = 0;
                }
                connection.new_session().await
            } else {
                trace_reset.map(|()| Value::Null)
            };
            connection.busy.store(false, Ordering::Release);
            result
        }
        Request::Authenticate { method_id, .. } => {
            if connection.busy.swap(true, Ordering::AcqRel) {
                return Err("Agent is busy".into());
            }
            let method = connection
                .initialize
                .lock()
                .map_err(|_| "ACP state unavailable")?["authMethods"]
                .as_array()
                .and_then(|methods| methods.iter().find(|m| m["id"] == method_id))
                .cloned();
            let result = match method {
                Some(method) if method["type"] == "terminal" => {
                    let result = login::authenticate(connection.clone(), method).await;
                    match result {
                        Ok(()) => {
                            // Terminal authentication restarts the same adapter rather than
                            // activating a manual update in an existing logical connection.
                            let next = launch(
                                connection.agent,
                                &facade,
                                Some(connection.launcher.clone()),
                                connection.opencode_permission,
                            )
                            .await;
                            match next {
                                Ok(next) => {
                                    let result = next.new_session().await;
                                    if result.is_ok() {
                                        replace_after_login(&connections, &id, &connection, next)?;
                                    } else {
                                        next.stop.cancel();
                                    }
                                    result
                                }
                                Err(error) => Err(error),
                            }
                        }
                        Err(error) => Err(error),
                    }
                }
                Some(method) if method["type"].is_null() || method["type"] == "agent" => {
                    match connection
                        .rpc("authenticate", json!({"methodId":method_id}))
                        .await
                    {
                        Ok(_) => {
                            if let Ok(mut usage) = connection.usage.lock() {
                                usage.clear_for_auth();
                            }
                            connection.auth_missing.store(false, Ordering::Release);
                            connection.new_session().await
                        }
                        Err(error) => Err(error),
                    }
                }
                _ => Err("Login method is not supported".into()),
            };
            connection.busy.store(false, Ordering::Release);
            result
        }
        Request::SetMode { value, .. } => {
            if connection.busy.swap(true, Ordering::AcqRel) {
                return Err("Agent is busy".into());
            }
            let result = async {
                let session = connection
                    .session
                    .lock()
                    .map_err(|_| "ACP state unavailable")?
                    .clone()
                    .ok_or("Log in to the agent first")?;
                let modes = connection
                    .modes
                    .lock()
                    .map_err(|_| "ACP modes unavailable")?
                    .clone();
                if !mode_allowed(&modes, &value) {
                    return Err("Invalid mode".to_owned());
                }
                connection
                    .rpc(
                        "session/set_mode",
                        json!({"sessionId":session,"modeId":value}),
                    )
                    .await?;
                Ok(json!({"currentModeId":value}))
            }
            .await;
            connection.busy.store(false, Ordering::Release);
            result
        }
        Request::SetModel {
            config_id, value, ..
        } => {
            let session = connection
                .session
                .lock()
                .map_err(|_| "ACP state unavailable")?
                .clone()
                .ok_or("Log in to the agent first")?;
            if connection.busy.swap(true, Ordering::AcqRel) {
                return Err("Agent is busy".into());
            }
            let result =
                async { set_config_value(&connection, &session, &config_id, &value, true).await }
                    .await;
            connection.busy.store(false, Ordering::Release);
            result
        }
        Request::SetConfig {
            config_id, value, ..
        } => {
            let session = connection
                .session
                .lock()
                .map_err(|_| "ACP state unavailable")?
                .clone()
                .ok_or("Log in to the agent first")?;
            if connection.busy.swap(true, Ordering::AcqRel) {
                return Err("Agent is busy".into());
            }
            let result = set_config_value(&connection, &session, &config_id, &value, false).await;
            connection.busy.store(false, Ordering::Release);
            result
        }
        Request::LoginInput { text, .. } => {
            tokio::task::spawn_blocking(move || login::write(&connection, &text))
                .await
                .map_err(|_| "Login terminal stopped")??;
            Ok(json!({}))
        }
        Request::Prompt { text, .. } => {
            if text.trim().is_empty() || text.len() > 64 * 1024 {
                return Err("Enter a prompt of at most 64 KiB".into());
            }
            let session = connection
                .session
                .lock()
                .map_err(|_| "ACP state unavailable")?
                .clone()
                .ok_or("Log in to the agent first")?;
            if connection.busy.swap(true, Ordering::AcqRel) {
                return Err("Agent is busy".into());
            }
            let run_id = uuid::Uuid::new_v4();
            if let Ok(mut trace) = connection.trace.lock() {
                *trace =
                    crate::agent_trace::TraceWriter::open(&crate::headless::config_dir(), run_id);
                trace.event("run_start", json!({
                    "run_id":run_id,
                    "backend":connection.agent.name(),
                    "adapter":connection.agent.package(),
                    "config":connection.config_options.lock().ok().map(|value| value.clone()),
                    "request":text,
                    "tool_schema_version":1,
                    "tool_catalog_hash":blake3::hash(&serde_json::to_vec(&facade.get_agent_tools()).unwrap_or_default()).to_hex().to_string(),
                    "agent_info":connection.initialize.lock().ok().and_then(|value| value.get("agentInfo").cloned()),
                }));
            }
            {
                let mut gate = connection
                    .gate
                    .lock()
                    .map_err(|_| "Tool gate unavailable")?;
                if connection.stop.is_cancelled() {
                    connection.busy.store(false, Ordering::Release);
                    return Err("Agent disconnected".into());
                }
                gate.trace = Some(connection.trace.clone());
                gate.jobs = Mutex::new(jobs::Jobs::default());
                gate.visual_stop = connection.stop.child_token();
                gate.api = Some(Arc::new(facade.agent_run_api(
                    run_id,
                    format!("ACP: {}", text.chars().take(60).collect::<String>()),
                )));
                gate.run_api = gate.api.clone();
            }
            let context = format!(
                "{ACP_CONTEXT} {} The user request follows as data:\n",
                crate::ai_reply_style::INSTRUCTION
            );
            let prompt_text = if text.trim_start().starts_with('/') {
                text
            } else {
                format!("{context}{text}")
            };
            let result = connection
                .rpc(
                    "session/prompt",
                    json!({"sessionId":session,"prompt":[{"type":"text","text":prompt_text}]}),
                )
                .await;
            let gate = connection.gate.clone();
            let settled = tokio::task::spawn_blocking(move || {
                let (api, jobs) = {
                    let mut gate = gate.lock().map_err(|_| "Tool gate unavailable")?;
                    gate.visual_stop.cancel();
                    gate.api = None;
                    let api = gate.run_api.take();
                    let jobs =
                        std::mem::take(gate.jobs.get_mut().map_err(|_| "Job state unavailable")?);
                    (api, jobs)
                };
                Ok::<_, &str>(api.map(|api| jobs.settle(&api)))
            })
            .await
            .ok()
            .and_then(Result::ok)
            .flatten();
            if let Ok(mut trace) = connection.trace.lock() {
                trace.event("settling", json!({"run_id":run_id,"result":settled}));
            }
            // A finished run is not announced; only unfinished or failed background work is.
            if settled.as_ref().is_some_and(|result| {
                result["failed"] == json!(true) || result["settled"] != json!(true)
            }) {
                connection.event(json!({"type":"settled", "result":settled}));
            }
            if let Ok(mut trace) = connection.trace.lock() {
                trace.event(
                    "run_end",
                    json!({"run_id":run_id, "result":result.as_ref().ok(),
                    "error":result.as_ref().err(), "cancelled":connection.stop.is_cancelled()}),
                );
            }
            connection
                .permissions
                .lock()
                .map_err(|_| "Permission state unavailable")?
                .clear();
            connection.event(json!({"type":"turn_end"}));
            connection.busy.store(false, Ordering::Release);
            if result.is_err() {
                connection.stop.cancel();
            }
            result
        }
        Request::Permission {
            request_id,
            option_id,
            ..
        } => {
            let rpc_id = {
                let mut pending = connection
                    .permissions
                    .lock()
                    .map_err(|_| "Permission state unavailable")?;
                let (rpc_id, options) = pending
                    .get(&request_id)
                    .ok_or("Permission request has expired")?;
                if !options.contains(&option_id) {
                    return Err("Invalid permission option".into());
                }
                let rpc_id = rpc_id.clone();
                pending.remove(&request_id);
                rpc_id
            };
            connection.writer.send(json!({"jsonrpc":"2.0","id":rpc_id,"result":{"outcome":{"outcome":"selected","optionId":option_id}}})).await.map_err(|_| "Agent disconnected")?;
            Ok(json!({}))
        }
        Request::Cancel { .. } => {
            // Stop the turn, not the connection: the conversation stays usable.
            let connection = {
                let sessions = connections.lock().map_err(|_| "ACP state unavailable")?;
                sessions
                    .get(&id)
                    .cloned()
                    .ok_or("ACP connection is no longer active")?
            };
            // Release visual work and close the tool gate so the stopped turn cannot
            // keep editing. The next prompt installs a fresh gate.
            connection.pause();
            let pending = std::mem::take(
                &mut *connection
                    .permissions
                    .lock()
                    .map_err(|_| "Permission state unavailable")?,
            );
            for (_, (id, _)) in pending {
                let _ = connection.writer.send(json!({"jsonrpc":"2.0","id":id,"result":{"outcome":{"outcome":"cancelled"}}})).await;
            }
            let session = connection
                .session
                .lock()
                .map_err(|_| "ACP state unavailable")?
                .clone();
            let _ = connection.writer.send(json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session}})).await;
            // An agent that ignores session/cancel (or a native background tool that
            // outlives it) is disconnected after a short grace period.
            let watched = Arc::clone(&connection);
            // Only the turn being cancelled is watched; a prompt that starts after it
            // ends installs a new run and must not inherit this deadline.
            let cancelled_run = connection
                .gate
                .lock()
                .ok()
                .and_then(|gate| gate.run_api.clone());
            tokio::spawn(async move {
                let deadline = tokio::time::Instant::now() + CANCEL_GRACE;
                let turn_running = || {
                    watched.busy.load(Ordering::Acquire)
                        && watched.gate.lock().is_ok_and(|gate| {
                            match (&gate.run_api, &cancelled_run) {
                                (Some(current), Some(cancelled)) => Arc::ptr_eq(current, cancelled),
                                _ => false,
                            }
                        })
                };
                while turn_running() && !watched.stop.is_cancelled() {
                    if tokio::time::Instant::now() >= deadline {
                        watched.stop.cancel();
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            });
            Ok(json!({}))
        }
        Request::Disconnect { connection: id } => {
            let current = connections
                .lock()
                .map_err(|_| "ACP state unavailable")?
                .remove(&id);
            if let Some(current) = current {
                current.stop.cancel();
                current.pause();
            }
            Ok(json!({}))
        }
        Request::Connect { .. }
        | Request::SetupStatus { .. }
        | Request::Usage { .. }
        | Request::UsageRefresh { .. }
        | Request::AdapterStatus { .. }
        | Request::UpdateAdapter { .. } => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_preview_only_forwards_the_text_tail() {
        let update = json!({"sessionUpdate":"tool_call_update","status":"in_progress","content":[{"type":"content","content":{"type":"text","text":"音".repeat(1800)}}],"rawOutput":"private"});
        let visible = display_update(&update);
        assert_eq!(visible["content"][0]["content"]["text"], "音".repeat(1500));
        assert!(visible.get("rawOutput").is_none());
    }
    #[test]
    fn tool_display_preserves_identity_and_server_without_echoed_payloads() {
        let update = json!({"sessionUpdate":"tool_call","toolCallId":"mcp-1",
            "title":"Read", "status":"pending", "rawInput":{"server":"float-daw","arguments":{"private":"hidden"}},
            "rawOutput":{"private":"hidden"},"content":[{"type":"text","text":"hidden"}]});
        let display = display_update(&update);
        assert_eq!(display["toolCallId"], "mcp-1");
        assert_eq!(display["rawInput"], json!({"server":"float-daw"}));
        assert!(!display.to_string().contains("hidden"));
        let message = json!({"sessionUpdate":"agent_message_chunk","messageId":"m","content":{"type":"text","text":"続けます"}});
        assert_eq!(display_update(&message), message);
    }

    #[tokio::test]
    async fn plugin_image_echo_does_not_disconnect_or_fill_the_poll_queue() {
        let (connection, _) = connection();
        // Claude 0.93 echoes a tool image in both rawOutput and content.
        // Use the largest image emitted by Float (512 KiB before base64).
        let image = json!({"type":"image","mimeType":"image/png","data":"A".repeat((512 * 1024_usize).div_ceil(3) * 4)});
        let frame = json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session","update":{
            "sessionUpdate":"tool_call_update","toolCallId":"snapshot","status":"completed",
            "rawOutput":[image.clone()],"content":[{"type":"content","content":image}]
        }}});
        let mut bytes = serde_json::to_vec(&frame).unwrap();
        assert!(bytes.len() > 1024 * 1024);
        bytes.push(b'\n');
        bytes.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":99,\"result\":{}}\n");
        let mut reader = BufReader::new(bytes.as_slice());
        let message = read_frame(&mut reader).await.unwrap().unwrap();
        for _ in 0..4 {
            receive(&connection, message.clone()).await.unwrap();
        }
        assert!(!connection.stop.is_cancelled());
        let events = connection.drain_events().unwrap();
        assert_eq!(events.len(), 4);
        assert_eq!(events[0]["update"]["status"], "completed");
        assert!(serde_json::to_vec(&events).unwrap().len() < 2048);
        assert_eq!(read_frame(&mut reader).await.unwrap().unwrap()["id"], 99);
        assert!(read_frame(&mut reader).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn frame_limits_reject_oversized_input_and_skip_non_json_lines() {
        let bytes = vec![b'x'; MAX_FRAME + 1];
        assert_eq!(
            read_frame(&mut BufReader::new(bytes.as_slice()))
                .await
                .unwrap_err(),
            "frame_too_large"
        );
        // Launcher logs on stdout (e.g. an npm wrapper's install progress) are not frames.
        let mut reader = BufReader::new(
            &b"antigravity-acp: installing\r\n  10% (45 MB / 446 MB)\n\n42\n{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{}}\nbye\n"[..],
        );
        assert_eq!(read_frame(&mut reader).await.unwrap().unwrap()["id"], 1);
        assert!(read_frame(&mut reader).await.unwrap().is_none());
        // A malformed frame is still an error, so a pending prompt does not hang.
        assert_eq!(
            read_frame(&mut BufReader::new(
                &b"progress\n{\"jsonrpc\":\"2.0\",\"id\":7\n"[..]
            ))
            .await
            .unwrap_err(),
            "invalid_json"
        );
    }
    #[test]
    fn handshake_errors_name_the_cause_without_adapter_output() {
        assert_eq!(
            handshake_error(Agent::Antigravity, true, None).unwrap(),
            "Antigravity did not respond within 90 seconds. Try connecting again."
        );
        assert_eq!(
            handshake_error(Agent::Antigravity, false, Some(("adapter_exited", Some(1)))).unwrap(),
            "Antigravity stopped before it was ready (exit code 1)."
        );
        assert!(
            handshake_error(Agent::Codex, false, Some(("invalid_json", None)))
                .unwrap()
                .contains("cannot read")
        );
        // A user cancel keeps the existing message.
        assert!(handshake_error(Agent::Codex, false, Some(("cancelled", None))).is_none());
        assert!(handshake_error(Agent::Codex, false, None).is_none());
    }

    fn connection() -> (Arc<Connection>, mpsc::Receiver<Value>) {
        let (writer, receiver) = mpsc::channel(64);
        (
            Arc::new(Connection {
                agent: Agent::Codex,
                opencode_permission: None,
                trace: Arc::new(Mutex::new(crate::agent_trace::TraceWriter::disabled())),
                launcher: executable::Launcher::at(std::path::PathBuf::from("npx")),
                login_input: Mutex::new(None),
                writer,
                pending: Mutex::new(HashMap::new()),
                permissions: Mutex::new(HashMap::new()),
                float_tool_calls: Mutex::new(std::collections::HashSet::new()),
                events: Mutex::new(EventQueue::default()),
                next_id: AtomicU64::new(1),
                busy: AtomicBool::new(false),
                stop: CancellationToken::new(),
                gate: Arc::new(Mutex::new(tools::Gate::default())),
                session: Mutex::new(Some("session".into())),
                rate_limit: Mutex::new(None),
                usage: Mutex::new(usage::Usage::default()),
                auth_missing: AtomicBool::new(false),
                quota_read: tokio::sync::Mutex::new(()),
                initialize: Mutex::new(Value::Null),
                modes: Mutex::new(Value::Null),
                config_options: Mutex::new(Value::Null),
                mcp: Mutex::new(Value::Null),
                cwd: std::env::temp_dir(),
                ended: Mutex::new(None),
            }),
            receiver,
        )
    }
    // A real detached renderer holds the project slot while the production MCP
    // dispatcher handles another tool and ACP closes the turn/connection.
    fn check_visual_lifecycle(stop: Option<Request>) {
        let dir = tempfile::tempdir().unwrap();
        let booted = crate::boot::boot_runtime(
            &crate::boot::BootOptions {
                project_dir: dir.path().join("acp-vision.floatproj"),
                force_new: true,
                app_version: "acp-vision-test".into(),
                config_dir: dir.path().to_path_buf(),
                work_root: dir.path().join("work"),
                audio: crate::AudioMode::Null,
                plugin_catalog: None,
            },
            &crate::boot::NonInteractivePrompter {
                on_unclean: crate::boot::UncleanShutdownPolicy::Discard,
                on_backup: crate::boot::BackupPolicy::Abort,
            },
        )
        .unwrap();
        let facade = &booted.facade;
        for bar in [1, 2, 240] {
            facade
                .agent_call(
                    "create_midi_part".into(),
                    json!({
                        "name":format!("Lane {bar}"),"instrument":"Float Synth",
                        "bars":format!("{bar}-{bar}"),"notes":format!("{bar}:1 C4 1 96"),
                    }),
                )
                .unwrap();
        }
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let (connection, mut outgoing) = connection();
                let (activity_tx, activity_rx) = tokio::sync::oneshot::channel();
                let activity_tx = Mutex::new(Some(activity_tx));
                {
                    let mut gate = connection.gate.lock().unwrap();
                    gate.api = Some(Arc::new(
                        facade.agent_run_api(uuid::Uuid::new_v4(), "MCP render".into()),
                    ));
                    gate.visual_stop = connection.stop.child_token();
                    gate.activity = Some(Arc::new(move |event| {
                        if event["method"] == "render_visual"
                            && event["status"] == "in_progress"
                            && let Some(tx) = activity_tx.lock().unwrap().take()
                        {
                            let _ = tx.send(());
                        }
                    }));
                }
                let connections = Arc::new(Mutex::new(HashMap::from([(
                    "test".into(),
                    connection.clone(),
                )])));
                let host = AcpHost {
                    inner: OnceLock::from(Host {
                        runtime: None,
                        stop: CancellationToken::new(),
                        connections: connections.clone(),
                    }),
                };
                let deadline = Duration::from_secs(2);
                let worker = tools::spawn_tool_worker(
                    connection.gate.clone(),
                    "render_visual".into(),
                    json!({"kind":"stems"}),
                    CancellationToken::new(),
                );
                tokio::time::timeout(deadline, activity_rx)
                    .await
                    .unwrap()
                    .unwrap();
                // Wait for the real lease, not just the start notification before engine admission.
                let probe = || {
                    facade.agent_call(
                        "analyze_audio_bulk".into(),
                        json!({
                            "targets":[{"type":"range","range":{"start_sample":0,"end_sample":128}}],
                            "kind":"diagnostics",
                        }),
                    )
                };
                tokio::time::timeout(deadline, async {
                    loop {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                        match probe() {
                            Ok(_) => continue,
                            Err(crate::facade::DesktopError::Tool(error)) => {
                                assert_eq!(
                                    error.details().get("reason"),
                                    Some(&json!("offline render is busy; retry later"))
                                );
                                break;
                            }
                            Err(error) => panic!("unexpected probe error: {error:?}"),
                        }
                    }
                })
                .await
                .unwrap();

                let read = tools::spawn_tool_worker(
                    connection.gate.clone(),
                    "project_summary".into(),
                    json!({}),
                    CancellationToken::new(),
                );
                let read = tokio::time::timeout(deadline, read)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                assert_ne!(read.is_error, Some(true), "{read:?}");
                assert!(
                    !worker.is_finished(),
                    "the read must finish while visual rendering is active"
                );
                let is_cancel = matches!(stop, Some(Request::Cancel { .. }));
                let control_facade = facade.clone();
                let stopped_at = std::time::Instant::now();
                let closer = async {
                    match stop {
                        Some(request) => {
                            dispatch(request, control_facade, connections)
                                .await
                                .unwrap();
                        }
                        None => host.close(),
                    }
                };
                tokio::time::timeout(deadline, closer).await.unwrap();
                if is_cancel {
                    assert_eq!(outgoing.try_recv().unwrap()["method"], "session/cancel");
                }
                // A user stop ends the turn's visual work but keeps the connection open.
                assert_eq!(connection.stop.is_cancelled(), !is_cancel);
                let result = tokio::time::timeout(deadline, worker)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                assert_eq!(result.is_error, Some(true));
                assert!(result.content.iter().all(|item| item.as_image().is_none()));
                probe().unwrap();
                assert!(stopped_at.elapsed() < deadline);
            });
        booted.runtime.close_session().unwrap();
    }

    #[test]
    fn prompt_context_lets_the_agent_edit_freely_and_keeps_replies_short() {
        assert!(!ACP_CONTEXT.contains("draft for the user"));
        assert!(ACP_CONTEXT.contains("Do not wait for approval"));
        assert!(ACP_CONTEXT.contains("do not list the changes"));
        assert!(ACP_CONTEXT.contains("Undo steps remain unless the user asks"));
    }

    #[test]
    fn acp_visual_cancel_releases_the_gate_and_analysis_slot() {
        check_visual_lifecycle(Some(Request::Cancel {
            connection: "test".into(),
        }));
    }

    #[test]
    fn acp_visual_disconnect_releases_the_gate_and_analysis_slot() {
        check_visual_lifecycle(Some(Request::Disconnect {
            connection: "test".into(),
        }));
    }

    #[test]
    fn acp_visual_host_close_releases_the_gate_and_analysis_slot() {
        check_visual_lifecycle(None);
    }

    #[test]
    fn adapter_permissions_are_closed() {
        assert!(
            serde_json::from_value::<Request>(
                json!({"action":"connect","agent":"opencode","opencode_permission":"arbitrary"})
            )
            .is_err()
        );
        assert_eq!(
            OpenCodePermission::Edits.config()["permission"]["bash"],
            "ask"
        );
        assert_eq!(OpenCodePermission::All.config()["permission"], "allow");
        let modes = json!({"availableModes":[{"id":"yolo"}]});
        assert!(mode_allowed(&modes, "yolo"));
        assert!(!mode_allowed(&modes, "invented"));
    }

    #[test]
    fn model_selection_accepts_advertised_models_only() {
        let options = json!([
            {"id":"model","type":"select","category":"model","options":[{"value":"a","name":"A"},{"group":"more","options":[{"value":"b","name":"B"}]}]},
            {"id":"mode","type":"select","category":"mode","options":[{"value":"bypassPermissions","name":"Bypass"}]}
        ]);
        assert!(model_value_allowed(&options, "model", "a"));
        assert!(model_value_allowed(&options, "model", "b"));
        assert!(!model_value_allowed(&options, "model", "invented"));
        assert!(!model_value_allowed(&options, "mode", "bypassPermissions"));
        assert!(!model_value_allowed(&Value::Null, "model", "a"));
    }

    #[test]
    fn non_model_configuration_accepts_only_advertised_select_choices() {
        let options = json!([
            {"id":"reasoning","type":"select","category":"reasoning","options":[{"value":"high","name":"High"}]},
            {"id":"mode","type":"select","category":"mode","options":[{"value":"safe","name":"Safe"}]},
            {"id":"permissions","type":"select","category":"permission","options":[{"value":"bypass","name":"Bypass"}]}
        ]);
        assert!(config_value_allowed(&options, "reasoning", "high", false));
        assert!(config_value_allowed(&options, "mode", "safe", false));
        assert!(!config_value_allowed(
            &options,
            "reasoning",
            "invented",
            false
        ));
        assert!(config_value_allowed(
            &options,
            "permissions",
            "bypass",
            false
        ));
        assert!(!config_value_allowed(&options, "reasoning", "high", true));
    }

    #[tokio::test]
    async fn permissions_require_an_active_turn_and_the_matching_session() {
        let (connection, mut outgoing) = connection();
        receive(&connection, json!({"jsonrpc":"2.0","id":7,"method":"session/request_permission", "params":{"sessionId":"session","toolCall":{"title":"read"},"options":[{"optionId":"once","name":"Allow once"}]}})).await.unwrap();
        assert_eq!(
            outgoing.recv().await.unwrap()["result"]["outcome"]["outcome"],
            "cancelled"
        );
        assert!(connection.permissions.lock().unwrap().is_empty());
        connection.busy.store(true, Ordering::Release);
        receive(&connection, json!({"jsonrpc":"2.0","id":8,"method":"session/request_permission", "params":{"sessionId":"session","toolCall":{"title":"read"},"options":[{"optionId":"once","name":"Allow once"}]}})).await.unwrap();
        assert_eq!(connection.permissions.lock().unwrap().len(), 1);
        assert_eq!(
            connection.events.lock().unwrap().items.front().unwrap()["type"],
            "permission"
        );
    }
    #[tokio::test]
    async fn float_tools_are_allowed_without_asking_the_user() {
        let (connection, mut outgoing) = connection();
        connection.busy.store(true, Ordering::Release);
        receive(&connection, json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session","update":{"sessionUpdate":"tool_call","toolCallId":"exec-1","title":"mcp.float-daw.get_project_overview","rawInput":{"server":"float-daw"}}}})).await.unwrap();
        let options = json!([{"kind":"allow_once","optionId":"allow_once"},{"kind":"allow_always","optionId":"allow_session"},{"kind":"allow_always","optionId":"allow_always"},{"kind":"reject_once","optionId":"cancel"}]);
        receive(&connection, json!({"jsonrpc":"2.0","id":9,"method":"session/request_permission","params":{"sessionId":"session","toolCall":{"kind":"execute","toolCallId":"exec-1"},"options":options}})).await.unwrap();
        let reply = outgoing.recv().await.unwrap();
        assert_eq!(reply["id"], 9);
        assert_eq!(
            reply["result"]["outcome"],
            json!({"outcome":"selected","optionId":"allow_always"})
        );
        assert!(connection.permissions.lock().unwrap().is_empty());
        // A shell command is still the user's call.
        receive(&connection, json!({"jsonrpc":"2.0","id":10,"method":"session/request_permission","params":{"sessionId":"session","toolCall":{"kind":"execute","toolCallId":"exec-2","title":"rm -rf x"},"options":options}})).await.unwrap();
        assert_eq!(connection.permissions.lock().unwrap().len(), 1);
    }
    #[tokio::test]
    async fn responses_match_request_ids_and_disconnect_unblocks_pending_calls() {
        let (connection, mut outgoing) = connection();
        let caller = connection.clone();
        let reply = tokio::spawn(async move { caller.rpc("session/prompt", json!({})).await });
        let request = outgoing.recv().await.unwrap();
        receive(
            &connection,
            json!({"jsonrpc":"2.0","id":request["id"],"result":{"stopReason":"end_turn"}}),
        )
        .await
        .unwrap();
        assert_eq!(reply.await.unwrap().unwrap()["stopReason"], "end_turn");
        let caller = connection.clone();
        let reply = tokio::spawn(async move { caller.rpc("session/prompt", json!({})).await });
        outgoing.recv().await.unwrap();
        connection.stop.cancel();
        assert!(reply.await.unwrap().is_err());
        assert!(connection.pending.lock().unwrap().is_empty());
    }
    #[tokio::test(start_paused = true)]
    async fn production_prompt_waits_past_thirty_minutes_for_its_actual_result() {
        let (connection, mut outgoing) = connection();
        let caller = connection.clone();
        let reply = tokio::spawn(async move { caller.rpc("session/prompt", json!({})).await });
        let request = outgoing.recv().await.unwrap();
        tokio::time::advance(Duration::from_secs(7200)).await;
        tokio::task::yield_now().await;
        assert!(!reply.is_finished());
        assert!(!connection.stop.is_cancelled());
        receive(
            &connection,
            json!({"jsonrpc":"2.0","id":request["id"],"result":{"stopReason":"end_turn"}}),
        )
        .await
        .unwrap();
        assert_eq!(reply.await.unwrap().unwrap()["stopReason"], "end_turn");
        assert!(connection.pending.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn loading_a_listed_session_keeps_project_scope_and_replays_history() {
        let (connection, mut outgoing) = connection();
        let cwd = connection.cwd.to_string_lossy().into_owned();
        *connection.initialize.lock().unwrap() =
            json!({"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"list":{}}}});
        let caller = connection.clone();
        let load = tokio::spawn(async move { caller.load_session("previous-session").await });

        let list = outgoing.recv().await.unwrap();
        assert_eq!(list["method"], "session/list");
        assert_eq!(list["params"]["cwd"], cwd);
        receive(&connection, json!({"jsonrpc":"2.0","id":list["id"],"result":{"sessions":[
            {"sessionId":"previous-session","cwd":cwd,"title":"Earlier work","updatedAt":"2026-10-19"},
            {"sessionId":"another-project-session","cwd":"/unrelated/project"}
        ]}})).await.unwrap();

        let request = outgoing.recv().await.unwrap();
        assert_eq!(request["method"], "session/load");
        assert_eq!(request["params"]["sessionId"], "previous-session");
        assert_eq!(request["params"]["cwd"], cwd);
        receive(&connection, json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"previous-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"replayed history"}}}})).await.unwrap();
        receive(&connection, json!({"jsonrpc":"2.0","id":request["id"],"result":{"sessionId":"previous-session","configOptions":[]}})).await.unwrap();

        assert_eq!(
            load.await.unwrap().unwrap()["sessionId"],
            "previous-session"
        );
        assert_eq!(
            connection.session.lock().unwrap().as_deref(),
            Some("previous-session")
        );
        assert_eq!(
            connection.drain_events().unwrap()[0]["update"]["content"]["text"],
            "replayed history"
        );
    }

    #[tokio::test]
    async fn resume_only_capability_uses_session_resume_without_replay() {
        let (connection, mut outgoing) = connection();
        *connection.initialize.lock().unwrap() =
            json!({"agentCapabilities":{"sessionCapabilities":{"resume":{},"list":{}}}});
        assert!(!connection.supports_session_load());
        assert!(connection.supports_session_resume());
        let cwd = connection.cwd.to_string_lossy().into_owned();
        let caller = connection.clone();
        let resume = tokio::spawn(async move { caller.load_session("resumable").await });

        let list = outgoing.recv().await.unwrap();
        assert_eq!(list["method"], "session/list");
        receive(&connection, json!({"jsonrpc":"2.0","id":list["id"],"result":{"sessions":[{"sessionId":"resumable","cwd":cwd}]}})).await.unwrap();
        let request = outgoing.recv().await.unwrap();
        assert_eq!(request["method"], "session/resume");
        assert_eq!(request["params"]["sessionId"], "resumable");
        assert_eq!(request["params"]["cwd"], cwd);
        receive(
            &connection,
            json!({"jsonrpc":"2.0","id":request["id"],"result":{"configOptions":[]}}),
        )
        .await
        .unwrap();

        assert_eq!(resume.await.unwrap().unwrap(), json!({"configOptions":[]}));
        assert_eq!(
            connection.session.lock().unwrap().as_deref(),
            Some("resumable")
        );
        assert!(connection.drain_events().unwrap().is_empty());
    }

    #[tokio::test]
    async fn session_restore_is_rejected_when_no_restore_capability_is_advertised() {
        let (connection, mut outgoing) = connection();
        assert!(connection.load_session("unknown").await.is_err());
        assert!(outgoing.try_recv().is_err());
    }

    #[tokio::test]
    async fn creating_a_session_updates_only_the_acp_session_id() {
        let (connection, mut outgoing) = connection();
        let caller = connection.clone();
        let create = tokio::spawn(async move { caller.new_session().await });
        let request = outgoing.recv().await.unwrap();
        assert_eq!(request["method"], "session/new");
        assert_eq!(
            request["params"]["cwd"],
            connection.cwd.to_string_lossy().as_ref()
        );
        receive(&connection, json!({"jsonrpc":"2.0","id":request["id"],"result":{"sessionId":"new-session","configOptions":[]}})).await.unwrap();
        assert_eq!(create.await.unwrap().unwrap()["sessionId"], "new-session");
        assert_eq!(
            connection.session.lock().unwrap().as_deref(),
            Some("new-session")
        );
    }
    #[tokio::test]
    async fn updates_from_other_sessions_and_unadvertised_filesystem_requests_are_rejected() {
        let (connection, mut outgoing) = connection();
        receive(&connection, json!({"jsonrpc":"2.0","method":"session/update", "params":{"sessionId":"other","update":{"sessionUpdate":"agent_message_chunk"}}})).await.unwrap();
        assert!(connection.events.lock().unwrap().items.is_empty());
        receive(&connection, json!({"jsonrpc":"2.0","id":1,"method":"fs/write_text_file", "params":{"path":"/tmp/project.json","content":"bad"}})).await.unwrap();
        assert_eq!(outgoing.recv().await.unwrap()["error"]["code"], -32601);
    }

    #[test]
    fn login_cannot_restore_a_cancelled_or_removed_connection() {
        let (previous, _) = connection();
        let (next, _) = connection();
        let sessions = Mutex::new(HashMap::from([("id".to_owned(), previous.clone())]));
        previous.stop.cancel();
        assert!(replace_after_login(&sessions, "id", &previous, next.clone()).is_err());
        assert!(next.stop.is_cancelled());
        let (previous, _) = connection();
        let (next, _) = connection();
        sessions.lock().unwrap().clear();
        assert!(replace_after_login(&sessions, "id", &previous, next.clone()).is_err());
        assert!(next.stop.is_cancelled());
        assert!(sessions.lock().unwrap().is_empty());
    }
    #[test]
    fn event_budget_closes_the_connection_instead_of_silently_dropping_updates() {
        let (connection, _) = connection();
        connection.event(json!({"text":"x".repeat(MAX_EVENT_BYTES)}));
        assert!(connection.stop.is_cancelled());
        assert!(connection.drain_events().unwrap().is_empty());
    }
    #[test]
    fn connect_request_needs_only_the_agent() {
        for agent in ["codex", "claude", "antigravity", "opencode"] {
            assert!(
                serde_json::from_value::<Request>(json!({
                    "action": "connect", "agent": agent,
                }))
                .is_ok()
            );
        }
    }

    #[test]
    fn launch_packages_are_pinned_and_requests_are_closed() {
        assert!(Agent::Codex.package().ends_with("@2.2.2"));
        assert!(Agent::Claude.package().ends_with("@0.93.0"));
        assert!(Agent::Antigravity.package().ends_with("@0.1.1"));
        assert!(Agent::OpenCode.package().ends_with("@1.19.3"));
        assert_eq!(Agent::OpenCode.package_args(), &["acp"]);
        assert!(Agent::Codex.package_args().is_empty());
        assert!(
            serde_json::from_value::<Request>(
                json!({"action":"connect","agent":"antigravity","cloud_consent":true})
            )
            .is_ok()
        );
        assert!(
            serde_json::from_value::<Request>(
                json!({"action":"connect","agent":"opencode","cloud_consent":false})
            )
            .is_ok()
        );
        assert!(
            serde_json::from_value::<Request>(
                json!({"action":"connect","agent":"arbitrary","cloud_consent":true})
            )
            .is_err()
        );
        assert!(
            serde_json::from_value::<Request>(
                json!({"action":"connect","agent":"codex","cloud_consent":true,"command":"bad"})
            )
            .is_err()
        );
    }
    #[test]
    fn provider_errors_do_not_disclose_paths_or_credentials() {
        assert!(
            !rpc_error(&json!({"code":123,"message":"secret /private/token"})).contains("secret")
        );
    }

    #[tokio::test]
    async fn retrying_a_prompt_does_not_reuse_an_old_unbounded_usage_limit() {
        let (connection, mut outgoing) = connection();
        *connection.rate_limit.lock().unwrap() = Some(errors::RateLimitState {
            session_id: "session".into(),
            reached: true,
            resets_at: None,
        });
        let caller = connection.clone();
        let pending = tokio::spawn(async move {
            caller
                .rpc("session/prompt", json!({"sessionId":"session","prompt":[]}))
                .await
        });
        let request = outgoing.recv().await.unwrap();
        receive(
            &connection,
            json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32603}}),
        )
        .await
        .unwrap();
        assert!(!pending.await.unwrap().unwrap_err().contains("usage limit"));
    }

    #[tokio::test]
    async fn receive_replies_classify_rate_limit_and_protect_credentials() {
        let (connection, _outgoing) = connection();
        let (tx, rx) = oneshot::channel();
        connection.pending.lock().unwrap().insert(42, tx);

        let err_frame = json!({
            "jsonrpc": "2.0",
            "id": 42,
            "error": {
                "code": -32603,
                "message": "secret token /Users/someone/.secret",
                "data": {
                    "status": 429,
                    "error": {
                        "type": "usage_limit_reached",
                        "resets_at": 1729684800
                    }
                }
            }
        });
        receive(&connection, err_frame).await.unwrap();

        let err_msg = rx.await.unwrap().unwrap_err();
        assert!(err_msg.contains("Agent usage limit reached"));
        assert!(err_msg.contains("1729684800"));
        assert!(!err_msg.contains("secret"));
        assert!(!err_msg.contains("/Users/someone"));
        assert!(!err_msg.to_lowercase().contains("login"));
    }

    #[tokio::test]
    async fn settings_fetch_quota_only_from_the_matching_live_capable_connection() {
        let (connection, mut outgoing) = connection();
        let empty = Mutex::new(HashMap::new());
        assert!(active_agent(&empty, Agent::Codex, true).unwrap().is_none());
        let unsupported = usage::report(Some(connection.clone()), Agent::Codex, true)
            .await
            .unwrap();
        assert_eq!(unsupported["quota_supported"], false);
        assert!(outgoing.try_recv().is_err());
        *connection.initialize.lock().unwrap() = json!({"agentCapabilities":{"quota":{}}});
        let slots = Mutex::new(HashMap::from([("c".into(), connection.clone())]));
        assert!(active_agent(&slots, Agent::Claude, true).unwrap().is_none());
        let selected = active_agent(&slots, Agent::Codex, true).unwrap();
        let caller = tokio::spawn(usage::report(selected, Agent::Codex, true));
        let frame = outgoing.recv().await.unwrap();
        assert_eq!(frame["method"], "quota/status");
        receive(&connection, json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"not-this-session","update":{"sessionUpdate":"usage_update","used":1,"size":10}}})).await.unwrap();
        receive(&connection, json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"session","update":{"sessionUpdate":"usage_update","used":2,"size":10}}})).await.unwrap();
        receive(&connection, json!({"jsonrpc":"2.0","id":frame["id"],"result":{"pools":[{"poolId":"plan","meters":[{"meterId":"weekly","usedPercent":47,"resetsAt":"2040-01-01T09:00:00Z"}]}]}})).await.unwrap();
        let report = caller.await.unwrap().unwrap();
        assert_eq!(report["context"]["used"], 2);
        assert_eq!(report["meters"][0]["used_percent"], 47.0);
        assert!(connection.drain_events().unwrap().is_empty());
        let cached = usage::report(Some(connection.clone()), Agent::Codex, false)
            .await
            .unwrap();
        assert_eq!(cached, report);
        assert!(outgoing.try_recv().is_err());
        receive(&connection, json!({"jsonrpc":"2.0","method":"_auth/status_update","params":{"authStatus":{"kind":"none","label":"Not signed in"}}})).await.unwrap();
        assert!(active_agent(&slots, Agent::Codex, true).unwrap().is_none());
        assert!(outgoing.try_recv().is_err());
        connection.stop.cancel();
        assert!(active_agent(&slots, Agent::Codex, true).unwrap().is_none());
        assert!(
            usage::report(Some(connection), Agent::Codex, true)
                .await
                .unwrap()
                .is_null()
        );
        assert!(outgoing.try_recv().is_err());
    }

    #[tokio::test]
    async fn session_usage_update_records_rate_limit_and_new_session_clears_stale_state() {
        let (connection, mut outgoing) = connection();
        *connection.session.lock().unwrap() = Some("session-1".into());

        // 1. Receive usage_update for session-1
        let update_frame = json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": "session-1",
                "update": {
                    "sessionUpdate": "usage_update",
                    "rateLimits": [
                        {
                            "type": "five_hour",
                            "status": "usage_limit_reached",
                            "resetsAt": 4000000000_u64
                        }
                    ]
                }
            }
        });
        receive(&connection, update_frame).await.unwrap();

        // 2. An error in session-1 now inherits the active rate limit state
        let (tx1, rx1) = oneshot::channel();
        connection.pending.lock().unwrap().insert(100, tx1);
        receive(
            &connection,
            json!({
                "jsonrpc": "2.0",
                "id": 100,
                "error": {
                    "code": -32603,
                    "message": "generic failure"
                }
            }),
        )
        .await
        .unwrap();

        let err_session1 = rx1.await.unwrap().unwrap_err();
        assert!(err_session1.contains("Agent usage limit reached"));
        assert!(!err_session1.to_lowercase().contains("login"));

        // 3. Start a new session. It should clear the rate limit state so stale info is not applied.
        let caller = connection.clone();
        let create = tokio::spawn(async move { caller.new_session().await });
        let new_sess_req = outgoing.recv().await.unwrap();
        assert_eq!(new_sess_req["method"], "session/new");
        receive(
            &connection,
            json!({
                "jsonrpc": "2.0",
                "id": new_sess_req["id"],
                "result": {
                    "sessionId": "session-2",
                    "configOptions": []
                }
            }),
        )
        .await
        .unwrap();
        create.await.unwrap().unwrap();
        assert_eq!(
            connection.session.lock().unwrap().as_deref(),
            Some("session-2")
        );
        assert!(connection.rate_limit.lock().unwrap().is_none());

        // 4. An error in session-2 should NOT be classified as rate limit (no stale inheritance)
        let (tx2, rx2) = oneshot::channel();
        connection.pending.lock().unwrap().insert(101, tx2);
        receive(
            &connection,
            json!({
                "jsonrpc": "2.0",
                "id": 101,
                "error": {
                    "code": -32603,
                    "message": "generic error"
                }
            }),
        )
        .await
        .unwrap();

        let err_session2 = rx2.await.unwrap().unwrap_err();
        assert!(!err_session2.contains("limit"));
        assert_eq!(
            err_session2,
            "Agent request failed. An unexpected error occurred."
        );
    }

    #[tokio::test]
    async fn same_error_code_prioritizes_429_classification_in_receive() {
        let (connection, _outgoing) = connection();
        let (tx, rx) = oneshot::channel();
        connection.pending.lock().unwrap().insert(200, tx);

        // Code is -32000 (which normally maps to auth), but data contains 429
        receive(
            &connection,
            json!({
                "jsonrpc": "2.0",
                "id": 200,
                "error": {
                    "code": -32000,
                    "data": {
                        "status": 429,
                        "type": "usage_limit_reached"
                    }
                }
            }),
        )
        .await
        .unwrap();

        let err_msg = rx.await.unwrap().unwrap_err();
        assert!(err_msg.contains("Agent usage limit reached"));
        assert!(!err_msg.to_lowercase().contains("login"));
    }
}
