//! `floatctl`: dependency-light client for Float DAW's local Automation RPC.
//!
//! Every Tauri command is callable by name with one JSON object of parameters; a few
//! convenience subcommands cover the common agent loop (launch → edit → play → capture →
//! analyze → shutdown). See `docs/tasks/0081_automation_rpc.md`.

#[cfg(unix)]
use std::io::Write;
use std::io::{BufRead, BufReader};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;

use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

const USAGE: &str = "floatctl — Float DAW Automation RPC client

USAGE
  floatctl launch --project P [--new-project] [--no-audio] [--http-port N] [--wait]
      Start `float-desktop --headless` for project P. Prints the discovery JSON line and
      detaches (use --wait to stay attached until the runtime exits).

  floatctl <target> <method> [json-params]
      Call any RPC/Tauri method by name. Params are one JSON object (snake_case keys).
      e.g. floatctl --project P transport_control '{\"action\":{\"type\":\"seek\",\"sample\":0}}'

  floatctl <target> <subcommand> ...
      describe                      list methods and param hints
      state                         query_state
      play | stop | seek SAMPLE     transport
      add-track NAME [audio|midi]   apply_batch(add_track) with a fresh id
      record-audio TRACK_ID WAV --seconds N   record a WAV through the synthetic input
      record-midi TRACK_ID --notes '60:0:500,64:250:500'   inject and record MIDI notes
      capture PATH --seconds N      capture_start, wait, capture_stop → report
      events [--count N] [--seconds S]   subscribe and print events as JSON lines
      script FILE                   JSON-lines {\"method\",\"params\"} executed in order
      shutdown                      ask the runtime to exit

TARGET (one of)
  --project P            read P/.floatdaw/automation.json
  --discovery FILE       read an explicit discovery file
  --socket PATH --token T

Exit codes: 0 ok, 1 RPC/transport error, 2 usage error.";

#[derive(Deserialize)]
struct Discovery {
    #[cfg_attr(windows, allow(dead_code))]
    socket_path: PathBuf,
    token: String,
    #[serde(default)]
    #[cfg(windows)]
    http_url: Option<String>,
}

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2)
}

fn fail(message: impl std::fmt::Display) -> ! {
    eprintln!("floatctl: {message}");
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
            read_discovery(
                &Path::new(&project)
                    .join(".floatdaw")
                    .join("automation.json"),
            )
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
                #[cfg(windows)]
                http_url: None,
            }
        }
        _ => usage(),
    }
}

struct Connection {
    #[cfg(unix)]
    stream: UnixStream,
    #[cfg(unix)]
    reader: BufReader<UnixStream>,
    #[cfg(windows)]
    http_url: String,
    token: String,
}

impl Connection {
    #[cfg(unix)]
    fn open(discovery: &Discovery) -> Self {
        let stream = UnixStream::connect(&discovery.socket_path).unwrap_or_else(|error| {
            fail(format!(
                "connect {}: {error}",
                discovery.socket_path.display()
            ))
        });
        let reader = BufReader::new(stream.try_clone().unwrap_or_else(|error| fail(error)));
        Self {
            stream,
            reader,
            token: discovery.token.clone(),
        }
    }

    #[cfg(windows)]
    fn open(discovery: &Discovery) -> Self {
        Self {
            http_url: discovery
                .http_url
                .clone()
                .unwrap_or_else(|| fail("discovery does not contain a Windows HTTP endpoint")),
            token: discovery.token.clone(),
        }
    }

    #[cfg(unix)]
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
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
                return Err(message.to_owned());
            }
            return Ok(response.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    #[cfg(windows)]
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let runtime = tokio::runtime::Runtime::new().map_err(|error| error.to_string())?;
        let url = format!("{}/invoke/{method}", self.http_url.trim_end_matches('/'));
        let token = self.token.clone();
        runtime.block_on(async move {
            let response = reqwest::Client::new()
                .post(url)
                .bearer_auth(token)
                .json(&params)
                .send()
                .await
                .map_err(|error| error.to_string())?;
            let body: Value = response.json().await.map_err(|error| error.to_string())?;
            if let Some(error) = body.get("error") {
                return Err(error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error")
                    .to_owned());
            }
            Ok(body.get("result").cloned().unwrap_or(Value::Null))
        })
    }

    fn must(&mut self, method: &str, params: Value) -> Value {
        self.call(method, params)
            .unwrap_or_else(|error| fail(format!("{method}: {error}")))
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

fn launch(args: &[String]) {
    let wait = args.iter().any(|arg| arg == "--wait");
    let exe = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(|dir| dir.join("float-desktop")))
        .filter(|path| path.exists())
        .unwrap_or_else(|| PathBuf::from("float-desktop"));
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
    command.stdout(Stdio::piped()).stderr(Stdio::inherit());
    let mut child = command
        .spawn()
        .unwrap_or_else(|error| fail(format!("launch: {error}")));
    let stdout = child.stdout.take().expect("piped stdout");
    let mut line = String::new();
    let read = BufReader::new(stdout)
        .read_line(&mut line)
        .unwrap_or_else(|error| fail(format!("launch read: {error}")));
    if read == 0 {
        let status = child.wait().map(|s| s.to_string()).unwrap_or_default();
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

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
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
            #[cfg(windows)]
            fail("events streaming is not yet available in the Windows floatctl client");
            #[cfg(unix)]
            {
                let count: Option<usize> = flag_value(&args, "--count");
                let seconds: Option<f64> = flag_value(&args, "--seconds");
                connection.must("subscribe", json!({}));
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
                return;
            }
        }
        "script" => {
            let file = args.first().unwrap_or_else(|| usage());
            let reader =
                BufReader::new(std::fs::File::open(file).unwrap_or_else(|error| fail(error)));
            let mut out = Vec::new();
            for line in reader.lines() {
                let line = line.unwrap_or_else(|error| fail(error));
                if line.trim().is_empty() || line.trim_start().starts_with('#') {
                    continue;
                }
                let request: Value = serde_json::from_str(&line)
                    .unwrap_or_else(|error| fail(format!("script line {line:?}: {error}")));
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
