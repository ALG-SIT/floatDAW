//! Append-only record of every AI chat request and its outcome (ADR-0110
//! "会話の記録").
//!
//! Each chat request and each Draft refinement appends one JSON line to
//! `<config_dir>/partner-conversations/<UTC date>.jsonl`: the messages sent,
//! the provider and model, and the reply, route, Draft, artifacts, or error.
//! The record is never pruned, so a conversation can be diagnosed long after
//! the chat panel was closed. Unlike the bounded per-run traces, it keeps the
//! user's text, paths included; it stays on this machine. Credentials are
//! removed before writing: the endpoint keeps only scheme, host and path, and
//! key-, token- and password-like strings anywhere in the record are masked.

use crate::ai_planning::ChatAiResult;
use crate::ai_provider::{AiChatRole, AiProviderKind};
use crate::commands::RefineAiResult;
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Directory inside the app configuration directory.
pub(crate) const LOG_DIR: &str = "partner-conversations";
/// Version of the record layout.
const SCHEMA_VERSION: u32 = 1;
/// A result larger than this is stored without its artifact contents.
const MAX_RESULT_BYTES: usize = 2 * 1024 * 1024;

/// Serializes appends from concurrent requests in this process.
static APPEND: Mutex<()> = Mutex::new(());

/// Where a request came from.
#[derive(Clone, Copy)]
pub(crate) enum Origin {
    /// The desktop chat panel.
    App,
    /// The automation RPC (floatctl, acceptance scripts).
    Automation,
}

/// One request being recorded. Created before routing so that routing
/// failures and cancellations are recorded too.
pub(crate) struct ConversationLog {
    directory: PathBuf,
    record: Value,
    started: Instant,
}

impl ConversationLog {
    /// A `chat_ai` request with the whole conversation sent to the provider.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn chat(
        config_dir: &Path,
        origin: Origin,
        request_id: &str,
        provider: &AiProviderKind,
        endpoint: Option<&str>,
        model: &str,
        messages: &[AiChatRole],
        scope_track_id: Option<&str>,
        scope_clip_id: Option<&str>,
    ) -> Self {
        let now_ms = unix_millis();
        Self {
            directory: config_dir.join(LOG_DIR),
            record: json!({
                "schema_version": SCHEMA_VERSION,
                "app_version": env!("CARGO_PKG_VERSION"),
                "started_at": utc_timestamp(now_ms),
                "started_at_ms": now_ms,
                "origin": match origin {
                    Origin::App => "app",
                    Origin::Automation => "automation",
                },
                "kind": "chat",
                "request_id": request_id,
                "provider": provider,
                "endpoint": endpoint.filter(|endpoint| !endpoint.is_empty()).map(endpoint_without_credentials),
                "model": model,
                "scope_track_id": scope_track_id,
                "scope_clip_id": scope_clip_id,
                "messages": messages,
            }),
            started: Instant::now(),
        }
    }

    /// A `refine_ai_draft` request: the user's feedback on a Partner Draft.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn refine(
        config_dir: &Path,
        origin: Origin,
        request_id: &str,
        provider: &AiProviderKind,
        endpoint: Option<&str>,
        model: &str,
        parent_draft_id: uuid::Uuid,
        routing: &float_core::RefineRouting,
        feedback: &str,
    ) -> Self {
        let mut log = Self::chat(
            config_dir,
            origin,
            request_id,
            provider,
            endpoint,
            model,
            &[AiChatRole {
                role: "user".to_owned(),
                content: feedback.to_owned(),
            }],
            None,
            None,
        );
        log.record["kind"] = json!("refine_draft");
        log.record["parent_draft_id"] = json!(parent_draft_id);
        log.record["routing"] = serde_json::to_value(routing).unwrap_or(Value::Null);
        log
    }

    /// Appends a chat request with its outcome.
    pub(crate) fn finish(self, result: &Result<ChatAiResult, String>) {
        let reply = result.as_ref().ok().map(|result| {
            (
                result.response.text.clone(),
                partner_run_id(result),
                bounded_result(result),
            )
        });
        self.write(reply, result.as_ref().err());
    }

    /// Appends a Draft refinement with its outcome.
    pub(crate) fn finish_refine(self, result: &Result<RefineAiResult, String>) {
        let reply = result.as_ref().ok().map(|result| {
            (
                result.text.clone(),
                Value::Null,
                serde_json::to_value(result).unwrap_or(Value::Null),
            )
        });
        self.write(reply, result.as_ref().err());
    }

    /// A record that cannot be written is dropped silently: diagnostics never
    /// fail a user request.
    fn write(mut self, reply: Option<(String, Value, Value)>, error: Option<&String>) {
        let record = &mut self.record;
        record["elapsed_ms"] = json!(self.started.elapsed().as_millis() as u64);
        if let Some((text, run_id, result)) = reply {
            record["status"] = json!("ok");
            record["reply"] = json!(text);
            record["run_id"] = run_id;
            record["result"] = result;
        } else if let Some(error) = error {
            record["status"] = json!(if error.contains("cancelled") {
                "cancelled"
            } else {
                "error"
            });
            record["error"] = json!(error);
        }
        let _ = append(&self.directory, &self.record);
    }
}

/// The Partner run ID, which names its trace in `partner-traces/`.
fn partner_run_id(result: &ChatAiResult) -> Value {
    result
        .plan_artifacts
        .iter()
        .find(|artifact| artifact.stage == "partner_run")
        .and_then(|artifact| artifact.content.get("run_id").cloned())
        .unwrap_or(Value::Null)
}

fn bounded_result(result: &ChatAiResult) -> Value {
    let Ok(mut value) = serde_json::to_value(result) else {
        return Value::Null;
    };
    if serde_json::to_vec(&value).map_or(0, |bytes| bytes.len()) > MAX_RESULT_BYTES
        && let Some(artifacts) = value
            .get_mut("plan_artifacts")
            .and_then(Value::as_array_mut)
    {
        for artifact in artifacts {
            if artifact.get("stage").and_then(Value::as_str) != Some("partner_run") {
                artifact["content"] = json!({"omitted": "result exceeded the record size"});
            }
        }
    }
    value
}

/// Keeps scheme, host, port and path; drops user info, query and fragment,
/// where custom endpoints may carry a key.
fn endpoint_without_credentials(endpoint: &str) -> String {
    match reqwest::Url::parse(endpoint) {
        Ok(mut url) => {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_query(None);
            url.set_fragment(None);
            url.to_string()
        }
        Err(_) => "[unparsed endpoint]".to_owned(),
    }
}

const MASK: &str = "[redacted]";

fn secret_patterns() -> &'static [(regex::Regex, &'static str)] {
    static PATTERNS: std::sync::OnceLock<Vec<(regex::Regex, &'static str)>> =
        std::sync::OnceLock::new();
    PATTERNS.get_or_init(|| {
        [
            // Provider keys: Google (AIza...), OpenAI/Anthropic style (sk-...).
            (r"AIza[0-9A-Za-z_\-]{30,}", MASK),
            (r"\bsk-[0-9A-Za-z_\-]{16,}", MASK),
            (r"(?i)\bbearer\s+[0-9A-Za-z._~+/\-]{8,}=*", "Bearer [redacted]"),
            // name=value or name: value for credential-like names.
            (
                r#"(?i)\b(api[_-]?key|access[_-]?token|refresh[_-]?token|token|secret|client[_-]?secret|password|passwd|pwd|パスワード)(\s*[:=：]\s*)("[^"]*"|'[^']*'|[^\s&"',;]+)"#,
                "${1}${2}[redacted]",
            ),
        ]
        .into_iter()
        .filter_map(|(pattern, replacement)| {
            regex::Regex::new(pattern).ok().map(|regex| (regex, replacement))
        })
        .collect()
    })
}

/// Masks credential-like strings in every text of the record.
fn redact_secrets(value: &mut Value) {
    match value {
        Value::String(text) => {
            for (pattern, replacement) in secret_patterns() {
                if pattern.is_match(text) {
                    *text = pattern.replace_all(text, *replacement).into_owned();
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(redact_secrets),
        Value::Object(map) => map.values_mut().for_each(redact_secrets),
        _ => {}
    }
}

fn append(directory: &Path, record: &Value) -> std::io::Result<()> {
    let mut record = record.clone();
    redact_secrets(&mut record);
    let record = &record;
    std::fs::create_dir_all(directory)?;
    let started_ms = record["started_at_ms"].as_u64().unwrap_or_else(unix_millis);
    let path = directory.join(format!("{}.jsonl", utc_date(started_ms)));
    let mut line = record.to_string();
    line.push('\n');
    let _guard = APPEND
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?
        .write_all(line.as_bytes())
}

fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn utc_date(ms: u64) -> String {
    let (year, month, day) = civil_from_days((ms / 86_400_000) as i64);
    format!("{year:04}-{month:02}-{day:02}")
}

fn utc_timestamp(ms: u64) -> String {
    let seconds_of_day = (ms / 1000) % 86_400;
    format!(
        "{}T{:02}:{:02}:{:02}.{:03}Z",
        utc_date(ms),
        seconds_of_day / 3600,
        seconds_of_day / 60 % 60,
        seconds_of_day % 60,
        ms % 1000
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn messages() -> Vec<AiChatRole> {
        vec![
            AiChatRole {
                role: "user".into(),
                content: "Kontakt 8でピアノのパートを作って /Users/me/Samples も見て".into(),
            },
            AiChatRole {
                role: "model".into(),
                content: "作りました。".into(),
            },
            AiChatRole {
                role: "user".into(),
                content: "もう少し静かに".into(),
            },
        ]
    }

    fn read_lines(directory: &Path) -> Vec<Value> {
        let mut lines = Vec::new();
        for entry in std::fs::read_dir(directory.join(LOG_DIR)).unwrap() {
            let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
            lines.extend(text.lines().map(|line| serde_json::from_str(line).unwrap()));
        }
        lines
    }

    #[test]
    fn dates_are_utc_calendar_dates() {
        assert_eq!(utc_date(0), "1970-01-01");
        assert_eq!(utc_timestamp(951_782_400_123), "2000-02-29T00:00:00.123Z");
        // 2026-10-12T03:04:05Z
        assert_eq!(utc_timestamp(1_791_774_245_000), "2026-10-12T03:04:05.000Z");
    }

    #[test]
    fn errors_and_cancellations_keep_the_verbatim_conversation() {
        let directory = tempfile::tempdir().unwrap();
        for (request, outcome) in [
            (
                "r1",
                "Request timed out before the provider finished responding.",
            ),
            ("r2", "AI request was cancelled by user"),
        ] {
            ConversationLog::chat(
                directory.path(),
                Origin::App,
                request,
                &AiProviderKind::Gemini,
                Some(""),
                "gemini-3.8-flash",
                &messages(),
                Some("track-1"),
                None,
            )
            .finish(&Err(outcome.to_owned()));
        }
        let lines = read_lines(directory.path());
        assert_eq!(lines.len(), 2, "both requests are appended to one day file");
        assert_eq!(lines[0]["status"], "error");
        assert_eq!(lines[1]["status"], "cancelled");
        assert_eq!(lines[0]["endpoint"], Value::Null);
        assert_eq!(lines[0]["origin"], "app");
        assert_eq!(lines[0]["scope_track_id"], "track-1");
        // The user's text is kept as written, path included, for diagnosis.
        assert_eq!(
            lines[0]["messages"][0]["content"],
            "Kontakt 8でピアノのパートを作って /Users/me/Samples も見て"
        );
        assert_eq!(lines[0]["messages"].as_array().unwrap().len(), 3);
        assert!(lines[0]["elapsed_ms"].is_u64());
    }

    fn result(reply: &str, artifacts: Vec<crate::ai_planning::AiPlanArtifact>) -> ChatAiResult {
        ChatAiResult {
            response: crate::ai_provider::AiResponse {
                text: reply.into(),
                proposed_batch: None,
                telemetry: None,
            },
            draft_id: None,
            base_revision: None,
            route: crate::jev_router::RoutePlan {
                mode: crate::jev_router::ResponseMode::ProposeProjectEdit,
                project_summary: true,
                selection_detail: false,
                timeline_structure: false,
                plugin_catalog: true,
                action_catalog: false,
                command_schema: false,
                plan_required: false,
                audio_analysis: false,
                draft_only: false,
                response_language: "ja".to_owned(),
                plan_kind: crate::jev_router::RoutePlanKind::MidiTrack,
                remember_preference: false,
                requires_new_track: true,
                requires_new_clip: true,
                sample_consideration: false,
                existing_clip_edits_requested: false,
                no_change_guard: crate::jev_router::NoChangeGuard::Unconditional,
                source: crate::jev_router::RouteSource::Fallback,
                reason: "test".to_owned(),
                confidence: None,
            },
            proposal_status: crate::ai_planning::ProposalStatus::NotRequested,
            validation_errors: Vec::new(),
            repairable_plan: None,
            repair_attempts: 0,
            music_validation: None,
            plan_artifacts: artifacts,
            context_bytes: 0,
            schema_bytes: None,
        }
    }

    #[test]
    fn replies_keep_the_route_artifacts_and_partner_run_id() {
        let directory = tempfile::tempdir().unwrap();
        let artifact = |stage: &str, content: Value| crate::ai_planning::AiPlanArtifact {
            stage: stage.into(),
            status: "completed".into(),
            content,
        };
        let begin = |request: &str| {
            ConversationLog::chat(
                directory.path(),
                Origin::App,
                request,
                &AiProviderKind::Gemini,
                None,
                "gemini-3.8-flash",
                &messages(),
                None,
                None,
            )
        };
        begin("small").finish(&Ok(result(
            "Kontakt 8のトラックを作りました。",
            vec![artifact(
                "partner_run",
                json!({"run_id": "1b83c3aa-705f-4d03-96b4-854a53b8a3fa", "tool_calls": 3}),
            )],
        )));
        begin("large").finish(&Ok(result(
            "done",
            vec![
                artifact(
                    "production_session",
                    json!({"blob": "x".repeat(MAX_RESULT_BYTES)}),
                ),
                artifact("partner_run", json!({"run_id": "r2"})),
            ],
        )));
        let lines = read_lines(directory.path());
        assert_eq!(lines[0]["status"], "ok");
        assert_eq!(lines[0]["reply"], "Kontakt 8のトラックを作りました。");
        assert_eq!(lines[0]["run_id"], "1b83c3aa-705f-4d03-96b4-854a53b8a3fa");
        assert_eq!(lines[0]["result"]["route"]["mode"], "propose_project_edit");
        assert_eq!(
            lines[0]["result"]["plan_artifacts"][0]["content"]["tool_calls"],
            3
        );
        // An oversized result keeps the run summary and drops other artifact bodies.
        assert_eq!(lines[1]["run_id"], "r2");
        assert!(lines[1]["result"]["plan_artifacts"][0]["content"]["omitted"].is_string());
        assert_eq!(
            lines[1]["result"]["plan_artifacts"][1]["content"]["run_id"],
            "r2"
        );
    }

    #[test]
    fn draft_refinements_record_the_feedback_and_parent() {
        let directory = tempfile::tempdir().unwrap();
        let parent = uuid::Uuid::from_u128(7);
        ConversationLog::refine(
            directory.path(),
            Origin::App,
            "refine-1",
            &AiProviderKind::LmStudio,
            Some("http://127.0.0.1:1234"),
            "qwen",
            parent,
            &float_core::RefineRouting::Adjust,
            "ベースをもっと控えめに",
        )
        .finish_refine(&Err("AI request was cancelled by user".into()));
        let line = &read_lines(directory.path())[0];
        assert_eq!(line["kind"], "refine_draft");
        assert_eq!(line["parent_draft_id"], json!(parent));
        assert_eq!(line["messages"][0]["content"], "ベースをもっと控えめに");
        assert_eq!(line["status"], "cancelled");
    }

    #[test]
    fn concurrent_requests_append_whole_lines() {
        let directory = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            for thread in 0..8 {
                let path = directory.path();
                scope.spawn(move || {
                    for request in 0..20 {
                        ConversationLog::chat(
                            path,
                            Origin::Automation,
                            &format!("{thread}-{request}"),
                            &AiProviderKind::LmStudio,
                            Some("http://127.0.0.1:1234"),
                            "qwen",
                            &messages(),
                            None,
                            None,
                        )
                        .finish(&Err("failed".into()));
                    }
                });
            }
        });
        assert_eq!(read_lines(directory.path()).len(), 160);
    }

    #[test]
    fn credentials_never_reach_the_record() {
        assert_eq!(
            endpoint_without_credentials(
                "https://user:pw@example.com:8443/v1/chat?key=AIzaSECRET#frag"
            ),
            "https://example.com:8443/v1/chat"
        );
        let mut record = json!({
            "messages": [
                {"role": "user", "content": "鍵は AIzaSyA1234567890abcdefghijklmnopqrstu です。password=hunter2 と api_key: \"abc def\" も使って"},
                {"role": "user", "content": "Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig を送る。sk-ant-api03-0123456789abcdefXYZ も"},
                {"role": "user", "content": "テンポ120、キーはC、トークン数は少なめで /Users/me/song を開いて"}
            ]
        });
        redact_secrets(&mut record);
        let first = record["messages"][0]["content"].as_str().unwrap();
        assert!(!first.contains("AIzaSyA1234567890"), "{first}");
        assert!(first.contains("password=[redacted]"), "{first}");
        assert!(first.contains("api_key: [redacted]"), "{first}");
        assert!(
            !first.contains("hunter2") && !first.contains("abc def"),
            "{first}"
        );
        let second = record["messages"][1]["content"].as_str().unwrap();
        assert!(
            second.contains("Bearer [redacted]") && !second.contains("eyJhbGci"),
            "{second}"
        );
        assert!(!second.contains("sk-ant-api03"), "{second}");
        // Ordinary text, including paths and the word "トークン", is kept.
        assert_eq!(
            record["messages"][2]["content"],
            "テンポ120、キーはC、トークン数は少なめで /Users/me/song を開いて"
        );
    }
}
