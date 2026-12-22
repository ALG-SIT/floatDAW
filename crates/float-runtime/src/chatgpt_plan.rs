//! Request and stream contracts for ChatGPT plan usage.

use serde_json::{Value, json};

/// Builds a stateless Responses request with functions grouped in one namespace.
pub fn responses_request(
    model: &str,
    instructions: &str,
    input: Vec<Value>,
    tools: Vec<Value>,
) -> Value {
    let functions: Vec<Value> = tools
        .into_iter()
        .map(|tool| {
            json!({
                "type": "function", "name": tool["name"], "description": tool["description"],
                "parameters": tool["parameters"], "strict": false
            })
        })
        .collect();
    let mut body = json!({"model": model, "instructions": instructions, "input": input, "store": false, "stream": true});
    if !functions.is_empty() {
        body["tools"] = json!([{ "type": "namespace", "name": "float", "description": "Float DAW tools", "tools": functions }]);
    }
    body
}

/// Machine-readable failure codes returned by the direct Responses route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanErrorCode {
    /// The user or workspace is not eligible.
    UserNotEligible,
    /// The plan usage limit was reached.
    UsageLimitExceeded,
    /// Usage could not be checked.
    UsageUnavailable,
    /// The request uses an unsupported capability.
    UnsupportedCapability,
    /// The endpoint is not supported.
    RouteNotSupported,
    /// The subscriber identity is invalid.
    InvalidUser,
    /// The grant does not authorize the operation.
    ScopeNotAuthorized,
    /// The authorization context is invalid.
    InvalidAuthorizationContext,
    /// User or workspace information is unavailable.
    UserUnavailable,
    /// An unrecognized error code.
    Other,
}

impl PlanErrorCode {
    /// Classifies a provider error code without treating diagnostic text as a code.
    pub fn from_code(code: &str) -> Self {
        match code {
            "subscription_sharing_user_not_eligible" => Self::UserNotEligible,
            "subscription_sharing_usage_limit_exceeded" => Self::UsageLimitExceeded,
            "subscription_sharing_usage_unavailable" => Self::UsageUnavailable,
            "subscription_sharing_unsupported_capability" => Self::UnsupportedCapability,
            "subscription_sharing_route_not_supported" => Self::RouteNotSupported,
            "subscription_sharing_invalid_user" => Self::InvalidUser,
            "chatpass_v2_scope_not_authorized" => Self::ScopeNotAuthorized,
            "chatpass_v2_invalid_authorization_context" => Self::InvalidAuthorizationContext,
            "subscription_sharing_user_unavailable" => Self::UserUnavailable,
            _ => Self::Other,
        }
    }

    /// Stable safe message; never returns server-controlled text.
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::UserNotEligible => "subscription_sharing_user_not_eligible",
            Self::UsageLimitExceeded => "subscription_sharing_usage_limit_exceeded",
            Self::UsageUnavailable => "subscription_sharing_usage_unavailable",
            Self::UnsupportedCapability => "subscription_sharing_unsupported_capability",
            Self::RouteNotSupported => "subscription_sharing_route_not_supported",
            Self::InvalidUser => "subscription_sharing_invalid_user",
            Self::ScopeNotAuthorized => "chatpass_v2_scope_not_authorized",
            Self::InvalidAuthorizationContext => "chatpass_v2_invalid_authorization_context",
            Self::UserUnavailable => "subscription_sharing_user_unavailable",
            Self::Other => "ChatGPT plan response failed",
        }
    }
}

/// Tracks the terminal event of a Responses stream without exposing tool calls early.
#[derive(Default)]
pub struct StreamTerminal {
    response: Option<Value>,
    failed: bool,
}

impl StreamTerminal {
    /// Records a terminal event, returning a stable error for unsuccessful streams.
    pub fn observe(&mut self, event: &Value) -> Result<(), String> {
        match event.get("type").and_then(Value::as_str) {
            Some("response.completed") if !self.failed => {
                self.response = event.get("response").cloned();
            }
            Some("response.failed" | "error") => {
                self.failed = true;
                self.response = None;
                let code = event
                    .pointer("/response/error/code")
                    .or_else(|| event.pointer("/error/code"))
                    .or_else(|| event.get("code"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let classified = PlanErrorCode::from_code(code);
                return Err(classified.message().to_owned());
            }
            Some("response.incomplete") => {
                self.failed = true;
                self.response = None;
                return Err("ChatGPT plan response incomplete".to_owned());
            }
            _ => {}
        }
        Ok(())
    }

    /// Returns the completed response; a disconnected stream is an error.
    pub fn finish(self) -> Result<Value, String> {
        self.response
            .ok_or_else(|| "ChatGPT plan stream ended before completion".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_uses_stateless_stream_and_namespaced_functions() {
        let body = responses_request(
            "model",
            "instruction",
            vec![json!({"role":"user","content":"hello"})],
            vec![json!({"name":"edit","description":"Edit","parameters":{"type":"object"}})],
        );
        assert_eq!(body["store"], false);
        assert_eq!(body["stream"], true);
        assert_eq!(body["tools"][0]["type"], "namespace");
        assert_eq!(body["tools"][0]["tools"][0]["type"], "function");
        assert_eq!(body["tools"][0]["tools"][0]["strict"], false);
        for key in [
            "background",
            "conversation",
            "max_tool_calls",
            "moderation",
            "multi_agent",
            "prompt",
            "prompt_cache_retention",
            "safety_identifier",
            "top_logprobs",
            "top_p",
            "truncation",
            "max_output_tokens",
            "temperature",
            "previous_response_id",
            "user",
            "metadata",
        ] {
            assert!(body.get(key).is_none());
        }
    }

    #[test]
    fn stream_requires_successful_terminal_event() {
        assert!(StreamTerminal::default().finish().is_err());
        let mut terminal = StreamTerminal::default();
        terminal
            .observe(&json!({"type":"response.completed","response":{"output":[]}}))
            .unwrap();
        assert_eq!(terminal.finish().unwrap()["output"], json!([]));
        let mut failed = StreamTerminal::default();
        assert_eq!(failed.observe(&json!({"type":"response.failed","response":{"error":{"code":"subscription_sharing_usage_limit_exceeded"}}})).unwrap_err(), "subscription_sharing_usage_limit_exceeded");
        let mut unavailable = StreamTerminal::default();
        assert_eq!(unavailable.observe(&json!({"type":"response.failed","response":{"error":{"code":"subscription_sharing_usage_unavailable"}}})).unwrap_err(), "subscription_sharing_usage_unavailable");
        let mut incomplete = StreamTerminal::default();
        assert!(
            incomplete
                .observe(&json!({"type":"response.incomplete"}))
                .is_err()
        );
    }
}
