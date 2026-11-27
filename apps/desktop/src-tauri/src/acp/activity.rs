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
    if let Some(scope) = value["render_scope"].as_str()
        && matches!(scope, "project_mix" | "isolated_track" | "isolated_clip")
    {
        facts.insert("render_scope".into(), json!(scope));
    }
    if value["analysis"].is_object()
        && value["range"].is_object()
        && let Some(revision) = value["revision"]
            .as_u64()
            .or_else(|| value["source_revision"].as_u64())
    {
        facts.insert("measurement_revision".into(), json!(revision));
    }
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
    if let Some(range) = value["range"].as_object() {
        let mut safe_range = serde_json::Map::new();
        for key in ["start_sample", "end_sample"] {
            if let Some(sample) = range.get(key).filter(|sample| sample.is_u64()) {
                safe_range.insert(key.into(), sample.clone());
            }
        }
        if !safe_range.is_empty() {
            facts.insert("range".into(), Value::Object(safe_range));
        }
    }
    if let Some(end) = value["project_end_sample"].as_u64() {
        facts.insert("project_end_sample".into(), json!(end));
    }
    if let Some(truncated) = value["truncated"].as_bool() {
        facts.insert("truncated".into(), json!(truncated));
    } else if value["analysis"].is_object() && value["range"].is_object() {
        facts.insert("truncated".into(), Value::Null);
    }
    if let (Some(start), Some(end), Some(project_end), Some(truncated)) = (
        value["range"]["start_sample"].as_u64(),
        value["range"]["end_sample"].as_u64(),
        value["project_end_sample"].as_u64(),
        value["truncated"].as_bool(),
    ) {
        facts.insert(
            "full_project_analysis".into(),
            json!(start == 0 && end >= project_end && !truncated),
        );
    }
    if let Some(status) = value["fidelity"]["status"].as_str()
        && matches!(status, "full" | "degraded" | "failed")
    {
        facts.insert("fidelity".into(), json!({"status": status}));
    } else if value["analysis"].is_object() && value["range"].is_object() {
        facts.insert("fidelity".into(), Value::Null);
    }
    if let Some(clipping) = value["analysis"]["diagnostics"]["clipping"].as_array() {
        facts.insert("clipping_interval_count".into(), json!(clipping.len()));
    } else if value["analysis"].is_object() && value["range"].is_object() {
        facts.insert("clipping_interval_count".into(), Value::Null);
    }
}

fn job_status(value: &Value, facts: &mut serde_json::Map<String, Value>) {
    if let Some(job_id) = value["job_id"].as_str()
        && let Ok(job_id) = uuid::Uuid::parse_str(job_id)
    {
        facts.insert("job_id".into(), json!(job_id.to_string()));
    }
    if let Some(status) = value["status"].as_str()
        && matches!(
            status,
            "pending" | "running" | "completed" | "failed" | "cancelled" | "interrupted"
        )
    {
        facts.insert("status".into(), json!(status));
    }
    if value["progress"].is_number() {
        facts.insert("progress".into(), value["progress"].clone());
    }
    for key in ["source_revision", "output_revision"] {
        if value[key].is_number() {
            facts.insert(key.into(), value[key].clone());
        }
    }
}

fn revisions(value: &Value, facts: &mut serde_json::Map<String, Value>) {
    for key in [
        "revision",
        "base_revision",
        "source_revision",
        "output_revision",
        "history_entry_id",
        "project_end_sample",
    ] {
        // Measurement results expose their revision under the explicit
        // measurement_revision field above; do not alias it as a commit revision.
        if key == "revision" && value["analysis"].is_object() {
            continue;
        }
        if value[key].is_number() {
            facts.insert(key.into(), value[key].clone());
        }
    }
}

fn error_facts(error: &ToolError, facts: &mut serde_json::Map<String, Value>) {
    facts.insert("error_code".into(), json!(error.code()));
    // Error messages may contain paths or provider text. Keep only structured facts.
    for key in ["commit_applied", "before_revision", "after_revision"] {
        if let Some(value) = error
            .details()
            .get(key)
            .filter(|value| value.is_number() || value.is_boolean())
        {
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
            if value["scope"] == "project_mix" && value["job_id"].is_string() {
                if value["status"] == "completed" && value["result"].is_object() {
                    measurement(&value["result"], &mut facts);
                    facts.insert("render_scope".into(), json!("project_mix"));
                    if let Some(recovered) = value["recovered"].as_bool() {
                        facts.insert("recovered".into(), json!(recovered));
                    }
                    if let Some(source) = value["result_source"].as_str()
                        && matches!(source, "persisted_record" | "worker_output")
                    {
                        facts.insert("result_source".into(), json!(source));
                    }
                    if value["result_verification"] == "not_reverified" {
                        facts.insert("result_verification".into(), json!("not_reverified"));
                    }
                }
            } else {
                measurement(value, &mut facts);
            }
            revisions(value, &mut facts);
            if let Some(value) = display(&value["summary"]) {
                facts.insert("summary".into(), json!(value));
            }
            if let Some(value) = display(&value["outcome"]) {
                facts.insert("outcome".into(), json!(value));
            }
            job_status(value, &mut facts);
            if let Some(changes) = value["diff"]["changes"].as_array() {
                facts.insert("change_count".into(), json!(changes.len()));
            }
        }
        Err(error) => {
            // An I/O failure after commit must not be displayed as 'nothing changed'.
            error_facts(error, &mut facts);
        }
    }
    Value::Object(facts)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn analysis_job_public_outcome_preserves_completed_measurements_only() {
        use float_tools::{
            AnalysisJobDurability, AnalysisJobScope, AnalysisJobState, AnalysisJobStatus,
        };
        let dir = tempfile::tempdir().unwrap();
        let (service, runtime, _) =
            float_tools::open_project_service(dir.path(), "activity").unwrap();
        drop(runtime);
        let api = ToolApi::new(
            service,
            "activity",
            float_core::PermissionLevel::ReadOnly,
            None,
        );
        let result = float_tools::ProjectAnalysisResult {
            retry_hint: None,
            revision: 17,
            range: float_tools::SampleRange {
                start_sample: 128,
                end_sample: 256,
            },
            project_end_sample: 1024,
            truncated: true,
            fidelity: float_tools::PreviewFidelity::Full,
            analysis: float_dsp::analyze_interleaved(
                &[1.2; 256],
                2,
                48_000,
                float_dsp::AnalysisKind::Full,
            ),
            short_term_series: None,
            stereo: None,
        };
        for recovered in [false, true] {
            let mut status = AnalysisJobStatus {
                job_id: uuid::Uuid::new_v4().to_string(),
                status: AnalysisJobState::Completed,
                scope: AnalysisJobScope::ProjectMix,
                durability: AnalysisJobDurability::Project,
                durable: true,
                result: Some(result.clone()),
                error: None,
                recovered,
                result_source: Some(
                    if recovered {
                        "persisted_record"
                    } else {
                        "worker_output"
                    }
                    .into(),
                ),
                result_verification: recovered.then(|| "not_reverified".into()),
            };
            let value = serde_json::to_value(&status).unwrap();
            let facts = outcome(&api, Ok(&value));
            assert_eq!(
                facts["measurement_revision"], 17,
                "completed nested result must be projected"
            );
            assert_eq!(facts["observed_revision"], 0);
            assert!(facts.get("revision").is_none());
            assert_eq!(facts["range"], value["result"]["range"]);
            assert_eq!(facts["render_scope"], "project_mix");
            assert_eq!(facts["fidelity"]["status"], "full");
            assert_eq!(facts["truncated"], true);
            assert_eq!(facts["full_project_analysis"], false);
            assert_eq!(
                facts["clipping_interval_count"],
                value["result"]["analysis"]["diagnostics"]["clipping"]
                    .as_array()
                    .unwrap()
                    .len()
            );
            assert_eq!(facts["recovered"], recovered);
            assert_eq!(facts["result_source"], value["result_source"]);
            assert_eq!(facts["result_verification"], value["result_verification"]);
            for state in [
                AnalysisJobState::Pending,
                AnalysisJobState::Running,
                AnalysisJobState::Failed,
                AnalysisJobState::Interrupted,
            ] {
                status.status = state;
                // Even a malformed wrapper must not promote an incomplete result.
                let value = serde_json::to_value(&status).unwrap();
                let facts = outcome(&api, Ok(&value));
                for key in [
                    "measurement_revision",
                    "range",
                    "render_scope",
                    "fidelity",
                    "truncated",
                    "clipping_interval_count",
                    "frames",
                ] {
                    assert!(facts.get(key).is_none(), "incomplete jobs must omit {key}");
                }
            }
        }
    }

    #[test]
    fn measurement_render_scope_is_closed_and_preserves_signal_identity() {
        for scope in ["project_mix", "isolated_track", "isolated_clip"] {
            let mut facts = serde_json::Map::new();
            measurement(
                &json!({"render_scope":scope,"analysis":{},"range":{"start_sample":0,"end_sample":48},"revision":1}),
                &mut facts,
            );
            assert_eq!(facts.get("render_scope"), Some(&json!(scope)));
        }
        let mut facts = serde_json::Map::new();
        measurement(&json!({"render_scope":"/private/SECRET"}), &mut facts);
        assert!(!facts.contains_key("render_scope"));
    }

    #[test]
    fn measurements_copy_numeric_results_without_pcm_or_unrelated_fields() {
        let mut facts = serde_json::Map::new();
        measurement(
            &json!({"revision":6,"range":{"start_sample":0,"end_sample":384000},"analysis":{"frames":384000,"sample_rate":48000,"loudness":{"true_peak_dbtp":-11.0,"integrated_lufs":-23.0}},"audio":[0.1,0.2],"path":"SECRET","truncated":false}),
            &mut facts,
        );
        assert_eq!(facts["frames"], 384000);
        assert_eq!(facts["true_peak_dbtp"], -11.0);
        assert_eq!(facts["truncated"], false);
        assert_eq!(facts["fidelity"], Value::Null);
        assert_eq!(facts["clipping_interval_count"], Value::Null);
        assert!(!facts.contains_key("audio"));
        assert!(!facts.contains_key("path"));
    }

    #[test]
    fn measurements_keep_scope_fidelity_clipping_count_and_measurement_revision_only() {
        let mut facts = serde_json::Map::new();
        measurement(
            &json!({
                "revision": 17,
                "range": {"start_sample": 48000, "end_sample": 144000},
                "project_end_sample": 240000,
                "truncated": true,
                "fidelity": {"status":"degraded", "warnings":[{"code":"missing_plugin", "instance_id":"private-id"}]},
                "analysis": {
                    "frames": 96000,
                    "sample_rate": 48000,
                    "diagnostics": {"clipping":[{"start":1,"end":3},{"start":9,"end":10}]},
                    "loudness": {"true_peak_dbtp": -0.1,"integrated_lufs": -12.0}
                },
                "audio": [0.1, 0.2],
                "path": "/private/render.wav"
            }),
            &mut facts,
        );
        assert_eq!(facts["measurement_revision"], 17);
        revisions(
            &json!({"revision":17,"analysis":{"frames":96000}}),
            &mut facts,
        );
        assert!(!facts.contains_key("revision"));
        let mut edit_facts = serde_json::Map::new();
        measurement(
            &json!({"revision":18,"outcome":"committed"}),
            &mut edit_facts,
        );
        revisions(
            &json!({"revision":18,"outcome":"committed"}),
            &mut edit_facts,
        );
        assert!(!edit_facts.contains_key("measurement_revision"));
        assert_eq!(edit_facts["revision"], 18);
        assert_eq!(facts["range"]["start_sample"], 48000);
        assert_eq!(facts["range"]["end_sample"], 144000);
        assert_eq!(facts["project_end_sample"], 240000);
        assert_eq!(facts["truncated"], true);
        assert_eq!(facts["full_project_analysis"], false);
        assert_eq!(facts["fidelity"]["status"], "degraded");
        assert_eq!(facts["clipping_interval_count"], 2);
        let serialized = Value::Object(facts.clone()).to_string();
        assert!(!serialized.contains("private-id"));
        assert!(!serialized.contains("/private"));
        assert!(!serialized.contains("audio"));
    }

    #[test]
    fn job_status_keeps_only_bounded_identity_and_revision_facts() {
        let id = uuid::Uuid::new_v4();
        let mut facts = serde_json::Map::new();
        job_status(
            &json!({
                "job_id": id.to_string(),
                "status": "completed",
                "progress": 1.0,
                "output_revision": 42,
                "output_path": "/private/final.wav",
                "audio": [0.0, 1.0],
                "error": "secret"
            }),
            &mut facts,
        );
        assert_eq!(facts["job_id"], id.to_string());
        assert_eq!(facts["status"], "completed");
        assert_eq!(facts["output_revision"], 42);
        let serialized = Value::Object(facts).to_string();
        assert!(!serialized.contains("/private"));
        assert!(!serialized.contains("secret"));
        assert!(!serialized.contains("audio"));
    }

    #[test]
    fn error_activity_does_not_copy_unstructured_private_text() {
        let error = ToolError::new(
            float_tools::ToolErrorCode::Internal,
            "Export failed for /private/final.wav: bearer secret",
        )
        .with_detail("commit_applied", true)
        .with_detail("after_revision", 17)
        .with_detail("path", "/private/final.wav");
        let mut facts = serde_json::Map::new();
        error_facts(&error, &mut facts);
        assert_eq!(facts["commit_applied"], true);
        assert_eq!(facts["after_revision"], 17);
        let serialized = Value::Object(facts).to_string();
        assert!(!serialized.contains("/private"));
        assert!(!serialized.contains("secret"));
        assert!(!serialized.contains("error_message"));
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
