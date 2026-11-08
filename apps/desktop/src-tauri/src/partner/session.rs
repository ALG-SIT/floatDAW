//! Production-session bookkeeping for a Partner run.
//!
//! The run's records are buffered and appended once at the end. Appending
//! after every tool call advanced the session revision behind the model's back
//! and made its own session updates stale.

use serde_json::{Value, json};

/// One record produced by this run, timestamped when the event happened.
pub(crate) struct SessionRecord(Value);

impl SessionRecord {
    pub(crate) fn new(
        kind: &str,
        summary: &str,
        project_revision: Option<u64>,
        reference: &str,
        evidence: Option<Value>,
    ) -> Self {
        Self(json!({
            "record_id": uuid::Uuid::new_v4(),
            "kind": kind,
            "summary": summary.chars().take(512).collect::<String>(),
            "revision": project_revision,
            "references": [reference],
            "evidence": evidence,
            "created_at_ms": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as i64
        }))
    }
}

/// Appends the buffered records, the plan, and Skill versions in one update.
/// A stale session revision (the model's own update or an external agent) is
/// refreshed once.
pub(crate) fn append_session_records(
    api: &float_tools::ToolApi,
    session_id: uuid::Uuid,
    expected_revision: u64,
    records: &[SessionRecord],
    plan: Option<Vec<String>>,
    skill_versions: &std::collections::BTreeMap<String, String>,
) -> Result<u64, String> {
    let mut params = json!({
        "session_id": session_id,
        "expected_session_revision": expected_revision,
        "goal": null,
        "constraints": null,
        "plan": plan,
        "skill_versions": skill_versions,
        "append_records": records.iter().map(|record| record.0.clone()).collect::<Vec<_>>()
    });
    match api.agent_call("update_production_session", params.clone()) {
        Ok(result) => {
            return result
                .get("revision")
                .and_then(Value::as_u64)
                .ok_or_else(|| "Production session update omitted its revision".to_owned());
        }
        Err(error) if error.code() == float_tools::ToolErrorCode::StaleDraft => {}
        Err(error) => return Err(error.to_string()),
    }
    let latest = api
        .agent_call("get_production_session", json!({"session_id": session_id}))
        .map_err(|error| error.to_string())?
        .get("revision")
        .and_then(Value::as_u64)
        .ok_or_else(|| "Production session refresh omitted its revision".to_owned())?;
    params["expected_session_revision"] = json!(latest);
    api.agent_call("update_production_session", params)
        .map_err(|error| error.to_string())?
        .get("revision")
        .and_then(Value::as_u64)
        .ok_or_else(|| "Production session update omitted its revision".to_owned())
}

/// Measurement methods whose results are kept as session evidence.
pub(crate) fn is_measurement_method(method: &str) -> bool {
    matches!(
        method,
        "measure_mix"
            | "analyze_audio"
            | "analyze_audio_bulk"
            | "analyze_project"
            | "render_preview"
            | "compare_preview"
            | "render_work_branch"
    )
}

/// Bounded evidence for a measurement record.
pub(crate) fn bounded_record_evidence(method: &str, result: &Value) -> Option<Value> {
    if !is_measurement_method(method) {
        return None;
    }
    let bytes = serde_json::to_vec(result).ok()?;
    if bytes.len() <= 30 * 1024 {
        return Some(result.clone());
    }
    Some(json!({
        "truncated": true,
        "method": method,
        "keys": result.as_object().map(|object| object.keys().take(64).cloned().collect::<Vec<_>>()).unwrap_or_default()
    }))
}
