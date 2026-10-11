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
    pub(crate) fn event(&mut self, kind: &str, mut payload: Value) {
        let Some(file) = self.file.as_mut() else {
            return;
        };
        redact_paths(&mut payload);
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
                    .split(|c: char| "\"'=:([]{`,};\n\r".contains(c))
                    .any(|word| {
                        let normalized = word
                            .trim()
                            .trim_end_matches(['.', '!', '?'])
                            .replace('\\', "/");
                        let Some((_, file)) = normalized.rsplit_once('/') else {
                            return false;
                        };
                        (normalized.matches('/').count() >= 2
                            && normalized
                                .split_whitespace()
                                .any(|part| part.ends_with('/')))
                            || normalized.starts_with("./")
                            || normalized.starts_with("../")
                            || file.rsplit_once('.').is_some_and(|(stem, extension)| {
                                !stem.is_empty()
                                    && !extension.is_empty()
                                    && extension.chars().all(char::is_alphanumeric)
                            })
                    })
                || chars.iter().enumerate().any(|(index, c)| {
                    (*c == '/'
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
            "relative":["exports/mix.wav", "samples/kick.wav", r"samples\kick.wav", "failed to open samples/kick.wav", "failed to open exports/my mix.wav", "exports/stems/", "failed to open exports/stems/ for rendering"],
            "notation":"audio/MIDI and/or C/E C4 1/3",
            "nested":[r"C:\Users\private\song.wav", r"\\server\private\song.wav"],
            "result":r#"{"output_path":"/private/folder/export.wav"}"#});
        writer.event("tool", payload.clone());
        let written = std::fs::read_to_string(writer.path().unwrap()).unwrap();
        assert!(!written.contains("private"));
        assert!(!written.contains("mix.wav"));
        assert!(!written.contains("kick.wav"));
        assert!(!written.contains("my mix.wav"));
        assert!(!written.contains("stems"));
        let event: Value = serde_json::from_str(written.trim()).unwrap();
        assert_eq!(event["call_id"], "call-1");
        assert_eq!(event["revision_before"], 3);
        assert_eq!(event["data"]["arguments"]["notes"], "C4 1/3");
        assert_eq!(event["data"]["notation"], "audio/MIDI and/or C/E C4 1/3");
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
}
