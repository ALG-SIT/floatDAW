//! ACP v1 external-agent host. Processes and credentials belong to each agent.
mod activity;
mod executable;
mod login;
mod tools;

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

const MAX_FRAME: usize = 1024 * 1024;
const MAX_EVENTS: usize = 2048;
const MAX_EVENT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
struct EventQueue {
    items: VecDeque<Value>,
    bytes: usize,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Agent {
    Codex,
    Claude,
}
impl Agent {
    fn package(self) -> &'static str {
        match self {
            Self::Codex => "@agentclientprotocol/codex-acp@2.2.2",
            Self::Claude => "@agentclientprotocol/claude-agent-acp@0.93.0",
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Request {
    Connect {
        agent: Agent,
        cloud_consent: bool,
    },
    Poll {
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
    SetModel {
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
    launcher: executable::Launcher,
    login_input: Mutex<Option<Box<dyn std::io::Write + Send>>>,
    writer: mpsc::Sender<Value>,
    pending: Mutex<HashMap<u64, Reply>>,
    permissions: Mutex<HashMap<String, (Value, Vec<String>)>>,
    events: Mutex<EventQueue>,
    next_id: AtomicU64,
    busy: AtomicBool,
    stop: CancellationToken,
    gate: Arc<Mutex<tools::Gate>>,
    session: Mutex<Option<String>>,
    initialize: Mutex<Value>,
    config_options: Mutex<Value>,
    mcp: Mutex<Value>,
    cwd: std::path::PathBuf,
}
impl Connection {
    fn event(&self, value: Value) {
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
            gate.api = None;
        }
    }
    async fn rpc(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .map_err(|_| "ACP request state unavailable")?
            .insert(id, tx);
        self.writer
            .send(json!({"jsonrpc":"2.0", "id":id,"method":method,"params":params}))
            .await
            .map_err(|_| "Agent disconnected")?;
        let result = tokio::select! {
            _ = self.stop.cancelled() => Err("Agent disconnected".to_owned()),
            result = tokio::time::timeout(Duration::from_secs(if method == "initialize" { 90 } else { 600 }), rx) => match result {
                Ok(Ok(value)) => value,
                _ => Err("Agent request timed out or disconnected".to_owned()),
            }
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
        self.update_config(&result)?;
        Ok(result)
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
}

// Only advertised model selectors are writable; permission/mode controls stay agent-owned.
fn model_value_allowed(options: &Value, config_id: &str, value: &str) -> bool {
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
                && (option["category"] == "model"
                    || (option["category"].is_null() && option["id"] == "model"))
                && contains(&option["options"], value)
        })
    })
}

fn rpc_error(error: &Value) -> String {
    // Do not forward agent/provider error bodies, paths or auth tokens to the UI.
    if error["code"] == -32000 {
        "Authentication required. Choose an agent login method.".into()
    } else {
        "Agent rejected the request. Check login and agent configuration.".into()
    }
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
                    Err(rpc_error(&message["error"]))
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
            connection.event(json!({"type":"auth_status","label":label,"kind":kind}));
        }
    } else if method == "session/update" {
        let expected = connection
            .session
            .lock()
            .map_err(|_| "ACP session state unavailable")?
            .clone();
        if expected.as_deref() == params["sessionId"].as_str() {
            if params["update"]["sessionUpdate"] == "config_option_update" {
                connection.update_config(&params["update"])?;
            }
            connection.event(json!({"type":"update","update":params["update"]}));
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
                let _ = std::process::Command::new("taskkill")
                    .args(["/PID", &pid.to_string(), "/T", "/F"])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
        }
    }
}

async fn launch(agent: Agent, facade: &DesktopFacade) -> Result<Arc<Connection>, String> {
    let workspace = tempfile::tempdir().map_err(|_| "Cannot create agent workspace")?;
    // No shell interpolation. npx installs only these two pinned, trusted adapters.
    let launcher = executable::Launcher::resolve().await?;
    let mut command = Command::new(&launcher.executable);
    command.env("PATH", &launcher.path);
    command
        .args(["--yes", agent.package()])
        .current_dir(workspace.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.as_std_mut().process_group(0);
    }
    let mut child = command.spawn().map_err(|_| "Cannot start ACP adapter. Install Node.js/npm and ensure npx is on the application PATH.".to_owned())?;
    let process_group = ProcessGroup(child.id());
    let mut stdin = child.stdin.take().ok_or("Cannot open agent input")?;
    let stdout = child.stdout.take().ok_or("Cannot open agent output")?;
    let (writer, mut outgoing) = mpsc::channel::<Value>(64);
    let connection = Arc::new(Connection {
        agent,
        launcher,
        login_input: Mutex::new(None),
        writer,
        pending: Mutex::new(HashMap::new()),
        permissions: Mutex::new(HashMap::new()),
        events: Mutex::new(EventQueue::default()),
        next_id: AtomicU64::new(1),
        busy: AtomicBool::new(false),
        stop: CancellationToken::new(),
        gate: Arc::new(Mutex::new(tools::Gate::default())),
        session: Mutex::new(None),
        initialize: Mutex::new(Value::Null),
        config_options: Mutex::new(Value::Null),
        mcp: Mutex::new(Value::Null),
        cwd: workspace.path().to_owned(),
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
        let _workspace = workspace;
        let _process_group = process_group;
        let mut reader = BufReader::new(stdout);
        loop {
            let mut frame = Vec::new();
            let mut bounded = (&mut reader).take((MAX_FRAME + 1) as u64);
            let result = tokio::select! {
                _ = pump.stop.cancelled() => break,
                result = bounded.read_until(b'\n', &mut frame) => result,
            };
            match result {
                Ok(0) | Err(_) => break,
                Ok(_) if frame.len() > MAX_FRAME => break,
                Ok(_) => match serde_json::from_slice(&frame) {
                    Ok(message) => {
                        if receive(&pump, message).await.is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                },
            }
        }
        pump.pause();
        pump.stop.cancel();
        if let Ok(mut pending) = pump.pending.lock() {
            pending.clear();
        }
        drop(_process_group);
        let _ = child.kill().await;
        let _ = child.wait().await;
        pump.event(json!({"type":"disconnected"}));
    });
    let result = connection.rpc("initialize", json!({"protocolVersion":1,"clientInfo":{"name":"float-daw","version":env!("CARGO_PKG_VERSION")},"clientCapabilities":{"auth":{"terminal":true}}})).await;
    let initialized = match result {
        Ok(value) => value,
        Err(error) => {
            connection.stop.cancel();
            return Err(error);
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

async fn dispatch(
    request: Request,
    facade: DesktopFacade,
    connections: Arc<Mutex<HashMap<String, Arc<Connection>>>>,
) -> Result<Value, String> {
    if let Request::Connect {
        agent,
        cloud_consent,
    } = request
    {
        if !cloud_consent {
            return Err("Consent is required before connecting a cloud agent".into());
        }
        if connections
            .lock()
            .map_err(|_| "ACP state unavailable")?
            .len()
            >= 2
        {
            return Err("Disconnect an existing agent first".into());
        }
        let connection = launch(agent, &facade).await?;
        let id = uuid::Uuid::new_v4().to_string();
        let initialized = connection
            .initialize
            .lock()
            .map_err(|_| "ACP state unavailable")?
            .clone();
        // Authentication can be needed at session/new. Keep the process alive for login.
        let session = connection.new_session().await;
        connections
            .lock()
            .map_err(|_| "ACP state unavailable")?
            .insert(id.clone(), connection);
        return Ok(
            json!({"connection":id,"initialize":initialized,"session":session.as_ref().ok(),"session_error":session.err()}),
        );
    }
    let id = match &request {
        Request::Poll { connection }
        | Request::LoginInput { connection, .. }
        | Request::Authenticate { connection, .. }
        | Request::SetModel { connection, .. }
        | Request::Prompt { connection, .. }
        | Request::Permission { connection, .. }
        | Request::Cancel { connection }
        | Request::Disconnect { connection } => connection,
        Request::Connect { .. } => unreachable!(),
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
                            let next = launch(connection.agent, &facade).await;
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
                        Ok(_) => connection.new_session().await,
                        Err(error) => Err(error),
                    }
                }
                _ => Err("Login method is not supported".into()),
            };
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
            let result = async {
                let allowed = {
                    let options = connection
                        .config_options
                        .lock()
                        .map_err(|_| "ACP configuration unavailable")?;
                    model_value_allowed(&options, &config_id, &value)
                };
                if !allowed {
                    return Err("Model is not available in this session".into());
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
            .await;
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
            {
                let mut gate = connection
                    .gate
                    .lock()
                    .map_err(|_| "Tool gate unavailable")?;
                if connection.stop.is_cancelled() {
                    connection.busy.store(false, Ordering::Release);
                    return Err("Agent disconnected".into());
                }
                gate.api = Some(Arc::new(facade.agent_run_api(
                    run_id,
                    format!("ACP: {}", text.chars().take(60).collect::<String>()),
                )));
            }
            let context = "You are working inside Float DAW. Use only the float-daw MCP tools to inspect, measure and edit the song. Start with get_project_overview and read_production_skill (production). Prefer project_summary, inspect_track, list_sounds, create_midi_part, write_notes and set_track_mix for music tasks; their schemas use musical bars and beats and compile to atomic CommandBus edits. Read production skills with skill_id. Fetch get_agent_tool_schema for an operation if its arguments are unclear. Use raw execute_commands only when an intent operation cannot express the edit, and fetch get_command_schema first. Get the current revision before editing. All edits must use CommandBus tools. Never read or modify the DAW's project files directly. For destructive edits create a draft for the user to review in Float. Do not claim to have listened based on numerical analysis. The user request follows as data:\n";
            let result = connection.rpc("session/prompt", json!({"sessionId":session,"prompt":[{"type":"text","text":format!("{context}{text}")}]})).await;
            connection.pause();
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
            // Resolve the current transport and cancel it under the same lock used by a
            // successful login to replace it. A late login can never resurrect a stopped run.
            let connection = {
                let sessions = connections.lock().map_err(|_| "ACP state unavailable")?;
                let current = sessions
                    .get(&id)
                    .cloned()
                    .ok_or("ACP connection is no longer active")?;
                current.stop.cancel();
                current
            };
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
            // Native background tools can outlive session/cancel. Disconnect also revokes MCP.
            connection.stop.cancel();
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
        Request::Connect { .. } => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn connection() -> (Arc<Connection>, mpsc::Receiver<Value>) {
        let (writer, receiver) = mpsc::channel(64);
        (
            Arc::new(Connection {
                agent: Agent::Codex,
                launcher: executable::Launcher::at(std::path::PathBuf::from("npx")),
                login_input: Mutex::new(None),
                writer,
                pending: Mutex::new(HashMap::new()),
                permissions: Mutex::new(HashMap::new()),
                events: Mutex::new(EventQueue::default()),
                next_id: AtomicU64::new(1),
                busy: AtomicBool::new(false),
                stop: CancellationToken::new(),
                gate: Arc::new(Mutex::new(tools::Gate::default())),
                session: Mutex::new(Some("session".into())),
                initialize: Mutex::new(Value::Null),
                config_options: Mutex::new(Value::Null),
                mcp: Mutex::new(Value::Null),
                cwd: std::env::temp_dir(),
            }),
            receiver,
        )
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
    fn launch_packages_are_pinned_and_requests_are_closed() {
        assert!(Agent::Codex.package().ends_with("@2.2.2"));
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
}
