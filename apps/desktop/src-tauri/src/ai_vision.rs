//! Provider-specific image blocks for the built-in Partner.

use super::AiProviderKind;
use crate::ai_tools::HarnessMessage;
use base64::Engine;
use serde_json::{Value, json};

/// Exact model IDs backed by the provider documentation in ADR-0134.
/// Provider aliases and arbitrary compatible hosts are not assumed to match.
pub(super) fn documented_model(kind: &AiProviderKind, model: &str) -> bool {
    documented_image_limit(kind, model) != 0
}

pub(super) fn documented_image_limit(kind: &AiProviderKind, model: &str) -> usize {
    let legacy_openai = matches!(model, "gpt-4o" | "gpt-5" | "gpt-5.4" | "gpt-5.5");
    match kind {
        AiProviderKind::OpenAi if legacy_openai => 3,
        AiProviderKind::ChatgptPlan
            if legacy_openai
                || matches!(
                    model,
                    "gpt-6.2-sol"
                        | "gpt-6.2-astra"
                        | "gpt-6-astra"
                        | "gpt-6.1-sol"
                        | "gpt-6.1-terra"
                        | "gpt-6-sol"
                        | "gpt-6-luna"
                        | "gpt-daybreak-blue-latest"
                        | "gpt-daybreak-red-latest"
                ) =>
        {
            1
        }
        AiProviderKind::Gemini
            if matches!(
                model.strip_prefix("models/").unwrap_or(model),
                "gemini-3-flash-preview" | "gemini-3.6-flash"
            ) =>
        {
            3
        }
        _ => 0,
    }
}

pub(super) fn is_openrouter(kind: &AiProviderKind) -> bool {
    matches!(kind, AiProviderKind::OpenAiCompatible(connection)
        if connection.endpoint.trim_end_matches('/') == "https://openrouter.ai/api/v1")
}

pub(super) fn has_image(messages: &[HarnessMessage]) -> bool {
    messages
        .iter()
        .any(|message| matches!(message, HarnessMessage::ToolResult { image: Some(_), .. }))
}

pub(super) const OMITTED: &str = "Image not attached; use the numeric summary.";

pub(super) fn bounded_images(
    messages: &[HarnessMessage],
    limit: usize,
) -> std::borrow::Cow<'_, [HarnessMessage]> {
    let limit = limit.min(3);
    let images = messages
        .iter()
        .filter(|item| matches!(item, HarnessMessage::ToolResult { image: Some(_), .. }))
        .count();
    if images <= limit {
        return std::borrow::Cow::Borrowed(messages);
    }
    let mut remaining = limit;
    let mut bounded = messages.to_vec();
    for item in &mut bounded {
        if let HarnessMessage::ToolResult { content, image, .. } = item
            && image.is_some()
        {
            if remaining == 0 {
                *image = None;
                content.push('\n');
                content.push_str(OMITTED);
            } else {
                remaining -= 1;
            }
        }
    }
    std::borrow::Cow::Owned(bounded)
}

/// Only reconstitute local, allowlisted classifications. Server diagnostics
/// (including an echoed Base64 payload) never leave the adapter on this path.
pub(super) fn safe_error(error: &str) -> String {
    use crate::chatgpt_plan::PlanErrorCode;
    let plan_error = error.strip_prefix("ChatGPT plan HTTP ");
    let http_error = plan_error
        .or_else(|| error.strip_prefix("AI API request failed (HTTP "))
        .or_else(|| error.strip_prefix("HTTP error: status "));
    let status = http_error
        .and_then(|rest| rest.get(..3))
        .and_then(|digits| digits.parse::<u16>().ok())
        .and_then(|code| reqwest::StatusCode::from_u16(code).ok());
    let classification = plan_error.and_then(|rest| rest.split_once(": ")).map_or(
        PlanErrorCode::Other,
        |(_, detail)| {
            PlanErrorCode::from_code(detail.split_whitespace().next().unwrap_or_default())
        },
    );
    if classification != PlanErrorCode::Other {
        return status.map_or_else(
            || classification.message().into(),
            |status| format!("ChatGPT plan HTTP {status}: {}", classification.message()),
        );
    }
    if let Some(status) = status {
        return format!("AI provider request failed (HTTP {status}).");
    }
    let classification = PlanErrorCode::from_code(error);
    if classification != PlanErrorCode::Other {
        return classification.message().to_owned();
    }
    match error {
        "Sign in to ChatGPT first"
        | "ChatGPT plan permission is required"
        | "ChatGPT session expired; sign in again"
        | "ChatGPT token refresh failed"
        | "ChatGPT session changed; retry the request"
        | "ChatGPT session is busy"
        | "ChatGPT client configuration is invalid"
        | "ChatGPT plan response incomplete"
        | "API key is not configured"
        | "The AI provider timed out. Check that the provider is running and reachable."
        | "Could not connect to the AI provider endpoint. Check that the local server is running and that the endpoint is correct." => {
            error.to_owned()
        }
        _ => "The provider could not process the image request.".to_owned(),
    }
}

#[derive(Clone, Copy)]
pub(super) enum Wire {
    Responses,
    ChatCompletions,
    Anthropic,
    Gemini,
    Ollama,
}

impl Wire {
    pub(super) fn block(self, image: &float_tools::VisualImage) -> Value {
        let data = base64::engine::general_purpose::STANDARD.encode(&image.bytes);
        let mime = &image.mime_type;
        match self {
            Self::Responses => {
                json!({"type":"input_image","image_url":format!("data:{mime};base64,{data}")})
            }
            Self::ChatCompletions => {
                json!({"type":"image_url","image_url":{"url":format!("data:{mime};base64,{data}")}})
            }
            Self::Anthropic => {
                json!({"type":"image","source":{"type":"base64","media_type":mime,"data":data}})
            }
            Self::Gemini => json!({"inlineData":{"mimeType":mime,"data":data}}),
            Self::Ollama => json!(data),
        }
    }
}

pub(super) fn ends_tool_group(messages: &[HarnessMessage], index: usize) -> bool {
    !matches!(
        messages.get(index + 1),
        Some(HarnessMessage::ToolResult { .. })
    )
}
