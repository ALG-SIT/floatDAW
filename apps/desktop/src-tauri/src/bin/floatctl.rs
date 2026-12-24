//! `floatctl`: dependency-light client for Float DAW's local Automation RPC.
//!
//! Every Tauri command is callable by name with one JSON object of parameters; a few
//! convenience subcommands cover the common agent loop (launch → edit → play → capture →
//! analyze → shutdown). See `docs/ai/agent_verification_guide.md`.

#[cfg(unix)]
use std::io::Write;
use std::io::{BufRead, BufReader};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

const USAGE: &str = "floatctl — Float DAW Automation RPC client

USAGE
  floatctl guide
      Print the bundled headless production guide; no project or source checkout needed.
  floatctl launch --project P [--new-project] [--no-audio] [--http-port N] [--wait]
      Start a headless runtime for project P. Prints the discovery JSON line and
      detaches (use --wait to stay attached until the runtime exits).

  floatctl <target> <method> [json-params]
      Call any RPC/Tauri method by name. Params are one JSON object (snake_case keys).
      e.g. floatctl --project P transport_control '{\"action\":{\"action\":\"seek\",\"sample\":0}}'

  floatctl <target> <subcommand> ...
      describe                      list methods and param hints
      get_command_schema JSON       typed schema for a command kind (see guide)
      scan-plugins [--seconds N]    finish bounded, cached discovery passes (default 120s)
      state                         query_state
      play | stop | seek SAMPLE     transport
      add-track NAME [audio|midi]   apply_batch(add_track) with a fresh id
      record-audio TRACK_ID WAV --seconds N   record a WAV through the synthetic input
      record-midi TRACK_ID --notes '60:0:500,64:250:500'   inject and record MIDI notes
      capture PATH --seconds N      capture_start, wait, capture_stop → report
      events [--count N] [--seconds S]   subscribe and print events as JSON lines
      script FILE                   JSON-lines {\"method\",\"params\"} executed in order
      shutdown                      exit; report discarded edits and autosave availability

TARGET (one of)
  --project P            read P/.floatdaw/automation.json (P's working copy for a project file)
  --discovery FILE       read an explicit discovery file
  --socket PATH --token T

RUNTIME
  In each directory try `float-headless` before `float-desktop`. Search order:
    1. $FLOAT_DESKTOP_BIN (explicit installed-runtime override)
    2. next to this floatctl executable
    3. the enclosing .app bundle's Contents/MacOS (if copied within the bundle)
    4. platform install directories (Windows Program Files / LocalAppData)
    5. PATH (`float-headless`, then `float-desktop` only on spawn NotFound)
  A started runtime is never replaced on failure.

Exit codes: 0 ok, 1 RPC/transport error, 2 usage error. `launch` returns the runtime's own
exit code when the runtime fails before publishing discovery (1 if a signal killed it).";

static ERROR_JSON: AtomicBool = AtomicBool::new(false);

#[derive(Deserialize)]
struct Discovery {
    #[cfg_attr(windows, allow(dead_code))]
    socket_path: PathBuf,
    token: String,
    #[serde(default)]
    http_url: Option<String>,
}

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2)
}

fn fail(message: impl std::fmt::Display) -> ! {
    let message = message.to_string();
    if let Some(json) = message.strip_prefix("__RPC_ERROR_JSON__") {
        eprintln!("{json}");
    } else {
        eprintln!("floatctl: {message}");
    }
    std::process::exit(1)
}

fn read_discovery(path: &Path) -> Discovery {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|error| fail(format!("{}: {error}", path.display())));
    serde_json::from_str(&text).unwrap_or_else(|error| fail(format!("invalid discovery: {error}")))
}

/// Consumes the target flags from the front of `args`.
fn discovery(args: &mut Vec<String>) -> Discovery {
    match args.first().map(String::as_str) {
        Some("--project") if args.len() >= 2 => {
            let project = args.remove(1);
            args.remove(0);
            // A single-file project runs from its working copy, which holds the discovery.
            let project = Path::new(&project);
            let project_dir = if project.is_file() {
                float_persist::container::work_dir_for(
                    project,
                    &float_runtime::headless::work_root(),
                )
            } else {
                project.to_path_buf()
            };
            read_discovery(&project_dir.join(".floatdaw").join("automation.json"))
        }
        Some("--discovery") if args.len() >= 2 => {
            let file = args.remove(1);
            args.remove(0);
            read_discovery(Path::new(&file))
        }
        Some("--socket") if args.len() >= 4 && args[2] == "--token" => {
            let socket_path = PathBuf::from(args.remove(1));
            args.remove(0);
            let token = args.remove(1);
            args.remove(0);
            Discovery {
                socket_path,
                token,
                http_url: None,
            }
        }
        _ => usage(),
    }
}

enum Connection {
    #[cfg(unix)]
    Unix(UnixConnection),
    Http(HttpConnection),
}

impl Connection {
    fn open(discovery: &Discovery) -> Self {
        #[cfg(unix)]
        if !discovery.socket_path.as_os_str().is_empty() {
            let stream = UnixStream::connect(&discovery.socket_path).unwrap_or_else(|error| {
                fail(format!(
                    "connect {}: {error}",
                    discovery.socket_path.display()
                ))
            });
            let reader = BufReader::new(stream.try_clone().unwrap_or_else(|error| fail(error)));
            return Self::Unix(UnixConnection {
                stream,
                reader,
                token: discovery.token.clone(),
            });
        }
        Self::Http(HttpConnection {
            http_url: discovery
                .http_url
                .clone()
                .unwrap_or_else(|| fail("discovery lacks HTTP endpoint")),
            token: discovery.token.clone(),
        })
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        match self {
            #[cfg(unix)]
            Self::Unix(client) => client.call(method, params),
            Self::Http(client) => client.call(method, params),
        }
    }

    fn must(&mut self, method: &str, params: Value) -> Value {
        self.call(method, params)
            .unwrap_or_else(|error| fail(format!("{method}: {error}")))
    }
}

#[cfg(unix)]
struct UnixConnection {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
    token: String,
}

#[cfg(unix)]
impl UnixConnection {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = Uuid::new_v4().to_string();
        let request = json!({"id": id, "token": self.token, "method": method, "params": params});
        writeln!(self.stream, "{request}").map_err(|error| format!("write: {error}"))?;
        loop {
            let mut line = String::new();
            let read = self
                .reader
                .read_line(&mut line)
                .map_err(|error| format!("read: {error}"))?;
            if read == 0 {
                return Err("connection closed by runtime".to_owned());
            }
            let response: Value = serde_json::from_str(&line)
                .map_err(|error| format!("invalid response: {error}"))?;
            // Skip pushed events on a subscribed connection.
            if response.get("event").is_some() {
                continue;
            }
            if response.get("id").and_then(Value::as_str) != Some(id.as_str()) {
                continue;
            }
            if let Some(error) = response.get("error") {
                if ERROR_JSON.load(Ordering::Relaxed) {
                    let serialized = serde_json::to_string(error).unwrap_or_else(|_| "{}".into());
                    return Err(format!("__RPC_ERROR_JSON__{serialized}"));
                }
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
                return Err(message.to_owned());
            }
            return Ok(response.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}

struct HttpConnection {
    http_url: String,
    token: String,
}

impl HttpConnection {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let runtime = tokio::runtime::Runtime::new().map_err(|error| error.to_string())?;
        let url = format!("{}/invoke/{method}", self.http_url.trim_end_matches('/'));
        let token = self.token.clone();
        runtime.block_on(async move {
            let response = reqwest::Client::builder()
                .no_proxy()
                .build()
                .map_err(|error| error.to_string())?
                .post(url)
                .bearer_auth(token)
                .json(&params)
                .send()
                .await
                .map_err(|error| error.to_string())?;
            let body: Value = response.json().await.map_err(|error| error.to_string())?;
            if let Some(error) = body.get("error") {
                if ERROR_JSON.load(Ordering::Relaxed) {
                    let serialized = serde_json::to_string(error).unwrap_or_else(|_| "{}".into());
                    return Err(format!("__RPC_ERROR_JSON__{serialized}"));
                }
                return Err(error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error")
                    .to_owned());
            }
            Ok(body.get("result").cloned().unwrap_or(Value::Null))
        })
    }

    /// Prints runtime events from the HTTP shim's SSE stream as JSON lines.
    ///
    /// Each `data:` frame is one `{"event","payload"}` object.
    fn stream_events(&self, count: Option<usize>, duration: Option<Duration>) {
        let runtime = tokio::runtime::Runtime::new().unwrap_or_else(|error| fail(error));
        let url = format!("{}/events", self.http_url.trim_end_matches('/'));
        let token = self.token.clone();
        let deadline = duration.map(|duration| tokio::time::Instant::now() + duration);
        let result: Result<(), String> = runtime.block_on(async move {
            let mut response = reqwest::Client::builder()
                .no_proxy()
                .build()
                .map_err(|error| error.to_string())?
                .get(url)
                .bearer_auth(token)
                .send()
                .await
                .map_err(|error| error.to_string())?;
            if !response.status().is_success() {
                return Err(format!("HTTP {}", response.status()));
            }
            let mut pending = Vec::new();
            let mut seen = 0usize;
            loop {
                if count.is_some_and(|max| seen >= max) {
                    return Ok(());
                }
                let chunk = match deadline {
                    Some(deadline) => {
                        match tokio::time::timeout_at(deadline, response.chunk()).await {
                            Ok(chunk) => chunk,
                            Err(_) => return Ok(()),
                        }
                    }
                    None => response.chunk().await,
                };
                let Some(bytes) = chunk.map_err(|error| error.to_string())? else {
                    return Ok(());
                };
                pending.extend_from_slice(&bytes);
                // SSE frames end with a blank line; comments (":") are keep-alives.
                // Decode only whole frames: a chunk may end inside a multibyte character.
                while let Some(end) = pending.windows(2).position(|pair| pair == b"\n\n") {
                    let frame: Vec<u8> = pending.drain(..end + 2).collect();
                    let frame = String::from_utf8_lossy(&frame);
                    for line in frame.lines() {
                        if let Some(data) = line.strip_prefix("data: ") {
                            println!("{data}");
                            seen += 1;
                        }
                    }
                    if count.is_some_and(|max| seen >= max) {
                        return Ok(());
                    }
                }
            }
        });
        if let Err(error) = result {
            fail(format!("events: {error}"));
        }
    }
}

/// Reopens the automation transport after an intentional idle interval.
///
/// The Service closes idle sockets, so long capture/record windows must not reuse
/// their start connection for the final stop command. This is a new connection for
/// the specific next request, never a retry of a possibly-applied mutation.
fn reopen_after_idle(discovery: &Discovery, connection: Connection) -> Connection {
    drop(connection);
    Connection::open(discovery)
}

/// Environment override pointing `launch` at an installed runtime binary.
///
/// Installed app directories are usually not on PATH, so headless agents
/// (Codex, Claude Code) driving an installed Float DAW set this instead of
/// relying on sibling/PATH discovery.
const RUNTIME_BIN_ENV: &str = "FLOAT_DESKTOP_BIN";

/// Runtime executable names probed in each candidate directory, in order.
/// Verified against the actual distribution: the Windows MSI File table and
/// `scripts/test_windows_subsystem.ps1` both name the main binary
/// `float-desktop.exe` (cargo bin name, not the product display name).
#[cfg(windows)]
const RUNTIME_EXE_NAMES: &[&str] = &["float-headless.exe", "float-desktop.exe"];
/// Runtime executable names probed in each candidate directory, in order.
#[cfg(not(windows))]
const RUNTIME_EXE_NAMES: &[&str] = &["float-headless", "float-desktop"];

/// Inputs for [`resolve_runtime_exe`], kept borrow-based so tests can point
/// the search at fixture directories.
struct RuntimeSearch<'a> {
    /// Explicit `$FLOAT_DESKTOP_BIN` override. Returned as-is when set.
    env_override: Option<&'a Path>,
    /// This floatctl's own executable path, for sibling/bundle discovery.
    current_exe_file: Option<&'a Path>,
    /// Platform install directories (Windows Program Files / LocalAppData).
    extra_dirs: &'a [PathBuf],
    /// Executable file names probed per directory, in order.
    exe_names: &'a [&'a str],
}

/// Resolves the installed runtime `launch` should start.
///
/// Prefers an existing file so an installed floatctl finds its installed
/// runtime; when nothing matches, preserves the PATH fallback.
fn resolve_runtime_exe(search: &RuntimeSearch) -> Option<PathBuf> {
    if let Some(path) = search.env_override {
        return Some(path.to_path_buf());
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(exe) = search.current_exe_file
        && let Some(dir) = exe.parent()
    {
        for name in search.exe_names {
            candidates.push(dir.join(name));
        }
        // Also accept a CLI copied within the enclosing macOS bundle,
        // including Contents/Resources. The normal installed layout
        // places both binaries in Contents/MacOS (the sibling probe).
        let mut cursor = Some(dir);
        for _ in 0..3 {
            let Some(current) = cursor else { break };
            if current.join("Contents").is_dir() {
                for name in search.exe_names {
                    candidates.push(current.join("Contents").join("MacOS").join(name));
                }
                break;
            }
            // A directory literally named `Contents` means the parent is the
            // bundle root (e.g. floatctl directly in `Contents/MacOS/` is
            // already covered by the sibling probe above).
            if current.file_name().is_some_and(|name| name == "Contents")
                && let Some(root) = current.parent()
            {
                for name in search.exe_names {
                    candidates.push(root.join("Contents").join("MacOS").join(name));
                }
                break;
            }
            cursor = current.parent();
        }
    }
    for dir in search.extra_dirs {
        for name in search.exe_names {
            candidates.push(dir.join(name));
        }
    }
    candidates.into_iter().find(|path| path.is_file())
}

// Only spawn errors are eligible: the child owns all subsequent failures.
fn spawn_runtime<T>(
    installed: Option<&Path>,
    mut spawn: impl FnMut(&Path) -> std::io::Result<T>,
) -> std::io::Result<T> {
    if let Some(exe) = installed {
        return spawn(exe);
    }
    match spawn(Path::new("float-headless")) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            spawn(Path::new("float-desktop"))
        }
        result => result,
    }
}

/// Tauri NSIS conventional install locations, including MultiUser's per-user
/// Programs directory. Missing entries are skipped; `$FLOAT_DESKTOP_BIN` wins.
#[cfg(windows)]
fn windows_install_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(root) = std::env::var_os("ProgramFiles") {
        dirs.push(PathBuf::from(root).join("Float DAW"));
    }
    if let Some(root) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(&root).join("Programs").join("Float DAW"));
        dirs.push(PathBuf::from(root).join("Float DAW"));
    }
    dirs
}

/// Builds the production search: explicit override, this executable's
/// directory, platform install directories, then the PATH fallback.
fn launch_runtime_exe() -> Option<PathBuf> {
    let current_exe = std::env::current_exe().ok();
    let env_override = std::env::var_os(RUNTIME_BIN_ENV).map(PathBuf::from);
    #[cfg(windows)]
    let extra_dirs = windows_install_dirs();
    #[cfg(not(windows))]
    let extra_dirs: Vec<PathBuf> = Vec::new();
    resolve_runtime_exe(&RuntimeSearch {
        env_override: env_override.as_deref(),
        current_exe_file: current_exe.as_deref(),
        extra_dirs: &extra_dirs,
        exe_names: RUNTIME_EXE_NAMES,
    })
}

/// Process creation flag: start outside the caller's job object.
#[cfg(windows)]
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

fn launch(args: &[String]) {
    let wait = args.iter().any(|arg| arg == "--wait");
    let mut stderr_log = None;
    let mut child = spawn_runtime(launch_runtime_exe().as_deref(), |exe| {
        let mut command = Command::new(exe);
        command.arg("--headless");
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--wait" => {}
                "--http-port" => {
                    let port = iter.next().unwrap_or_else(|| usage());
                    command.arg("--automation-http-port").arg(port);
                }
                other => {
                    command.arg(other);
                }
            }
        }
        command.stdin(Stdio::null()).stdout(Stdio::piped());
        if wait {
            command.stderr(Stdio::inherit());
        } else {
            // A detached runtime must not keep the caller's stderr open: a caller
            // capturing floatctl's output (`subprocess.run(capture_output=True)`,
            // `$(...)`, a pipe) would otherwise wait for EOF until the runtime exits.
            let log = std::env::temp_dir().join(format!(
                "floatctl-runtime-{}.log",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_millis())
                    .unwrap_or_default()
            ));
            match std::fs::File::create(&log) {
                Ok(file) => {
                    eprintln!("floatctl: runtime stderr -> {}", log.display());
                    stderr_log = Some(log);
                    command.stderr(file);
                }
                Err(_) => {
                    command.stderr(Stdio::null());
                }
            }
            // Agent shells clean up a finished command by killing its process group
            // (#195). A new group is enough for that; the session stays the caller's.
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                stop_inheriting_console_handles();
                // Agent shells on Windows clean up by closing a kill-on-close job (#195).
                // Leave the job where it allows that; where it does not, CreateProcess
                // refuses the flag and the runtime starts inside the job as before.
                command.creation_flags(CREATE_BREAKAWAY_FROM_JOB);
                if let Ok(child) = command.spawn() {
                    return Ok(child);
                }
                command.creation_flags(0);
            }
        }
        command.spawn()
    })
    .unwrap_or_else(|error| fail(format!("launch: {error}")));
    let stdout = child.stdout.take().expect("piped stdout");
    let mut line = String::new();
    let read = BufReader::new(stdout)
        .read_line(&mut line)
        .unwrap_or_else(|error| fail(format!("launch read: {error}")));
    if read == 0 {
        let status = child
            .wait()
            .unwrap_or_else(|error| fail(format!("launch wait: {error}")));
        if !status.success() {
            if let Some(log) = stderr_log
                && let Ok(mut file) = std::fs::File::open(log)
            {
                let _ = std::io::copy(&mut file, &mut std::io::stderr());
            }
            // A signal has no exit code and may leave the log empty: always name the status.
            eprintln!("floatctl: runtime exited before publishing discovery ({status})");
            std::process::exit(status.code().unwrap_or(1));
        }
        fail(format!(
            "runtime exited before publishing discovery ({status})"
        ));
    }
    print!("{line}");
    if wait {
        let _ = child.wait();
    } else {
        // Deliberately detach: the headless runtime owns its lifetime via RPC `shutdown`.
        std::mem::forget(child);
    }
}

/// Marks this process's own standard handles as non-inheritable.
///
/// Windows `CreateProcess` (as used by `std::process::Command`) hands every
/// inheritable handle to the child, not just the stdio it was given. floatctl's
/// stdout/stderr are usually inherited pipes from its caller, so a detached
/// runtime would hold the caller's pipe open forever and `floatctl launch | …`
/// or a captured `launch` never sees EOF. `Command` duplicates the handles it
/// passes explicitly, so this does not affect the child's configured stdio.
#[cfg(windows)]
#[allow(unsafe_code)]
fn stop_inheriting_console_handles() {
    use windows_sys::Win32::Foundation::{
        HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, SetHandleInformation,
    };
    use windows_sys::Win32::System::Console::{
        GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };
    for id in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: GetStdHandle takes no pointers and returns this process's
        // handle (or null/INVALID). SetHandleInformation only clears the
        // inherit flag on that handle; failure leaves it unchanged.
        unsafe {
            let handle = GetStdHandle(id);
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
}

fn flag_value<T: std::str::FromStr>(args: &[String], flag: &str) -> Option<T> {
    args.iter()
        .position(|arg| arg == flag)
        .and_then(|index| args.get(index + 1))
        .and_then(|value| value.parse().ok())
}

fn parse_notes(notes: &str) -> Vec<Value> {
    notes
        .split(',')
        .filter(|entry| !entry.is_empty())
        .flat_map(|entry| {
            let mut fields = entry.split(':');
            let note = fields.next()?.parse::<u8>().ok()?;
            let start_ms = fields.next()?.parse::<f64>().ok()?;
            let length_ms = fields.next()?.parse::<f64>().ok()?;
            if fields.next().is_some()
                || !start_ms.is_finite()
                || !length_ms.is_finite()
                || start_ms < 0.0
                || length_ms < 0.0
            {
                return None;
            }
            Some([
                json!({"at_ms": start_ms, "status": 144, "data1": note, "data2": 100}),
                json!({"at_ms": start_ms + length_ms, "status": 128, "data1": note, "data2": 0}),
            ])
        })
        .flatten()
        .collect()
}

/// Finish cold discovery through bounded passes, reusing successful scan cache.
/// A reporting timeout never authorizes an overlapping worker: start_scan keeps
/// its singleton gate, and only known busy responses are polled and retried.
fn scan_plugins(
    mut call: impl FnMut(&str, Value) -> Result<Value, String>,
    budget: Duration,
    poll: Duration,
) -> Result<Value, String> {
    let deadline = Instant::now()
        .checked_add(budget)
        .unwrap_or_else(Instant::now);
    let mut start = true;
    let mut attempts = 0;
    loop {
        if Instant::now() >= deadline {
            return Err("plugin discovery did not finish within the requested budget; inspect get_plugin_scan_status and get_plugin_catalog".into());
        }
        if start {
            match call("start_plugin_scan", json!({})) {
                Ok(_) => attempts += 1,
                Err(error)
                    if error.contains("worker is still") || error.contains("already running") => {}
                Err(error) => return Err(error),
            }
        }
        let status = call("get_plugin_scan_status", json!({}))?;
        if status.get("worker_running").and_then(Value::as_bool) == Some(false)
            && let Some(reason) = status.get("stop_reason").and_then(Value::as_str)
        {
            let snapshot = call("get_plugin_catalog", json!({}))?;
            return Err(format!(
                "plugin discovery stopped: {reason}; partial catalog: {snapshot}"
            ));
        }
        match status.get("phase").and_then(Value::as_str) {
            Some("scanning") => start = false,
            Some("timed_out") => {
                start = status.get("worker_running").and_then(Value::as_bool) != Some(true);
            }
            Some("ready" | "failed") => {
                let mut snapshot = call("get_plugin_catalog", json!({}))?;
                snapshot["scan_attempts"] = json!(attempts);
                return Ok(snapshot);
            }
            _ => return Err("unexpected plugin scan status".into()),
        }
        std::thread::sleep(poll.min(deadline.saturating_duration_since(Instant::now())));
    }
}

/// Accepts UTF-8 JSON-lines, including PowerShell 5's initial UTF-8 BOM.
fn parse_script_line(line: &str, index: usize) -> Result<Option<Value>, String> {
    let line = if index == 0 {
        line.strip_prefix('\u{feff}').unwrap_or(line)
    } else {
        line
    };
    if line.trim().is_empty() || line.trim_start().starts_with('#') {
        return Ok(None);
    }
    serde_json::from_str(line)
        .map(Some)
        .map_err(|error| format!("script line {}: {error}", index + 1))
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--error-json") {
        ERROR_JSON.store(true, Ordering::Relaxed);
        args.retain(|arg| arg != "--error-json");
    }
    if args.first().is_some_and(|arg| arg == "guide") {
        print!(
            "{}",
            include_str!("../../../../../docs/installed_agent_guide.md")
        );
        return;
    }
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        usage()
    }
    if args[0] == "launch" {
        launch(&args[1..]);
        return;
    }
    let discovery = discovery(&mut args);
    if args.is_empty() {
        usage()
    }
    let method = args.remove(0);
    let mut connection = Connection::open(&discovery);
    let result = match method.as_str() {
        "describe" => connection.must("describe", json!({})),
        "scan-plugins" => {
            let seconds: u64 = flag_value(&args, "--seconds").unwrap_or(120);
            scan_plugins(
                |method, params| connection.call(method, params),
                Duration::from_secs(seconds),
                Duration::from_millis(200),
            )
            .unwrap_or_else(|error| fail(format!("scan-plugins: {error}")))
        }
        "state" => connection.must("query_state", json!({})),
        "play" => connection.must("transport_control", json!({"action": {"action": "play"}})),
        "stop" => connection.must("transport_control", json!({"action": {"action": "stop"}})),
        "seek" => {
            let sample: u64 = args
                .first()
                .and_then(|value| value.parse().ok())
                .unwrap_or_else(|| usage());
            connection.must(
                "transport_control",
                json!({"action": {"action": "seek", "sample": sample}}),
            )
        }
        "add-track" => {
            let name = args.first().cloned().unwrap_or_else(|| usage());
            let kind = args.get(1).map(String::as_str).unwrap_or("audio");
            connection.must(
                "apply_batch",
                json!({"batch": {"label": format!("floatctl add track {name}"), "commands": [
                    {"kind": "add_track", "payload": {"id": Uuid::new_v4().to_string(), "kind": kind, "name": name}}
                ]}}),
            )
        }
        "record-audio" => {
            let track = args.first().cloned().unwrap_or_else(|| usage());
            let path = args.get(1).cloned().unwrap_or_else(|| usage());
            let seconds: f64 = flag_value(&args, "--seconds")
                .filter(|value| *value >= 0.0)
                .unwrap_or_else(|| usage());
            connection.must(
                "arm_recording",
                json!({"track": track, "input_source": format!("file:{path}"), "count_in_bars": 0}),
            );
            connection.must("start_recording", json!({}));
            std::thread::sleep(Duration::from_secs_f64(seconds));
            connection = reopen_after_idle(&discovery, connection);
            let recording = connection.must("stop_recording", json!({}));
            json!({"recording": recording, "state": connection.must("query_state", json!({}))})
        }
        "record-midi" => {
            let track = args.first().cloned().unwrap_or_else(|| usage());
            let notes = flag_value::<String>(&args, "--notes").unwrap_or_else(|| usage());
            let events = parse_notes(&notes);
            if events.is_empty() {
                fail("record-midi: --notes must contain note:start_ms:len_ms entries");
            }
            let max_ms = events
                .iter()
                .filter_map(|event| event.get("at_ms").and_then(Value::as_f64))
                .fold(0.0_f64, f64::max);
            connection.must(
                "arm_recording",
                json!({"track": track, "input_source": "midi-inject", "count_in_bars": 0}),
            );
            connection.must("start_recording", json!({}));
            connection.must("inject_midi", json!({"events": events}));
            std::thread::sleep(Duration::from_secs_f64((max_ms / 1000.0) + 0.01));
            connection = reopen_after_idle(&discovery, connection);
            let recording = connection.must("stop_recording", json!({}));
            json!({"recording": recording, "state": connection.must("query_state", json!({}))})
        }
        "capture" => {
            let path = args.first().cloned().unwrap_or_else(|| usage());
            let seconds: f64 = flag_value(&args, "--seconds").unwrap_or_else(|| usage());
            connection.must("capture_start", json!({"path": path}));
            std::thread::sleep(Duration::from_secs_f64(seconds));
            connection = reopen_after_idle(&discovery, connection);
            connection.must("capture_stop", json!({}))
        }
        "events" => {
            let count: Option<usize> = flag_value(&args, "--count");
            let seconds: Option<f64> = flag_value(&args, "--seconds");
            match connection {
                Connection::Http(client) => {
                    client.stream_events(count, seconds.map(Duration::from_secs_f64))
                }
                #[cfg(unix)]
                Connection::Unix(mut connection) => {
                    connection
                        .call("subscribe", json!({}))
                        .unwrap_or_else(|error| fail(format!("subscribe: {error}")));
                    let deadline = seconds.map(|s| Instant::now() + Duration::from_secs_f64(s));
                    let mut seen = 0usize;
                    loop {
                        if count.is_some_and(|max| seen >= max)
                            || deadline.is_some_and(|deadline| Instant::now() >= deadline)
                        {
                            break;
                        }
                        if let Some(deadline) = deadline {
                            let remaining = deadline.saturating_duration_since(Instant::now());
                            let _ = connection
                                .stream
                                .set_read_timeout(Some(remaining.max(Duration::from_millis(10))));
                        }
                        let mut line = String::new();
                        match connection.reader.read_line(&mut line) {
                            Ok(0) => break,
                            Ok(_) => {
                                if line.contains("\"event\"") {
                                    print!("{line}");
                                    seen += 1;
                                }
                            }
                            Err(error)
                                if error.kind() == std::io::ErrorKind::WouldBlock
                                    || error.kind() == std::io::ErrorKind::TimedOut =>
                            {
                                break;
                            }
                            Err(error) => fail(format!("events: {error}")),
                        }
                    }
                }
            }
            return;
        }
        "script" => {
            let file = args.first().unwrap_or_else(|| usage());
            let reader =
                BufReader::new(std::fs::File::open(file).unwrap_or_else(|error| fail(error)));
            let mut out = Vec::new();
            for (index, line) in reader.lines().enumerate() {
                let line = line.unwrap_or_else(|error| fail(error));
                let Some(request) =
                    parse_script_line(&line, index).unwrap_or_else(|error| fail(error))
                else {
                    continue;
                };
                let method = request
                    .get("method")
                    .and_then(Value::as_str)
                    .unwrap_or_else(|| fail("script line lacks \"method\""));
                let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
                match connection.call(method, params) {
                    Ok(result) => out.push(json!({"method": method, "result": result})),
                    Err(error) => {
                        out.push(json!({"method": method, "error": error}));
                        println!("{}", serde_json::to_string_pretty(&out).expect("JSON"));
                        std::process::exit(1);
                    }
                }
            }
            Value::Array(out)
        }
        "shutdown" => connection.must("shutdown", json!({})),
        _ => {
            let text = args.first().cloned().unwrap_or_else(|| "{}".to_owned());
            let params: Value = serde_json::from_str(&text)
                .unwrap_or_else(|error| fail(format!("params must be a JSON object: {error}")));
            connection.must(&method, params)
        }
    };
    println!("{}", serde_json::to_string_pretty(&result).expect("JSON"));
}

#[cfg(test)]
mod resolve_runtime_tests {
    use super::*;

    #[test]
    fn powershell_utf8_scripts_accept_bom_and_report_safe_line_numbers() {
        let script =
            "\u{feff}# generated by PowerShell\r\n\r\n{\"method\":\"state\",\"params\":{}}\r\n";
        let requests: Vec<_> = script
            .lines()
            .enumerate()
            .filter_map(|(index, line)| parse_script_line(line, index).unwrap())
            .collect();
        assert_eq!(requests, vec![json!({"method":"state","params":{}})]);
        assert_eq!(
            parse_script_line("\u{feff}{\"method\":\"state\"}", 0).unwrap(),
            Some(json!({"method":"state"})),
        );
        let error = parse_script_line("{\"private_value\":\"do not echo this\",", 3).unwrap_err();
        assert!(error.starts_with("script line 4:"));
        assert!(!error.contains("private_value"));
        assert!(!error.contains("do not echo this"));
        assert!(parse_script_line("\u{feff}{}", 1).is_err());
    }

    fn fixture_root(prefix: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "{prefix}_{}_{}",
            std::process::id(),
            Uuid::new_v4().simple().to_string()[..8].to_owned()
        ));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, b"fixture").unwrap();
    }

    fn search<'a>(
        current_exe_file: Option<&'a Path>,
        extra_dirs: &'a [PathBuf],
    ) -> RuntimeSearch<'a> {
        RuntimeSearch {
            env_override: None,
            current_exe_file,
            extra_dirs,
            exe_names: RUNTIME_EXE_NAMES,
        }
    }

    #[test]
    fn discovery_retries_partial_pass_and_waits_for_the_existing_worker() {
        let mut expected = std::collections::VecDeque::from([
            ("start_plugin_scan", Ok(json!(1))),
            ("get_plugin_scan_status", Ok(json!({"phase":"timed_out"}))),
            (
                "start_plugin_scan",
                Err("previous worker is still running".to_owned()),
            ),
            ("get_plugin_scan_status", Ok(json!({"phase":"timed_out"}))),
            ("start_plugin_scan", Ok(json!(2))),
            ("get_plugin_scan_status", Ok(json!({"phase":"scanning"}))),
            ("get_plugin_scan_status", Ok(json!({"phase":"ready"}))),
            (
                "get_plugin_catalog",
                Ok(json!({"plugins":[{"id":"vst3:late-class"}],"status":{"phase":"ready"}})),
            ),
        ]);
        let result = scan_plugins(
            |method, _| {
                let (expected_method, result) = expected.pop_front().unwrap();
                assert_eq!(method, expected_method);
                result
            },
            Duration::from_secs(1),
            Duration::ZERO,
        )
        .unwrap();
        assert!(expected.is_empty());
        assert_eq!(result["scan_attempts"], 2);
        assert_eq!(result["plugins"][0]["id"], "vst3:late-class");
    }

    #[test]
    fn discovery_respects_running_worker_and_no_progress_stop() {
        let mut expected = std::collections::VecDeque::from([
            ("start_plugin_scan", Ok(json!(1))),
            (
                "get_plugin_scan_status",
                Ok(json!({"phase":"timed_out", "worker_running":true, "stop_reason":null})),
            ),
            (
                "get_plugin_scan_status",
                Ok(
                    json!({"phase":"timed_out", "worker_running":false, "stop_reason":"no_progress"}),
                ),
            ),
            ("get_plugin_catalog", Ok(json!({"plugins":[]}))),
        ]);
        let error = scan_plugins(
            |method, _| {
                let (expected_method, result) = expected.pop_front().unwrap();
                assert_eq!(method, expected_method);
                result
            },
            Duration::from_secs(1),
            Duration::ZERO,
        )
        .unwrap_err();
        assert!(error.contains("no_progress"));
        assert!(expected.is_empty());
    }

    #[test]
    fn discovery_returns_ready_and_inspected_failures_without_restart() {
        for phase in ["ready", "failed"] {
            let mut methods = Vec::new();
            let result = scan_plugins(|method, _| {
                methods.push(method.to_owned());
                Ok(match method {
                    "start_plugin_scan" => json!(1),
                    "get_plugin_scan_status" => json!({"phase":phase, "worker_running":false, "stop_reason":null}),
                    "get_plugin_catalog" => json!({"plugins":[{"id":"vst3:inspected", "available":phase == "ready"}]}),
                    _ => panic!("unexpected call"),
                })
            }, Duration::from_secs(1), Duration::ZERO).unwrap();
            assert_eq!(
                methods,
                [
                    "start_plugin_scan",
                    "get_plugin_scan_status",
                    "get_plugin_catalog"
                ]
            );
            assert_eq!(result["scan_attempts"], 1);
        }
    }

    #[test]
    fn discovery_terminal_stop_returns_reason_and_partial_catalog() {
        for (phase, reason) in [
            ("timed_out", "no_progress"),
            ("timed_out", "discovery_timeout"),
            ("timed_out", "lock_timeout"),
            ("failed", "worker_failed"),
        ] {
            let mut methods = Vec::new();
            let error = scan_plugins(
                |method, _| {
                    methods.push(method.to_owned());
                    Ok(match method {
                        "start_plugin_scan" => json!(1),
                        "get_plugin_scan_status" => {
                            json!({"phase":phase,"worker_running":false,"stop_reason":reason})
                        }
                        "get_plugin_catalog" => json!({"plugins":[{"id":"vst3:partial"}]}),
                        _ => panic!("unexpected call"),
                    })
                },
                Duration::from_secs(1),
                Duration::ZERO,
            )
            .unwrap_err();
            assert_eq!(
                methods,
                [
                    "start_plugin_scan",
                    "get_plugin_scan_status",
                    "get_plugin_catalog"
                ]
            );
            assert!(error.contains(reason) && error.contains("vst3:partial"));
        }
    }

    #[test]
    fn discovery_budget_expiry_does_not_restart_or_cancel_a_running_worker() {
        let mut calls = 0;
        let error = scan_plugins(
            |method, _| {
                calls += 1;
                match method {
                    "start_plugin_scan" => Ok(json!(1)),
                    "get_plugin_scan_status" => {
                        Ok(json!({"phase":"timed_out","worker_running":true}))
                    }
                    _ => panic!("budget expiry must not request or cancel another scan"),
                }
            },
            Duration::from_millis(10),
            Duration::from_millis(15),
        )
        .unwrap_err();
        assert!(error.contains("budget"));
        assert_eq!(calls, 2);
    }

    #[test]
    fn discovery_propagates_failure_and_never_retries_permission_errors() {
        let error = scan_plugins(
            |_, _| Err("permission denied".into()),
            Duration::from_secs(1),
            Duration::ZERO,
        )
        .unwrap_err();
        assert_eq!(error, "permission denied");
        let error = scan_plugins(
            |_, _| panic!("expired budget must not start a worker"),
            Duration::ZERO,
            Duration::ZERO,
        )
        .unwrap_err();
        assert!(error.contains("budget"));
    }

    #[test]
    fn env_override_wins_without_touching_disk() {
        let search = RuntimeSearch {
            env_override: Some(Path::new("/installed/Float DAW/float-desktop")),
            current_exe_file: None,
            extra_dirs: &[],
            exe_names: RUNTIME_EXE_NAMES,
        };
        assert_eq!(
            resolve_runtime_exe(&search).unwrap(),
            PathBuf::from("/installed/Float DAW/float-desktop")
        );
    }

    #[test]
    fn sibling_pair_prefers_headless_unless_overridden() {
        let root = fixture_root("floatctl_pair");
        let exe = root.join("floatctl");
        let headless = root.join(format!("float-headless{}", std::env::consts::EXE_SUFFIX));
        let desktop = root.join(format!("float-desktop{}", std::env::consts::EXE_SUFFIX));
        touch(&desktop);
        let mut dirs = search(Some(&exe), &[]);
        assert_eq!(resolve_runtime_exe(&dirs).unwrap(), desktop);
        touch(&headless);
        assert_eq!(resolve_runtime_exe(&dirs).unwrap(), headless);
        for path in [&desktop, &headless] {
            dirs.env_override = Some(path);
            assert_eq!(resolve_runtime_exe(&dirs).unwrap(), *path);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sibling_desktop_beats_other_headless() {
        let root = fixture_root("floatctl_versions");
        let exe = root.join("floatctl");
        let desktop = root.join(format!("float-desktop{}", std::env::consts::EXE_SUFFIX));
        let other = root.join("other");
        touch(&desktop);
        touch(&other.join(format!("float-headless{}", std::env::consts::EXE_SUFFIX)));
        assert_eq!(
            resolve_runtime_exe(&search(Some(&exe), &[other])).unwrap(),
            desktop
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sibling_runtime_is_preferred() {
        let root = fixture_root("floatctl_sibling");
        let exe = if cfg!(windows) {
            root.join("floatctl.exe")
        } else {
            root.join("floatctl")
        };
        touch(&exe);
        let runtime = root.join(RUNTIME_EXE_NAMES[0]);
        touch(&runtime);
        assert_eq!(
            resolve_runtime_exe(&search(Some(&exe), &[])).unwrap(),
            runtime
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn installed_bundle_resources_finds_contents_macos_runtime() {
        let root = fixture_root("floatctl_bundle");
        let macos = root.join("Contents").join("MacOS");
        let resources = root.join("Contents").join("Resources");
        let name = if cfg!(windows) {
            "floatctl.exe"
        } else {
            "floatctl"
        };
        // Contents/Resources finds the bundle through the `Contents` directory name, the
        // bundle root through its `Contents` child: two separate probes.
        let exes = [resources.join(name), root.join(name)];
        for exe in &exes {
            touch(exe);
        }
        let desktop = macos.join(RUNTIME_EXE_NAMES[1]);
        touch(&desktop);
        for exe in &exes {
            assert_eq!(
                resolve_runtime_exe(&search(Some(exe), &[])).unwrap(),
                desktop
            );
        }
        let runtime = macos.join(RUNTIME_EXE_NAMES[0]);
        touch(&runtime);
        for exe in &exes {
            assert_eq!(
                resolve_runtime_exe(&search(Some(exe), &[])).unwrap(),
                runtime
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn extra_install_dirs_cover_non_path_installs() {
        let root = fixture_root("floatctl_extradir");
        let install = root.join("Float DAW");
        let desktop = install.join(RUNTIME_EXE_NAMES[1]);
        touch(&desktop);
        let elsewhere = root.join("bin").join("floatctl");
        touch(&elsewhere);
        let dirs = [install.clone()];
        assert_eq!(
            resolve_runtime_exe(&search(Some(&elsewhere), &dirs)).unwrap(),
            desktop
        );
        let runtime = install.join(RUNTIME_EXE_NAMES[0]);
        touch(&runtime);
        assert_eq!(
            resolve_runtime_exe(&search(Some(&elsewhere), &dirs)).unwrap(),
            runtime
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn path_retries_only_spawn_not_found() {
        use std::io::ErrorKind::{InvalidInput, NotFound, PermissionDenied};
        for (installed, error, expected) in [
            (None, NotFound, vec!["float-headless", "float-desktop"]),
            (None, PermissionDenied, vec!["float-headless"]),
            (None, InvalidInput, vec!["float-headless"]),
            (
                Some(Path::new("float-headless")),
                NotFound,
                vec!["float-headless"],
            ),
        ] {
            let mut attempts = Vec::new();
            let result = spawn_runtime(installed, |exe| {
                attempts.push(exe.to_owned());
                Err::<(), _>(error.into())
            });
            assert_eq!(result.unwrap_err().kind(), error);
            assert_eq!(
                attempts,
                expected.into_iter().map(PathBuf::from).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn started_child_failure_is_not_retried() {
        let mut attempts = Vec::new();
        let exit = spawn_runtime(None, |exe| {
            attempts.push(exe.to_owned());
            Ok(23)
        })
        .unwrap();
        assert_eq!(exit, 23);
        assert_eq!(attempts, [PathBuf::from("float-headless")]);
    }

    #[test]
    fn missing_installed_runtime_falls_back_to_path() {
        let root = fixture_root("floatctl_fallback");
        let exe = root.join("floatctl");
        // A CLI copied outside the app can still find a runtime on PATH.
        assert_eq!(resolve_runtime_exe(&search(Some(&exe), &[])), None);
        // With no current exe at all: PATH fallback.
        assert_eq!(resolve_runtime_exe(&search(None, &[])), None);
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(all(test, unix))]
mod idle_reconnect_tests {
    use super::*;
    use std::io::BufRead;
    use std::os::unix::net::UnixListener;
    use std::thread;

    fn receive_request(stream: &mut UnixStream, expected_method: &str) -> String {
        let mut line = String::new();
        BufReader::new(stream.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        let request: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["method"], expected_method);
        assert_eq!(request["token"], "test-token");
        request["id"].as_str().unwrap().to_owned()
    }

    #[test]
    fn capture_stop_reconnects_after_server_closes_idle_start_socket() {
        let temp_dir = PathBuf::from("/tmp").join(format!(
            "fc{}-{}",
            std::process::id(),
            &Uuid::new_v4().simple().to_string()[..8]
        ));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let socket_path = temp_dir.join("automation.sock");
        let listener = UnixListener::bind(&socket_path).unwrap();
        let server = thread::spawn(move || {
            let (mut start_stream, _) = listener.accept().unwrap();
            let start_id = receive_request(&mut start_stream, "capture_start");
            writeln!(
                start_stream,
                "{}",
                json!({"id": start_id, "result": {"started": true}})
            )
            .unwrap();
            drop(start_stream); // Represents the runtime's idle-socket timeout.

            let (mut stop_stream, _) = listener.accept().unwrap();
            let stop_id = receive_request(&mut stop_stream, "capture_stop");
            writeln!(
                stop_stream,
                "{}",
                json!({"id": stop_id, "result": {"stopped": true}})
            )
            .unwrap();
        });

        let discovery = Discovery {
            socket_path,
            http_url: None,
            token: "test-token".to_owned(),
        };
        let mut connection = Connection::open(&discovery);
        connection.must("capture_start", json!({"path": "capture.wav"}));
        thread::sleep(Duration::from_millis(20));
        connection = reopen_after_idle(&discovery, connection);
        assert_eq!(
            connection.must("capture_stop", json!({})),
            json!({"stopped": true})
        );
        server.join().unwrap();
        std::fs::remove_dir_all(temp_dir).unwrap();
    }
}
