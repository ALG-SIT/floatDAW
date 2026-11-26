//! Provider-specific image blocks for the built-in Partner.

use super::AiProviderKind;
use crate::ai_tools::HarnessMessage;
use base64::Engine;
use serde_json::{Value, json};

/// Exact model IDs backed by the provider documentation in ADR-0134.
/// Provider aliases and arbitrary compatible hosts are not assumed to match.
pub(super) fn documented_model(kind: &AiProviderKind, model: &str) -> bool {
    match kind {
        AiProviderKind::OpenAi | AiProviderKind::ChatgptPlan => {
            matches!(model, "gpt-4o" | "gpt-5" | "gpt-5.4" | "gpt-5.5")
        }
        AiProviderKind::Anthropic => matches!(model, "claude-sonnet-4-6" | "claude-opus-4-6"),
        AiProviderKind::Gemini => matches!(
            model.strip_prefix("models/").unwrap_or(model),
            "gemini-2.5-flash" | "gemini-3-flash-preview" | "gemini-3.6-flash"
        ),
        _ => false,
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

pub(super) fn without_images(messages: &[HarnessMessage]) -> Vec<HarnessMessage> {
    messages
        .iter()
        .map(|message| match message {
            HarnessMessage::ToolResult {
                call_id,
                name,
                content,
                is_error,
                ..
            } => HarnessMessage::ToolResult {
                call_id: call_id.clone(),
                name: name.clone(),
                content: content.clone(),
                is_error: *is_error,
                image: None,
            },
            _ => message.clone(),
        })
        .collect()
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
