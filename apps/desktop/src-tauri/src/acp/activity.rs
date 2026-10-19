//! Bounded activity facts produced by Float's tool dispatcher, not agent narration.
use float_tools::{ToolApi, ToolError};
use serde_json::{Value, json};

fn display(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(|s| s.chars().filter(|c| !c.is_control()).take(160).collect())
}

pub(super) fn input(params: &Value) -> Value {
    let mut result = serde_json::Map::new();
    for key in [
        "name",
        "track",
        "instrument",
        "bars",
        "kind",
        "skill_id",
        "method",
    ] {
        if let Some(value) = display(&params[key]) {
            result.insert(key.into(), json!(value));
        }
    }
    for key in ["gain_db", "pan"] {
        if params[key].is_number() {
            result.insert(key.into(), params[key].clone());
        }
    }
    if let Some(label) = display(&params["batch"]["label"]) {
        result.insert("label".into(), json!(label));
    }
    if let Some(commands) = params["batch"]["commands"].as_array() {
        result.insert("command_count".into(), json!(commands.len()));
        result.insert(
            "command_kinds".into(),
            json!(
                commands
                    .iter()
                    .take(8)
                    .filter_map(|c| display(&c["kind"]))
                    .collect::<Vec<_>>()
            ),
        );
    }
    Value::Object(result)
}

/// Resolves instrument and measurement targets to real track names, without exposing IDs or paths.
pub(super) fn resolve_target(api: &ToolApi, params: &Value, input: &mut Value) {
    if input.get("instrument").is_none()
        && let Some(name) = display(&params["instrument_id"])
    {
        input["instrument"] = json!(name);
    }
    let id = |value: &Value| value.as_str().and_then(|s| uuid::Uuid::parse_str(s).ok());
    let instance = id(&params["instance_id"]);
    let track_id = id(&params["track_id"]).or_else(|| id(&params["target"]["track_id"]));
    let clip_id = id(&params["target"]["clip_id"]);
    if instance.is_none() && track_id.is_none() && clip_id.is_none() {
        return;
    }
    if let Ok((project, _)) = api.current_project()
        && let Some(track) = project.tracks().iter().find(|t| {
            track_id.is_some_and(|id| t.id().as_uuid() == id)
                || instance.is_some_and(|id| t.chain().iter().any(|e| e.id().as_uuid() == id))
                || clip_id.is_some_and(|id| t.clips().iter().any(|c| c.id.as_uuid() == id))
        })
        && let Some(name) = display(&json!(track.name()))
    {
        input["track"] = json!(name);
    }
}

fn measurement(value: &Value, facts: &mut serde_json::Map<String, Value>) {
    for (key, value) in [
        ("frames", &value["analysis"]["frames"]),
        ("sample_rate", &value["analysis"]["sample_rate"]),
        (
            "true_peak_dbtp",
            &value["analysis"]["loudness"]["true_peak_dbtp"],
        ),
        (
            "integrated_lufs",
            &value["analysis"]["loudness"]["integrated_lufs"],
        ),
        ("truncated", &value["truncated"]),
    ] {
        if value.is_number() || value.is_boolean() {
            facts.insert(key.into(), value.clone());
        }
    }
}

pub(super) fn outcome(api: &ToolApi, result: Result<&Value, &ToolError>) -> Value {
    let mut facts = serde_json::Map::new();
    // Observed project state is explicitly separate from the tool's committed revision.
    if let Ok((project, revision)) = api.current_project() {
        let clips = project.tracks().iter().flat_map(|track| track.clips());
        let notes: usize = clips
            .map(|clip| match &clip.content {
                float_core::ClipContent::Midi(midi) => midi.notes.len(),
                _ => 0,
            })
            .sum();
        facts.insert("observed_revision".into(), json!(revision));
        facts.insert("track_count".into(), json!(project.tracks().len()));
        facts.insert("note_count".into(), json!(notes));
    }
    match result {
        Ok(value) => {
            measurement(value, &mut facts);
            for key in [
                "revision",
                "base_revision",
                "source_revision",
                "history_entry_id",
            ] {
                if value[key].is_number() {
                    facts.insert(key.into(), value[key].clone());
                }
            }
            if let Some(value) = display(&value["summary"]) {
                facts.insert("summary".into(), json!(value));
            }
            if let Some(value) = display(&value["outcome"]) {
                facts.insert("outcome".into(), json!(value));
            }
            if let Some(changes) = value["diff"]["changes"].as_array() {
                facts.insert("change_count".into(), json!(changes.len()));
            }
        }
        Err(error) => {
            facts.insert("error_code".into(), json!(error.code()));
            facts.insert(
                "error_message".into(),
                json!(error.message().chars().take(300).collect::<String>()),
            );
            // An I/O failure after commit must not be displayed as 'nothing changed'.
            for key in ["commit_applied", "before_revision", "after_revision"] {
                if let Some(value) = error
                    .details()
                    .get(key)
                    .filter(|v| v.is_number() || v.is_boolean())
                {
                    facts.insert(key.into(), value.clone());
                }
            }
        }
    }
    Value::Object(facts)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn measurements_copy_numeric_results_without_pcm_or_unrelated_fields() {
        let mut facts = serde_json::Map::new();
        measurement(
            &json!({"analysis":{"frames":384000,"sample_rate":48000,"loudness":{"true_peak_dbtp":-11.0,"integrated_lufs":-23.0}},"audio":[0.1,0.2],"path":"SECRET","truncated":false}),
            &mut facts,
        );
        assert_eq!(facts["frames"], 384000);
        assert_eq!(facts["true_peak_dbtp"], -11.0);
        assert!(!facts.contains_key("audio"));
        assert!(!facts.contains_key("path"));
    }

    #[test]
    fn activity_omits_paths_raw_arguments_and_bounds_display_text() {
        let value = input(
            &json!({"name":"x".repeat(500),"path":"/secret/file","token":"SECRET","notes":"PRIVATE MIDI", "batch":{"label":"Add drums","commands":[{"kind":"add_track","path":"/secret"}]}}),
        );
        assert_eq!(value["name"].as_str().unwrap().len(), 160);
        assert_eq!(value["command_count"], 1);
        assert!(!value.to_string().contains("SECRET"));
        assert!(!value.to_string().contains("/secret"));
        assert!(!value.to_string().contains("PRIVATE"));
    }
}
