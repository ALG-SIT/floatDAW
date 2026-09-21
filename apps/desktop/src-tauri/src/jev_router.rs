//! Typed AI-partner routing using TypeSafe Jev with a generation-provider fallback.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::ai_provider::{AiChatRole, AiProvider, AiProviderKind};
use crate::secrets::RedactedSecret;

const MIN_ROUTE_CONFIDENCE: f64 = 0.45;
const NOUL_THRESHOLD: f64 = 0.5;
const OFFICIAL_JEV_HOST: &str = "api.typesafe.ai";
const OFFICIAL_JEV_PATH: &str = "/v1/systemone";

/// High-level response behavior selected before expensive context is assembled.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResponseMode {
    /// Answer without project data or editing tools.
    AnswerOnly,
    /// Answer using relevant project state, without proposing a mutation.
    AnswerWithProjectContext,
    /// Offer an editable CommandBus proposal.
    ProposeProjectEdit,
    /// Ask the user for information needed to answer safely.
    AskClarifyingQuestion,
}

/// Minimal context/tool loading plan. Every field maps to an app-owned capability.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct RoutePlan {
    /// Selected response behavior.
    pub mode: ResponseMode,
    /// Include tempo, sample rate, track count and selected IDs.
    pub project_summary: bool,
    /// Include the selected track and clip details.
    pub selection_detail: bool,
    /// Include all tracks and clips.
    pub timeline_structure: bool,
    /// Include the installed built-in plug-in catalog.
    pub plugin_catalog: bool,
    /// Include the action registry.
    pub action_catalog: bool,
    /// Expose the Batch schema/tool to the answer provider.
    pub command_schema: bool,
}

impl RoutePlan {
    /// Conservative no-router fallback: useful answer context, no mutation capability.
    pub fn conservative() -> Self {
        Self {
            mode: ResponseMode::AnswerWithProjectContext,
            project_summary: true,
            selection_detail: true,
            timeline_structure: false,
            plugin_catalog: false,
            action_catalog: false,
            command_schema: false,
        }
    }

    /// Whether the provider may return a project-edit proposal.
    pub fn allows_proposal(&self) -> bool {
        self.mode == ResponseMode::ProposeProjectEdit && self.command_schema
    }

    fn normalize(mut self) -> Self {
        match self.mode {
            ResponseMode::AnswerOnly | ResponseMode::AskClarifyingQuestion => {
                self.project_summary = false;
                self.selection_detail = false;
                self.timeline_structure = false;
                self.plugin_catalog = false;
                self.action_catalog = false;
                self.command_schema = false;
            }
            ResponseMode::AnswerWithProjectContext => {
                self.command_schema = false;
            }
            ResponseMode::ProposeProjectEdit => {
                self.project_summary = true;
                self.selection_detail = true;
                self.action_catalog = true;
                self.command_schema = true;
            }
        }
        self
    }
}

/// Optional Jev configuration resolved from app settings and the secret manager.
pub struct JevConfig<'a> {
    /// System One endpoint.
    pub endpoint: &'a str,
    /// Model identifier.
    pub model: &'a str,
    /// Redacted API credential.
    pub secret: &'a RedactedSecret,
}

/// Routes one prompt with Jev when available, otherwise with the answer provider.
#[allow(clippy::too_many_arguments)]
pub async fn route_prompt(
    prompt: &str,
    has_project: bool,
    has_track_selection: bool,
    has_clip_selection: bool,
    jev: Option<JevConfig<'_>>,
    provider: &dyn AiProvider,
    provider_kind: &AiProviderKind,
    provider_endpoint: &str,
    provider_model: &str,
    provider_secret: Option<&RedactedSecret>,
    timeout: Duration,
) -> RoutePlan {
    if let Some(config) = jev
        && let Ok(plan) = route_with_jev(
            prompt,
            has_project,
            has_track_selection,
            has_clip_selection,
            config,
            timeout.min(Duration::from_secs(8)),
        )
        .await
    {
        return plan.normalize();
    }

    route_with_generation_provider(
        prompt,
        has_project,
        has_track_selection,
        has_clip_selection,
        provider,
        provider_kind,
        provider_endpoint,
        provider_model,
        provider_secret,
        timeout.min(Duration::from_secs(30)),
    )
    .await
    .unwrap_or_else(|_| RoutePlan::conservative())
    .normalize()
}

#[derive(Deserialize)]
struct JevResponse {
    answers: std::collections::HashMap<String, JevAnswer>,
}

#[derive(Deserialize)]
struct JevAnswer {
    choice: Option<ResponseMode>,
    confidence: Option<f64>,
    noul: Option<f64>,
}

async fn route_with_jev(
    prompt: &str,
    has_project: bool,
    has_track_selection: bool,
    has_clip_selection: bool,
    config: JevConfig<'_>,
    timeout: Duration,
) -> Result<RoutePlan, String> {
    validate_jev_endpoint(config.endpoint)?;
    let state = serde_json::json!({
        "user_prompt": prompt,
        "has_project": has_project,
        "has_selected_track": has_track_selection,
        "has_selected_clip": has_clip_selection,
    });
    let questions = serde_json::json!({
        "mode": {
            "type": "choice",
            "instructions": "Which response behavior best satisfies `user_prompt`? Choose editing only when the user asks to change the DAW project, not when they ask how or why.",
            "criteria": {
                "answer_only": "General conversation or a question answerable without current project state.",
                "answer_with_project_context": "A question whose answer depends on the current project, track, clip, arrangement, or available sound tools, but does not request a change.",
                "propose_project_edit": "The user asks to create, modify, remove, arrange, mix, or otherwise change the DAW project.",
                "ask_clarifying_question": "The request cannot be answered or safely proposed without asking for missing intent or scope."
            }
        },
        "project_summary": { "type": "noul", "instructions": "Does answering `user_prompt` require the current project's tempo, sample rate, track count, or selected IDs?" },
        "selection_detail": { "type": "noul", "instructions": "Does answering `user_prompt` require details of the currently selected track or clip?" },
        "timeline_structure": { "type": "noul", "instructions": "Does answering `user_prompt` require the full track and clip arrangement?" },
        "plugin_catalog": { "type": "noul", "instructions": "Does answering `user_prompt` require the available plug-in or instrument catalog?" },
        "action_catalog": { "type": "noul", "instructions": "Does satisfying `user_prompt` require knowing which project-edit actions Float DAW supports?" },
        "command_schema": { "type": "noul", "instructions": "Does `user_prompt` request an actual project edit that should be returned as a validated command proposal?" }
    });
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .build()
        .map_err(|error| format!("Failed to build Jev client: {error}"))?;
    let response = client
        .post(config.endpoint)
        .bearer_auth(config.secret.as_str())
        .json(&serde_json::json!({ "model": config.model, "state": state, "questions": questions }))
        .send()
        .await
        .map_err(|error| format!("Jev routing request failed: {error}"))?;
    if !response.status().is_success() {
        return Err(format!("Jev routing returned HTTP {}", response.status()));
    }
    let response: JevResponse = response
        .json()
        .await
        .map_err(|_| "Jev routing returned an invalid response".to_owned())?;
    plan_from_jev_answers(&response.answers)
}

fn validate_jev_endpoint(endpoint: &str) -> Result<(), String> {
    crate::ai_provider::validate_endpoint(endpoint, true, false, false)?;
    let url = reqwest::Url::parse(endpoint).map_err(|_| "Invalid Jev endpoint".to_owned())?;
    if url.host_str() != Some(OFFICIAL_JEV_HOST)
        || url.port_or_known_default() != Some(443)
        || url.path() != OFFICIAL_JEV_PATH
        || url.query().is_some()
    {
        return Err(
            "Jev credentials may only be sent to the official TypeSafe endpoint".to_owned(),
        );
    }
    Ok(())
}

fn plan_from_jev_answers(
    answers: &std::collections::HashMap<String, JevAnswer>,
) -> Result<RoutePlan, String> {
    let mode = answers.get("mode").ok_or("Jev response omitted mode")?;
    if mode.confidence.unwrap_or(0.0) < MIN_ROUTE_CONFIDENCE {
        return Err("Jev routing confidence was too low".to_owned());
    }
    let enabled = |id: &str| {
        answers
            .get(id)
            .and_then(|answer| answer.noul)
            .unwrap_or(0.0)
            >= NOUL_THRESHOLD
    };
    Ok(RoutePlan {
        mode: mode.choice.ok_or("Jev mode answer was invalid")?,
        project_summary: enabled("project_summary"),
        selection_detail: enabled("selection_detail"),
        timeline_structure: enabled("timeline_structure"),
        plugin_catalog: enabled("plugin_catalog"),
        action_catalog: enabled("action_catalog"),
        command_schema: enabled("command_schema"),
    })
}

#[allow(clippy::too_many_arguments)]
async fn route_with_generation_provider(
    prompt: &str,
    has_project: bool,
    has_track_selection: bool,
    has_clip_selection: bool,
    provider: &dyn AiProvider,
    provider_kind: &AiProviderKind,
    endpoint: &str,
    model: &str,
    secret: Option<&RedactedSecret>,
    timeout: Duration,
) -> Result<RoutePlan, String> {
    let instruction = r#"Return only one compact JSON object. Classify the user's request and select only the context required to answer it. mode must be answer_only, answer_with_project_context, propose_project_edit, or ask_clarifying_question. Boolean fields: project_summary, selection_detail, timeline_structure, plugin_catalog, action_catalog, command_schema. command_schema may be true only for propose_project_edit."#;
    let state = serde_json::json!({
        "prompt": prompt,
        "has_project": has_project,
        "has_selected_track": has_track_selection,
        "has_selected_clip": has_clip_selection,
    });
    let response = provider
        .chat(
            provider_kind,
            endpoint,
            model,
            secret,
            &[AiChatRole {
                role: "user".to_owned(),
                content: state.to_string(),
            }],
            Some(instruction),
            None,
            None,
            timeout,
            false,
        )
        .await?;
    parse_route_json(&response.text)
}

fn parse_route_json(text: &str) -> Result<RoutePlan, String> {
    let trimmed = text.trim();
    let unfenced = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .unwrap_or(trimmed);
    let candidate = unfenced.strip_suffix("```").unwrap_or(unfenced).trim();
    serde_json::from_str(candidate).map_err(|_| "Routing model returned invalid JSON".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proposal_routes_force_required_capabilities() {
        let plan = RoutePlan {
            mode: ResponseMode::ProposeProjectEdit,
            project_summary: false,
            selection_detail: false,
            timeline_structure: false,
            plugin_catalog: false,
            action_catalog: false,
            command_schema: false,
        }
        .normalize();
        assert!(plan.project_summary);
        assert!(plan.selection_detail);
        assert!(plan.action_catalog);
        assert!(plan.command_schema);
        assert!(plan.allows_proposal());
    }

    #[test]
    fn parses_fenced_fallback_json() {
        let plan = parse_route_json(
            "```json\n{\"mode\":\"answer_only\",\"project_summary\":false,\"selection_detail\":false,\"timeline_structure\":false,\"plugin_catalog\":false,\"action_catalog\":false,\"command_schema\":false}\n```",
        )
        .unwrap();
        assert_eq!(plan.mode, ResponseMode::AnswerOnly);
    }

    #[test]
    fn answer_only_routes_never_load_project_or_edit_capabilities() {
        let plan = RoutePlan {
            mode: ResponseMode::AnswerOnly,
            project_summary: true,
            selection_detail: true,
            timeline_structure: true,
            plugin_catalog: true,
            action_catalog: true,
            command_schema: true,
        }
        .normalize();
        assert_eq!(
            plan,
            RoutePlan {
                mode: ResponseMode::AnswerOnly,
                project_summary: false,
                selection_detail: false,
                timeline_structure: false,
                plugin_catalog: false,
                action_catalog: false,
                command_schema: false,
            }
        );
    }

    #[test]
    fn jev_credentials_are_restricted_to_the_official_endpoint() {
        assert!(validate_jev_endpoint("https://api.typesafe.ai/v1/systemone").is_ok());
        assert!(validate_jev_endpoint("https://example.com/v1/systemone").is_err());
        assert!(validate_jev_endpoint("https://api.typesafe.ai.evil.test/v1/systemone").is_err());
        assert!(validate_jev_endpoint("https://api.typesafe.ai/v1/systemone?redirect=1").is_err());
    }
}
