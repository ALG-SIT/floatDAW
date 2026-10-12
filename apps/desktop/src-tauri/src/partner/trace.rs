//! Per-run JSONL traces for diagnosis and evaluation (ADR-0110 "記録と評価").
//!
//! Traces stay on this machine in the app configuration directory. They never
//! contain credentials. Path-bearing text is replaced before serialization; the
//! live observations and tool arguments used by the run are unchanged.

use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Directory inside the app configuration directory.
pub(crate) const TRACE_DIR: &str = "partner-traces";
/// Most recent runs kept.
const MAX_TRACES: usize = 50;
/// Total bytes kept across traces.
const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;
/// Upper bound for one trace file; later events are dropped.
const MAX_TRACE_BYTES: u64 = 4 * 1024 * 1024;
/// Upper bound for one recorded text field.
const MAX_FIELD_CHARS: usize = 8_000;

/// Appends events for one run. A trace that cannot be written is disabled
/// silently: diagnostics never fail a user request.
pub(crate) struct TraceWriter {
    file: Option<std::fs::File>,
    path: Option<PathBuf>,
    written: u64,
    started: std::time::Instant,
}

impl TraceWriter {
    /// A writer that records nothing (tests and runs without a config dir).
    pub(crate) fn disabled() -> Self {
        Self {
            file: None,
            path: None,
            written: 0,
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
        match std::fs::File::create(&path) {
            Ok(file) => Self {
                file: Some(file),
                path: Some(path),
                written: 0,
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
        let Some(file) = self.file.as_mut() else {
            return;
        };
        let kept = static_result
            .then(|| payload.as_object_mut().and_then(|map| map.remove("result")))
            .flatten();
        redact_paths(&mut payload);
        if let (Some(result), Some(map)) = (kept, payload.as_object_mut()) {
            map.insert("result".to_owned(), result);
        }
        bound_strings(&mut payload);
        let line = json!({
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
        if self.written + bytes > MAX_TRACE_BYTES {
            return;
        }
        if writeln!(file, "{line}").is_ok() {
            self.written += bytes;
        } else {
            self.file = None;
        }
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
            let chars = text.chars().collect::<Vec<_>>();
            let has_path = text.contains("~/")
                || text
                    .split(|c: char| c.is_whitespace() || "\"'=:([]{`,};".contains(c))
                    .any(|word| {
                        let token = word.trim_end_matches(['.', '!', '?']).replace('\\', "/");
                        token.contains('/')
                            && !token.chars().all(|c| c == '/')
                            && !is_slash_notation(&token)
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
                });
            if has_path {
                *text = "[redacted local path]".to_owned();
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_paths),
        Value::Object(map) => {
            for (key, value) in map {
                if (key == "path" || key.ends_with("_path") || key == "directory")
                    && value.is_string()
                {
                    *value = Value::String("[redacted local path]".to_owned());
                } else {
                    redact_paths(value);
                }
            }
        }
        _ => {}
    }
}

/// Common prose and musical notation use slash without naming a local asset.
/// Path-valued fields are redacted regardless of these textual exceptions.
fn is_slash_notation(token: &str) -> bool {
    if matches!(
        token.to_ascii_lowercase().as_str(),
        "audio/midi"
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
    if !left.is_empty()
        && !right.is_empty()
        && left.chars().all(|c| c.is_ascii_digit())
        && right.chars().all(|c| c.is_ascii_digit())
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
    use super::*;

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
