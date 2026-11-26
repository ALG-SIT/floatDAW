//! Shared built-in and ACP per-run JSONL traces for diagnosis and evaluation (ADR-0110 "記録と評価").
//!
//! Traces stay on this machine in the app configuration directory. Protocol auth,
//! credential fields and recognized key formats are removed before serialization; the
//! live observations and tool arguments used by the run are unchanged.

use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Directory inside the app configuration directory.
pub(crate) const TRACE_DIR: &str = "partner-traces";
/// Most recent runs kept.
const MAX_TRACES: usize = 50;
/// Total bytes kept across traces.
const MAX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
/// Upper bound for one trace file, including the reserved run outcome.
const MAX_TRACE_BYTES: u64 = 32 * 1024 * 1024;
/// Keep job settlement and the final outcome even when streamed activity fills the trace.
const OUTCOME_RESERVE_BYTES: u64 = 32 * 1024;
/// Upper bound for one recorded text field.
const MAX_FIELD_CHARS: usize = 8_000;
const LOCAL_PATH_MASK: &str = "[redacted local path]";

/// Appends events for one run. A trace that cannot be written is disabled
/// silently: diagnostics never fail a user request.
pub(crate) struct TraceWriter {
    file: Option<std::fs::File>,
    path: Option<PathBuf>,
    written: u64,
    truncated: bool,
    started: std::time::Instant,
}

impl TraceWriter {
    /// A writer that records nothing (tests and runs without a config dir).
    pub(crate) fn disabled() -> Self {
        Self {
            file: None,
            path: None,
            written: 0,
            truncated: false,
            started: std::time::Instant::now(),
        }
    }

    /// Opens `<config_dir>/partner-traces/<run_id>.jsonl` after pruning old traces.
    pub(crate) fn open(config_dir: &Path, run_id: uuid::Uuid) -> Self {
        let directory = config_dir.join(TRACE_DIR);
        if std::fs::create_dir_all(&directory).is_err() {
            return Self::disabled();
        }
        prune(&directory);
        let path = directory.join(format!("{run_id}.jsonl"));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(file) => Self {
                file: Some(file),
                path: Some(path),
                written: 0,
                truncated: false,
                started: std::time::Instant::now(),
            },
            Err(_) => Self::disabled(),
        }
    }

    /// Path of the trace file, when one is being written.
    pub(crate) fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Records one event with its elapsed time.
    pub(crate) fn event(&mut self, kind: &str, payload: Value) {
        self.write_event(kind, payload, false);
    }

    /// Records a tool event whose `result` is fixed application text (tool
    /// catalogs, command schemas, Skills). Such text contains prose like
    /// "mute/solo" that cannot be told apart from a relative path, and it holds
    /// no user data, so the result is kept verbatim. Arguments are still redacted.
    pub(crate) fn event_with_static_result(&mut self, kind: &str, payload: Value) {
        self.write_event(kind, payload, true);
    }

    fn write_event(&mut self, kind: &str, mut payload: Value, static_result: bool) {
        let outcome = matches!(kind, "settling" | "run_end");
        if self.truncated && !outcome {
            return;
        }
        let Some(file) = self.file.as_mut() else {
            return;
        };
        let kept = static_result
            .then(|| payload.as_object_mut().and_then(|map| map.remove("result")))
            .flatten();
        redact_secrets_and_media(&mut payload);
        // Only the two tool completion formats supply an error message here.
        // ACP traffic, tool arguments and nested/encoded observations keep the
        // whole-field mask, even if they happen to contain an error-like key.
        let error_message = (kind == "tool" && payload["is_error"] == true).then(|| {
            if payload["error"].is_object() {
                "/error/message" // ACP's structured error
            } else {
                "/result" // Built-in Partner's error observation
            }
        });
        let diagnostic = error_message.and_then(|pointer| {
            let text = payload.pointer(pointer)?.as_str()?;
            redact_delimited_posix_path(text).map(|diagnostic| (pointer, diagnostic))
        });
        redact_paths(&mut payload);
        if let Some((pointer, diagnostic)) = diagnostic
            && let Some(message) = payload.pointer_mut(pointer)
        {
            *message = Value::String(diagnostic);
        }
        if let (Some(result), Some(map)) = (kept, payload.as_object_mut()) {
            map.insert("result".to_owned(), result);
        }
        bound_strings(&mut payload);
        let line = json!({
            "schema_version": 1,
            "app_version": env!("CARGO_PKG_VERSION"),
            "elapsed_ms": self.started.elapsed().as_millis() as u64,
            "kind": kind,
            "call_id": payload.get("call_id"),
            "history_entry_id": payload.get("history_entry_id"),
            "revision_before": payload.get("revision_before").or_else(|| payload.get("before_revision")).or_else(|| payload.get("base_revision")),
            "revision_after": payload.get("revision_after").or_else(|| payload.get("after_revision")).or_else(|| payload.get("revision")),
            "data": payload,
        })
        .to_string();
        let bytes = line.len() as u64 + 1;
        let limit = if outcome {
            MAX_TRACE_BYTES
        } else {
            MAX_TRACE_BYTES.saturating_sub(OUTCOME_RESERVE_BYTES)
        };
        if self.written + bytes > limit {
            if !self.truncated {
                let marker = json!({"schema_version":1, "elapsed_ms":self.started.elapsed().as_millis() as u64,
                    "kind":"trace_truncated", "data":{"reason":"size_limit"}}).to_string();
                if self.written + (marker.len() as u64) < MAX_TRACE_BYTES
                    && writeln!(file, "{marker}").is_ok()
                {
                    self.written += marker.len() as u64 + 1;
                }
                self.truncated = true;
            }
            return;
        }
        if writeln!(file, "{line}").is_ok() {
            self.written += bytes;
        } else {
            self.file = None;
        }
    }
}

/// Protocol auth and PCM never belong in diagnostic traces. Sanitize recursively,
/// including JSON-encoded tool observations, before applying text/size bounds.
fn redact_secrets_and_media(value: &mut Value) {
    match value {
        Value::Object(map) => {
            // ACP configuration names its credential in `id`/`category`, while
            // the credential itself may live under the neutral `currentValue` key.
            let credential_option = ["id", "category"].iter().any(|key| {
                map.get(*key).and_then(Value::as_str).is_some_and(|value| {
                    let value = value.to_ascii_lowercase();
                    [
                        "password",
                        "secret",
                        "token",
                        "api_key",
                        "apikey",
                        "credential",
                        "authorization",
                    ]
                    .iter()
                    .any(|part| value.contains(part))
                })
            });
            let media = map
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| matches!(kind, "image" | "audio"));
            for (key, value) in map {
                if credential_option && matches!(key.as_str(), "currentValue" | "value" | "options")
                {
                    *value = Value::String("[redacted]".into());
                    continue;
                }
                if media && key == "data" {
                    *value = Value::String("[redacted media]".into());
                    continue;
                }
                let key = key.to_ascii_lowercase();
                if [
                    "authorization",
                    "password",
                    "secret",
                    "api_key",
                    "apikey",
                    "access_token",
                    "refresh_token",
                    "token",
                    "login_code",
                    "headers",
                    "pcm",
                    "samples",
                    "state_blob",
                    "base64",
                    "audio_data",
                ]
                .contains(&key.as_str())
                    || key.ends_with("_secret")
                    || key.ends_with("_token")
                {
                    *value = Value::String("[redacted]".into());
                } else {
                    redact_secrets_and_media(value);
                }
            }
        }
        Value::Array(values) => values.iter_mut().for_each(redact_secrets_and_media),
        Value::String(text) => {
            if let Ok(mut nested) = serde_json::from_str::<Value>(text)
                && (nested.is_object() || nested.is_array())
            {
                redact_secrets_and_media(&mut nested);
                *text = nested.to_string();
            } else if text.contains("Bearer ")
                || text.contains("sk-ant-")
                || text.contains("sk-proj-")
            {
                *text = "[redacted credential-bearing text]".into();
            }
        }
        _ => {}
    }
}

/// Redacts the complete string when it contains a local path, including paths
/// embedded in JSON observations or errors. Avoid retaining partial directories.
fn redact_paths(value: &mut Value) {
    match value {
        Value::String(text) => {
            // Observations can be JSON encoded inside a tool-result string.
            // Keep field context so a path-only value does not redact its peers.
            if let Ok(mut nested) = serde_json::from_str::<Value>(text)
                && (nested.is_object() || nested.is_array())
            {
                redact_paths(&mut nested);
                *text = nested.to_string();
                return;
            }
            if has_path_like_text(text) {
                *text = LOCAL_PATH_MASK.to_owned();
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_paths),
        Value::Object(map) => {
            for (key, value) in map {
                if (key == "path" || key.ends_with("_path") || key == "directory")
                    && value.is_string()
                {
                    *value = Value::String(LOCAL_PATH_MASK.to_owned());
                } else {
                    redact_paths(value);
                }
            }
        }
        _ => {}
    }
}

/// Retain diagnostic prose only around one clearly delimited POSIX path.
/// A boundary we cannot establish falls back to the whole-field mask.
fn redact_delimited_posix_path(text: &str) -> Option<String> {
    if text.contains("~/")
        || text.contains(['\\', '='])
        || text.chars().any(char::is_control)
        || text.trim_start().starts_with(['{', '['])
    {
        return None;
    }
    let (start, _) = text.match_indices('/').find(|(index, _)| {
        text[..*index]
            .chars()
            .next_back()
            .is_none_or(|c| c.is_whitespace() || "\"':`".contains(c))
            && text[*index + 1..]
                .chars()
                .next()
                .is_some_and(|c| c != '/' && !c.is_whitespace())
    })?;
    let (prefix, path) = text.split_at(start);
    if matches!(prefix.as_bytes(), [.., letter, b':'] if letter.is_ascii_alphabetic())
        || has_path_like_text(prefix)
    {
        return None;
    }
    let suffix = match prefix.chars().next_back() {
        Some(quote @ ('\'' | '"' | '`')) => {
            let (body, tail) = path.split_once(quote)?;
            // Only preserve an explicit closing delimiter, optionally followed
            // by a numeric error code. Never emit arbitrary filename suffixes.
            if body.contains(['\'', '"', '`'])
                || (!tail.is_empty()
                    && !tail
                        .strip_prefix(" (code ")
                        .and_then(|code| code.strip_suffix(')'))
                        .is_some_and(|code| {
                            !code.is_empty() && code.bytes().all(|byte| byte.is_ascii_digit())
                        }))
            {
                return None;
            }
            &path[body.len()..]
        }
        _ if !path
            .chars()
            .any(|c| c.is_whitespace() || "\"'`".contains(c)) =>
        {
            ""
        }
        _ => return None,
    };
    Some(format!("{prefix}{LOCAL_PATH_MASK}{suffix}"))
}

fn has_path_like_text(text: &str) -> bool {
    let chars = text.chars().collect::<Vec<_>>();
    text.contains("~/")
        || text
            .split(|c: char| c.is_whitespace() || "\"'=:([]{`,};".contains(c))
            .any(|word| {
                let token = word.trim_end_matches(['.', '!', '?', ')']);
                let normalized = token.replace('\\', "/");
                normalized.contains('/')
                    && !normalized.chars().all(|c| c == '/')
                    && (token.contains('\\') || !is_slash_notation(token))
            })
        || chars.iter().enumerate().any(|(index, c)| {
            (*c == '/'
                && chars
                    .get(index + 1)
                    .is_some_and(|next| !next.is_whitespace() && *next != '/')
                && (index == 0
                    || chars[index - 1].is_whitespace()
                    || "\"'=:([]{`".contains(chars[index - 1])))
                || (*c == '\\'
                    && (index == 0 || chars[index - 1] == ':' || chars[index - 1] == '\\'))
        })
}

/// Common prose and musical notation use slash without naming a local asset.
/// Path-valued fields are redacted regardless of these textual exceptions.
fn is_slash_notation(token: &str) -> bool {
    if matches!(
        token.to_ascii_lowercase().as_str(),
        "audio/midi"
            | "image/png"
            | "image/jpeg"
            | "audio/wav"
            | "application/json"
            | "text/plain"
            | "and/or"
            | "i/o"
            | "input/output"
            | "read/write"
            | "on/off"
            | "true/false"
            | "yes/no"
    ) {
        return true;
    }
    let Some((left, right)) = token.split_once('/') else {
        return false;
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit());
    let letter = |part: &str| part.len() == 1 && part.as_bytes()[0].is_ascii_lowercase();
    if (digits(right)
        && (digits(left)
            || left
                .split_once("..")
                .is_some_and(|(a, b)| digits(a) && digits(b))))
        || (letter(left) && letter(right))
    {
        return true;
    }
    let is_root = |text: &str| text.starts_with(['A', 'B', 'C', 'D', 'E', 'F', 'G']);
    is_root(left)
        && left
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "#()+-".contains(c))
        && is_root(right)
        && right
            .chars()
            .skip(1)
            .all(|c| c == '#' || c == 'b' || c.is_ascii_digit())
}

fn bound_strings(value: &mut Value) {
    match value {
        Value::String(text) => {
            if let Some((cut, _)) = text.char_indices().nth(MAX_FIELD_CHARS) {
                text.truncate(cut);
                text.push('\u{2026}');
            }
        }
        Value::Array(items) => items.iter_mut().for_each(bound_strings),
        Value::Object(map) => map.values_mut().for_each(bound_strings),
        _ => {}
    }
}

/// Removes the oldest traces beyond the count and size bounds.
fn prune(directory: &Path) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    let mut traces = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "jsonl"))
        .filter_map(|entry| {
            let metadata = entry.metadata().ok()?;
            Some((metadata.modified().ok()?, metadata.len(), entry.path()))
        })
        .collect::<Vec<_>>();
    traces.sort_by_key(|left| std::cmp::Reverse(left.0));
    let mut total = 0u64;
    for (index, (_, length, path)) in traces.into_iter().enumerate() {
        total = total.saturating_add(length);
        // Keep room for the run about to start.
        if index + 1 >= MAX_TRACES || total > MAX_TOTAL_BYTES - MAX_TRACE_BYTES {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn plugin_snapshot_pixels_are_not_written_to_trace() {
        let directory = tempfile::tempdir().unwrap();
        let mut writer = super::TraceWriter::open(directory.path(), uuid::Uuid::new_v4());
        writer.event("tool", serde_json::json!({"name":"get_plugin_editor_snapshot", "result":{"snapshot_id":"observed","revision":7,"image":{"type":"image","mimeType":"image/png","data":"private-vendor-pixels"}}}));
        let written = std::fs::read_to_string(writer.path().unwrap()).unwrap();
        assert!(!written.contains("private-vendor-pixels"));
        assert!(written.contains("observed"));
        assert!(written.contains("redacted media"));
        assert!(
            written.contains("image/png"),
            "MIME types are not local paths"
        );
    }
    #[test]
    fn credential_configuration_values_are_removed() {
        let mut payload = serde_json::json!([
            {"id":"provider_api_key","currentValue":"private-value","options":[{"value":"private-value"}]},
            {"id":"model","currentValue":"haiku"}
        ]);
        super::redact_secrets_and_media(&mut payload);
        assert_eq!(payload[0]["currentValue"], "[redacted]");
        assert_eq!(payload[0]["options"], "[redacted]");
        assert_eq!(payload[1]["currentValue"], "haiku");
        assert!(!payload.to_string().contains("private-value"));
    }
    use super::*;

    #[test]
    fn shared_trace_strips_credentials_and_media_but_keeps_replay_arguments() {
        let directory = tempfile::tempdir().unwrap();
        let mut writer = TraceWriter::open(directory.path(), uuid::Uuid::new_v4());
        writer.event(
            "tool_result",
            json!({"backend":"claude", "call_id":"call-2",
            "arguments":{"notes":"C4 1/4", "expected_revision":12},
            "result":{"revision":13, "pcm":[0.1,0.2], "api_key":"secret-value",
                "nested":"{\"refresh_token\":\"secret-value\",\"ok\":true}"}}),
        );
        let text = std::fs::read_to_string(writer.path().unwrap()).unwrap();
        assert!(!text.contains("secret-value"));
        assert!(!text.contains("[0.1,0.2]"));
        let line: Value = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(line["schema_version"], 1);
        assert_eq!(line["data"]["arguments"]["expected_revision"], 12);
        assert_eq!(line["data"]["result"]["revision"], 13);
    }

    #[test]
    fn trace_redacts_nested_paths_and_embedded_observations_without_mutating_inputs() {
        let directory = tempfile::tempdir().unwrap();
        let mut writer = TraceWriter::open(directory.path(), uuid::Uuid::new_v4());
        let payload = json!({"call_id":"call-1", "revision_before":3,
            "arguments":{"path":"/Users/private/Music/a song.wav", "notes":"C4 1/3"},
            "output_path":"mix.wav",
            "relative":["exports/mix.wav", "samples/kick.wav", r"samples\kick.wav", "failed to open samples/kick.wav", "failed to open exports/my mix.wav", "exports/stems/", "failed to open exports/stems/ for rendering", "failed to open samples/kick", "assets/drums", "123/456.wav"],
            "notation":"audio/MIDI and/or C/E C4 1/3",
            "chords":"Cmaj7/E F#m/C# G/Bb",
            "path":"audio/MIDI",
            "nested":[r"C:\Users\private\song.wav", r"\\server\private\song.wav"],
            "result":r#"{"output_path":"/private/folder/export.wav"}"#});
        writer.event("tool", payload.clone());
        let written = std::fs::read_to_string(writer.path().unwrap()).unwrap();
        assert!(!written.contains("private"));
        assert!(!written.contains("mix.wav"));
        assert!(!written.contains("kick.wav"));
        assert!(!written.contains("my mix.wav"));
        assert!(!written.contains("stems"));
        assert!(!written.contains("samples/kick"));
        assert!(!written.contains("assets/drums"));
        assert!(!written.contains("123/456.wav"));
        let event: Value = serde_json::from_str(written.trim()).unwrap();
        assert_eq!(event["call_id"], "call-1");
        assert_eq!(event["revision_before"], 3);
        assert_eq!(event["data"]["arguments"]["notes"], "C4 1/3");
        assert_eq!(event["data"]["notation"], "audio/MIDI and/or C/E C4 1/3");
        assert_eq!(event["data"]["chords"], "Cmaj7/E F#m/C# G/Bb");
        assert_eq!(event["data"]["path"], "[redacted local path]");
        assert_eq!(event["data"]["chords"], "Cmaj7/E F#m/C# G/Bb");
        assert_eq!(
            payload["arguments"]["path"],
            "/Users/private/Music/a song.wav"
        );
    }

    fn recorded_data(kind: &str, payload: Value) -> Value {
        let directory = tempfile::tempdir().unwrap();
        let mut writer = TraceWriter::open(directory.path(), uuid::Uuid::new_v4());
        writer.event(kind, payload);
        let text = std::fs::read_to_string(writer.path().unwrap()).unwrap();
        let event: Value = serde_json::from_str(text.trim()).unwrap();
        event["data"].clone()
    }

    #[test]
    fn acp_request_wholly_masks_text_with_path() {
        let data = recorded_data(
            "run_start",
            json!({"request": "password=DEMO_ONLY を使い /Users/x/My Music/a.wav を開く"}),
        );
        assert_eq!(data["request"], "[redacted local path]");
    }

    #[test]
    fn acp_fragment_wholly_masks_path_with_internal_quote() {
        let data = recorded_data(
            "acp_event",
            json!({"params":{"update":{"content":{"text":"Cannot open '/Users/x/Artist's Private Client.wav"}}}}),
        );
        assert_eq!(
            data["params"]["update"]["content"]["text"],
            "[redacted local path]"
        );
    }

    #[test]
    fn tool_trace_only_preserves_diagnostics_in_error_message() {
        let message = "Range 0..4/4 exceeds limit (ratio a/b) at /Users/x/a.wav";
        let diagnostic = "Range 0..4/4 exceeds limit (ratio a/b) at [redacted local path]";
        let mask = "[redacted local path]";
        let built_in = recorded_data(
            "tool",
            json!({"is_error":true,"result":message,"arguments":{"message":message}}),
        );
        let acp = recorded_data(
            "tool",
            json!({"is_error":true,"error":{"message":message,"hint":message}}),
        );
        let success = recorded_data("tool", json!({"is_error":false,"result":message}));
        assert_eq!(built_in["result"], diagnostic);
        assert_eq!(acp["error"]["message"], diagnostic);
        assert_eq!(built_in["arguments"]["message"], mask);
        assert_eq!(acp["error"]["hint"], mask);
        assert_eq!(success["result"], mask);
    }

    #[test]
    fn tool_error_wholly_masks_ambiguous_quote_boundary() {
        let data = recorded_data(
            "tool",
            json!({"is_error":true,"result":"Cannot open '/Users/x/Artist's Private Client.wav"}),
        );
        assert_eq!(data["result"], "[redacted local path]");
    }

    #[test]
    fn tool_error_wholly_masks_ambiguous_whitespace_boundary() {
        let data = recorded_data(
            "tool",
            json!({"is_error":true,"error":{"message":"Cannot open /Users/x/Private Client.wav (code 13)"}}),
        );
        assert_eq!(data["error"]["message"], "[redacted local path]");
    }

    #[test]
    fn retains_error_context_around_delimited_posix_paths() {
        for (input, expected) in [
            (
                "Range 0..4/4 exceeds limit (ratio a/b) at /Users/x/a.wav",
                "Range 0..4/4 exceeds limit (ratio a/b) at [redacted local path]",
            ),
            (
                "Cannot open '/Users/x/a song.wav' (code 13)",
                "Cannot open '[redacted local path]' (code 13)",
            ),
        ] {
            let data = recorded_data("tool", json!({"is_error":true,"result":input}));
            assert_eq!(data["result"], expected);
        }
    }

    #[test]
    fn tool_error_wholly_masks_even_a_closed_path_with_internal_quotes() {
        let data = recorded_data(
            "tool",
            json!({"is_error":true,"result":"Cannot open '/Users/x/artist's private song.wav' (code 13)"}),
        );
        assert_eq!(data["result"], "[redacted local path]");
    }

    #[test]
    fn external_sounds_trace_keeps_windows_and_home_paths_wholly_masked() {
        for text in [
            r"Cannot open C:/Users/private/song.wav",
            r"Cannot open a\b",
            "Cannot open ~/Music/song.wav",
        ] {
            let mut value = json!(text);
            redact_paths(&mut value);
            assert_eq!(value, "[redacted local path]", "{text}");
        }
    }

    #[test]
    fn traces_are_bounded_and_pruned() {
        let directory = tempfile::tempdir().unwrap();
        let traces = directory.path().join(TRACE_DIR);
        std::fs::create_dir_all(&traces).unwrap();
        for index in 0..(MAX_TRACES + 5) {
            std::fs::write(traces.join(format!("old-{index}.jsonl")), b"{}\n").unwrap();
        }
        let mut writer = TraceWriter::open(directory.path(), uuid::Uuid::new_v4());
        writer.event(
            "model_request",
            json!({"text": "x".repeat(MAX_FIELD_CHARS + 10)}),
        );
        let count = std::fs::read_dir(&traces).unwrap().count();
        assert!(count <= MAX_TRACES, "{count}");
        let written = std::fs::read_to_string(writer.path().unwrap()).unwrap();
        let event: Value = serde_json::from_str(written.lines().next().unwrap()).unwrap();
        assert_eq!(event["kind"], "model_request");
        assert!(event["data"]["text"].as_str().unwrap().chars().count() <= MAX_FIELD_CHARS + 1);
    }

    #[test]
    fn production_activity_beyond_four_mib_is_kept_without_truncation() {
        let directory = tempfile::tempdir().unwrap();
        let mut writer = TraceWriter::open(directory.path(), uuid::Uuid::new_v4());
        for index in 0..600 {
            writer.event(
                "tool",
                json!({"call_id":index,"result":"x".repeat(MAX_FIELD_CHARS)}),
            );
        }
        writer.event("run_end", json!({"result":{"stopReason":"end_turn"}}));
        let text = std::fs::read_to_string(writer.path().unwrap()).unwrap();
        assert!(text.len() > 4 * 1024 * 1024);
        assert!(text.len() as u64 <= MAX_TRACE_BYTES);
        let events: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            events
                .iter()
                .filter(|event| event["kind"] == "tool")
                .count(),
            600
        );
        assert!(
            !events
                .iter()
                .any(|event| event["kind"] == "trace_truncated")
        );
        assert_eq!(
            events.last().unwrap()["data"]["result"]["stopReason"],
            "end_turn"
        );
    }

    #[test]
    fn full_trace_keeps_redacted_settlement_and_run_outcome_within_limit() {
        let directory = tempfile::tempdir().unwrap();
        let mut writer = TraceWriter::open(directory.path(), uuid::Uuid::new_v4());
        let path = writer.path().unwrap().to_owned();
        for _ in 0..(MAX_TRACE_BYTES as usize / MAX_FIELD_CHARS + 100) {
            writer.event("acp_event", json!({"text":"x".repeat(MAX_FIELD_CHARS)}));
        }
        writer.event("settling", json!({"result":{"settled":true,"revision":96}}));
        writer.event("run_end", json!({"error":"Agent request timed out or disconnected", "token":"private-secret", "cancelled":false}));
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.len() as u64 <= MAX_TRACE_BYTES);
        assert!(!text.contains("private-secret"));
        let events: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            events
                .iter()
                .filter(|event| event["kind"] == "trace_truncated")
                .count(),
            1
        );
        assert_eq!(events[events.len() - 2]["kind"], "settling");
        assert_eq!(events.last().unwrap()["kind"], "run_end");
        assert_eq!(
            events.last().unwrap()["data"]["error"],
            "Agent request timed out or disconnected"
        );
        assert_eq!(events.last().unwrap()["data"]["cancelled"], false);
    }

    #[test]
    fn static_results_and_lone_slashes_are_not_paths() {
        let directory = tempfile::tempdir().unwrap();
        let mut writer = TraceWriter::open(directory.path(), uuid::Uuid::new_v4());
        writer.event(
            "tool",
            json!({"result": "Dm9 → G13 / A7alt", "arguments": {"message": "Bdim7 / A7alt"}}),
        );
        writer.event_with_static_result(
            "tool",
            json!({"result": "- project_summary: tempo, mute/solo state", "arguments": {"path": "/Users/private/a.wav"}}),
        );
        let written = std::fs::read_to_string(writer.path().unwrap()).unwrap();
        let events: Vec<Value> = written
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(events[0]["data"]["result"], "Dm9 → G13 / A7alt");
        assert_eq!(events[0]["data"]["arguments"]["message"], "Bdim7 / A7alt");
        assert_eq!(
            events[1]["data"]["result"],
            "- project_summary: tempo, mute/solo state"
        );
        assert_eq!(
            events[1]["data"]["arguments"]["path"],
            "[redacted local path]"
        );
    }
}
