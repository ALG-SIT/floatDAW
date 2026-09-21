//! AI Provider Boundary with configurable endpoints, redirection prevention, loopback policies,
//! secure credential containment, strict schema tool calling, and replaceable Trait interface.

use crate::secrets::RedactedSecret;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

/// A pinned, boxed future for async dyn operations.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Receives only user-visible natural-language deltas. Tool arguments never cross this boundary.
pub type TextDeltaCallback = Arc<dyn Fn(String) + Send + Sync>;

/// Kinds of supported AI providers.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AiProviderKind {
    /// Ollama local provider.
    Ollama,
    /// LM Studio local provider.
    LmStudio,
    /// Gemini cloud provider.
    Gemini,
}

/// Model identification details.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AiModelInfo {
    /// Unique model identifier.
    pub id: String,
    /// User-friendly model name.
    pub name: String,
}

/// Single turn of chat message.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AiChatRole {
    /// Role of the message sender, e.g. "user" or "model".
    pub role: String,
    /// Text content of the message.
    pub content: String,
}

/// Processed response from the AI provider.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AiResponse {
    /// Conversational explanatory text.
    pub text: String,
    /// Deserialized command batch, if proposed via tool call.
    pub proposed_batch: Option<serde_json::Value>,
}

/// Trait representing a replaceable and testable AI Provider boundary.
pub trait AiProvider: Send + Sync {
    /// Lists available models for this provider.
    fn list_models<'a>(
        &'a self,
        kind: &'a AiProviderKind,
        endpoint: &'a str,
        secret: Option<&'a RedactedSecret>,
        timeout: Duration,
        allow_loopback_http_for_https: bool,
    ) -> BoxFuture<'a, Result<Vec<AiModelInfo>, String>>;

    /// Sends a chat request to this provider.
    #[allow(clippy::too_many_arguments)]
    fn chat<'a>(
        &'a self,
        kind: &'a AiProviderKind,
        endpoint: &'a str,
        model: &'a str,
        secret: Option<&'a RedactedSecret>,
        messages: &'a [AiChatRole],
        system_instruction: Option<&'a str>,
        schema: Option<serde_json::Value>,
        on_text_delta: Option<TextDeltaCallback>,
        timeout: Duration,
        allow_loopback_http_for_https: bool,
    ) -> BoxFuture<'a, Result<AiResponse, String>>;
}

/// Helper to validate local and cloud endpoints.
pub fn validate_endpoint(
    endpoint: &str,
    require_https: bool,
    allow_loopback_http_for_https: bool,
    require_loopback: bool,
) -> Result<(), String> {
    let url = reqwest::Url::parse(endpoint).map_err(|e| format!("Invalid URL: {}", e))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err("Only HTTP and HTTPS endpoints are allowed".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("URL userinfo credentials are not allowed".to_string());
    }
    if url.fragment().is_some() {
        return Err("URL fragments are not allowed".to_string());
    }

    let is_loopback = if let Some(host) = url.host_str() {
        let clean_host = host.trim_start_matches('[').trim_end_matches(']');
        if clean_host == "localhost" {
            true
        } else if let Ok(ip) = clean_host.parse::<std::net::IpAddr>() {
            match ip {
                std::net::IpAddr::V4(ipv4) => ipv4.is_loopback(),
                std::net::IpAddr::V6(ipv6) => ipv6.is_loopback(),
            }
        } else {
            false
        }
    } else {
        false
    };

    if require_loopback && !is_loopback {
        return Err(
            "This provider requires a local loopback endpoint (127.0.0.0/8, ::1, or localhost)"
                .to_string(),
        );
    }

    if require_https && url.scheme() != "https" && !(allow_loopback_http_for_https && is_loopback) {
        return Err("HTTPS is required for this provider".to_string());
    }
    if url.scheme() == "http" && !is_loopback {
        return Err(
            "Plain HTTP is only allowed for loopback hosts (127.0.0.1, localhost)".to_string(),
        );
    }
    Ok(())
}

fn build_client(timeout: Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("Failed to build HTTP client: {}", e))
}

fn join_openai_path(base: &str, path: &str) -> Result<String, String> {
    let mut url = reqwest::Url::parse(base).map_err(|e| format!("Invalid URL: {}", e))?;
    let path_normalized = path.trim_start_matches('/');
    let new_path = if url.path() == "/" || url.path().is_empty() {
        format!("/v1/{}", path_normalized)
    } else {
        format!("{}/{}", url.path().trim_end_matches('/'), path_normalized)
    };
    url.set_path(&new_path);
    Ok(url.to_string())
}

/// Helper to sanitize error messages so credentials don't leak.
pub fn sanitize_error(err_msg: &str, secret: Option<&RedactedSecret>) -> String {
    if let Some(sec) = secret {
        let secret_str = sec.as_str();
        if !secret_str.is_empty() {
            return err_msg.replace(secret_str, "[REDACTED]");
        }
    }
    err_msg.to_string()
}

/// Default AI request timeout, in seconds.
///
/// The `propose_commands` tool schema is the full `Batch` command language and
/// costs roughly 15k prompt tokens on its own, so a locally hosted model spends
/// most of the budget on prefill before emitting a single token. The previous
/// 30s default expired mid-generation for ordinary requests against LM Studio.
pub const DEFAULT_AI_TIMEOUT_SECONDS: u32 = 180;

/// Maximum number of characters of a provider-supplied error message forwarded to the UI.
const MAX_PROVIDER_ERROR_CHARS: usize = 300;

/// Converts a transport-level failure into an actionable, secret-free message.
///
/// `reqwest`'s own `Display` text for a timed-out or refused request is just
/// `error sending request for url (...)`, which tells the user nothing and
/// cannot be classified by the UI. Local providers such as LM Studio routinely
/// need more than the default timeout, so the timeout case must be explicit.
fn describe_transport_error(err: &reqwest::Error, secret: Option<&RedactedSecret>) -> String {
    let msg = if err.is_timeout() {
        "Request timed out before the provider finished responding. Local models often need a longer AI timeout; increase it in Settings.".to_string()
    } else if err.is_connect() {
        "Could not connect to the AI provider endpoint. Check that the local server is running and that the endpoint is correct.".to_string()
    } else if err.is_decode() {
        "The provider returned a response body that could not be decoded.".to_string()
    } else {
        format!("Request failed: {}", err)
    };
    sanitize_error(&msg, secret)
}

/// Builds a diagnosable message for a non-success HTTP response.
///
/// Only the provider's own structured `error.message` field is forwarded, never
/// the raw response body, so opaque upstream text cannot reach the UI or logs.
async fn describe_http_error(resp: reqwest::Response, secret: Option<&RedactedSecret>) -> String {
    let status = resp.status();
    let detail = resp
        .json::<serde_json::Value>()
        .await
        .ok()
        .and_then(|body| {
            body.get("error")
                .and_then(|err| err.get("message").or(Some(err)))
                .and_then(|msg| msg.as_str().map(str::to_string))
        })
        .map(|detail| detail.trim().to_string())
        .filter(|detail| !detail.is_empty());

    match detail {
        Some(mut detail) => {
            if detail.chars().count() > MAX_PROVIDER_ERROR_CHARS {
                detail = detail
                    .chars()
                    .take(MAX_PROVIDER_ERROR_CHARS)
                    .collect::<String>();
                detail.push('\u{2026}');
            }
            sanitize_error(
                &format!("HTTP error: status {} - {}", status, detail),
                secret,
            )
        }
        None => format!("HTTP error: status {}", status),
    }
}

/// Production implementation of the AiProvider trait.
pub struct RealAiProvider;

impl AiProvider for RealAiProvider {
    fn list_models<'a>(
        &'a self,
        kind: &'a AiProviderKind,
        endpoint: &'a str,
        secret: Option<&'a RedactedSecret>,
        timeout: Duration,
        allow_loopback_http_for_https: bool,
    ) -> BoxFuture<'a, Result<Vec<AiModelInfo>, String>> {
        Box::pin(async move {
            let client = build_client(timeout)?;
            match kind {
                AiProviderKind::Ollama | AiProviderKind::LmStudio => {
                    validate_endpoint(endpoint, false, allow_loopback_http_for_https, true)?;
                    let url = join_openai_path(endpoint, "models")?;
                    let mut req = client.get(&url);
                    if let Some(sec) = secret.filter(|s| !s.as_str().is_empty()) {
                        req = req.bearer_auth(sec.as_str());
                    }
                    let resp = req
                        .send()
                        .await
                        .map_err(|e| describe_transport_error(&e, secret))?;
                    if !resp.status().is_success() {
                        return Err(describe_http_error(resp, secret).await);
                    }

                    #[derive(Deserialize)]
                    struct OpenAiModelsResponse {
                        data: Vec<OpenAiModelItem>,
                    }
                    #[derive(Deserialize)]
                    struct OpenAiModelItem {
                        id: String,
                    }

                    let body: OpenAiModelsResponse = resp
                        .json()
                        .await
                        .map_err(|e| describe_transport_error(&e, secret))?;
                    Ok(body
                        .data
                        .into_iter()
                        .filter(|model| is_generation_model_candidate(&model.id))
                        .map(|m| AiModelInfo {
                            name: m.id.clone(),
                            id: m.id,
                        })
                        .collect())
                }
                AiProviderKind::Gemini => {
                    let base_url = if endpoint.trim().is_empty() {
                        "https://generativelanguage.googleapis.com"
                    } else {
                        endpoint
                    };
                    validate_endpoint(base_url, true, allow_loopback_http_for_https, false)?;

                    let url = format!("{}/v1beta/models", base_url.trim_end_matches('/'));
                    let mut req = client.get(&url);
                    if let Some(sec) = secret.filter(|s| !s.as_str().is_empty()) {
                        req = req.header("x-goog-api-key", sec.as_str());
                    }

                    let resp = req
                        .send()
                        .await
                        .map_err(|e| describe_transport_error(&e, secret))?;
                    if !resp.status().is_success() {
                        return Err(describe_http_error(resp, secret).await);
                    }

                    #[derive(Deserialize)]
                    struct GeminiModelsResponse {
                        models: Vec<GeminiModelItem>,
                    }
                    #[derive(Deserialize)]
                    struct GeminiModelItem {
                        name: String,
                        #[serde(rename = "displayName")]
                        display_name: Option<String>,
                    }

                    let body: GeminiModelsResponse = resp
                        .json()
                        .await
                        .map_err(|e| describe_transport_error(&e, secret))?;
                    Ok(body
                        .models
                        .into_iter()
                        .filter(|model| is_generation_model_candidate(&model.name))
                        .map(|m| {
                            let short_id = m
                                .name
                                .strip_prefix("models/")
                                .unwrap_or(&m.name)
                                .to_string();
                            AiModelInfo {
                                id: short_id,
                                name: m.display_name.unwrap_or(m.name),
                            }
                        })
                        .collect())
                }
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn chat<'a>(
        &'a self,
        kind: &'a AiProviderKind,
        endpoint: &'a str,
        model: &'a str,
        secret: Option<&'a RedactedSecret>,
        messages: &'a [AiChatRole],
        system_instruction: Option<&'a str>,
        schema: Option<serde_json::Value>,
        on_text_delta: Option<TextDeltaCallback>,
        timeout: Duration,
        allow_loopback_http_for_https: bool,
    ) -> BoxFuture<'a, Result<AiResponse, String>> {
        Box::pin(async move {
            let client = build_client(timeout)?;
            match kind {
                AiProviderKind::Ollama | AiProviderKind::LmStudio => {
                    validate_endpoint(endpoint, false, allow_loopback_http_for_https, true)?;
                    let url = join_openai_path(endpoint, "chat/completions")?;

                    #[derive(Serialize)]
                    struct OpenAiChatRequest {
                        model: String,
                        messages: Vec<OpenAiChatMessage>,
                        #[serde(skip_serializing_if = "Option::is_none")]
                        tools: Option<Vec<OpenAiTool>>,
                        #[serde(skip_serializing_if = "Option::is_none")]
                        tool_choice: Option<serde_json::Value>,
                        stream: bool,
                    }
                    #[derive(Serialize)]
                    struct OpenAiChatMessage {
                        role: String,
                        content: String,
                    }
                    #[derive(Serialize)]
                    struct OpenAiTool {
                        #[serde(rename = "type")]
                        r#type: String,
                        function: OpenAiFunction,
                    }
                    #[derive(Serialize)]
                    struct OpenAiFunction {
                        name: String,
                        description: String,
                        parameters: serde_json::Value,
                    }

                    let mut req_messages = Vec::new();
                    if let Some(sys) = system_instruction {
                        req_messages.push(OpenAiChatMessage {
                            role: "system".to_string(),
                            content: sys.to_string(),
                        });
                    }
                    for msg in messages {
                        let role = if msg.role == "model" {
                            "assistant"
                        } else {
                            "user"
                        };
                        req_messages.push(OpenAiChatMessage {
                            role: role.to_string(),
                            content: msg.content.clone(),
                        });
                    }

                    let (tools, tool_choice) = if let Some(sch) = schema {
                        let tool = OpenAiTool {
                            r#type: "function".to_string(),
                            function: OpenAiFunction {
                                name: "propose_commands".to_string(),
                                description: "Proposes a batch of editing commands to modify the DAW timeline/project.".to_string(),
                                parameters: sch,
                            },
                        };
                        // LM Studio's OpenAI-compatible endpoint currently accepts only
                        // the string values none/auto/required for tool_choice, while
                        // Ollama accepts the named OpenAI function selector.
                        let choice = if *kind == AiProviderKind::LmStudio {
                            serde_json::json!("required")
                        } else {
                            serde_json::json!({
                                "type": "function",
                                "function": { "name": "propose_commands" }
                            })
                        };
                        (Some(vec![tool]), Some(choice))
                    } else {
                        (None, None)
                    };

                    let req_body = OpenAiChatRequest {
                        model: model.to_string(),
                        messages: req_messages,
                        tools,
                        tool_choice,
                        stream: on_text_delta.is_some(),
                    };

                    let mut req = client.post(&url);
                    if let Some(sec) = secret.filter(|s| !s.as_str().is_empty()) {
                        req = req.bearer_auth(sec.as_str());
                    }

                    let resp = req
                        .json(&req_body)
                        .send()
                        .await
                        .map_err(|e| describe_transport_error(&e, secret))?;
                    if !resp.status().is_success() {
                        return Err(describe_http_error(resp, secret).await);
                    }

                    #[derive(Deserialize)]
                    struct OpenAiChatResponse {
                        choices: Vec<OpenAiChoice>,
                    }
                    #[derive(Deserialize)]
                    struct OpenAiChoice {
                        delta: OpenAiMessageResponse,
                    }
                    #[derive(Deserialize)]
                    struct OpenAiNonStreamResponse {
                        choices: Vec<OpenAiNonStreamChoice>,
                    }
                    #[derive(Deserialize)]
                    struct OpenAiNonStreamChoice {
                        message: OpenAiMessageResponse,
                    }
                    #[derive(Deserialize)]
                    struct OpenAiMessageResponse {
                        content: Option<String>,
                        tool_calls: Option<Vec<OpenAiToolCall>>,
                    }
                    #[derive(Deserialize)]
                    #[allow(dead_code)]
                    struct OpenAiToolCall {
                        index: Option<u64>,
                        #[serde(rename = "type")]
                        r#type: Option<String>,
                        function: OpenAiFunctionCall,
                    }
                    #[derive(Deserialize)]
                    struct OpenAiFunctionCall {
                        name: Option<String>,
                        arguments: Option<String>,
                    }

                    if on_text_delta.is_none() {
                        let body: OpenAiNonStreamResponse = resp
                            .json()
                            .await
                            .map_err(|e| describe_transport_error(&e, secret))?;
                        let message = &body
                            .choices
                            .first()
                            .ok_or("No completion choices returned")?
                            .message;
                        let text = message.content.clone().unwrap_or_default();
                        let proposed_batch = if let Some(call) =
                            message.tool_calls.as_ref().and_then(|calls| calls.first())
                        {
                            if message
                                .tool_calls
                                .as_ref()
                                .is_some_and(|calls| calls.len() > 1)
                            {
                                return Err("Multiple tool calls are not allowed".to_string());
                            }
                            let name = call.function.name.as_deref().unwrap_or_default();
                            if name != "propose_commands" {
                                return Err(format!("Unsupported tool name: {name}"));
                            }
                            let arguments = call.function.arguments.as_deref().unwrap_or_default();
                            Some(serde_json::from_str(arguments).map_err(|e| {
                                format!("Invalid arguments for propose_commands: {e}")
                            })?)
                        } else {
                            None
                        };
                        return Ok(AiResponse {
                            text,
                            proposed_batch,
                        });
                    }

                    let mut response = resp;
                    let mut pending = Vec::<u8>::new();
                    let mut text = String::new();
                    let mut tool_name = String::new();
                    let mut tool_arguments = String::new();
                    let mut tool_index: Option<u64> = None;
                    while let Some(chunk) = response
                        .chunk()
                        .await
                        .map_err(|e| describe_transport_error(&e, secret))?
                    {
                        pending.extend_from_slice(&chunk);
                        while let Some((end, separator_len)) = pending
                            .windows(2)
                            .position(|window| window == b"\n\n")
                            .map(|end| (end, 2))
                            .or_else(|| {
                                pending
                                    .windows(4)
                                    .position(|window| window == b"\r\n\r\n")
                                    .map(|end| (end, 4))
                            })
                        {
                            let event = pending.drain(..end + separator_len).collect::<Vec<_>>();
                            let event = String::from_utf8(event).map_err(|_| {
                                "Provider returned invalid UTF-8 in its event stream".to_string()
                            })?;
                            for data in event.lines().filter_map(|line| line.strip_prefix("data:"))
                            {
                                let data = data.trim();
                                if data.is_empty() || data == "[DONE]" {
                                    continue;
                                }
                                let body: OpenAiChatResponse = serde_json::from_str(data)
                                    .map_err(|e| format!("Invalid streaming response: {e}"))?;
                                for choice in body.choices {
                                    if let Some(delta) =
                                        choice.delta.content.filter(|value| !value.is_empty())
                                    {
                                        text.push_str(&delta);
                                        if let Some(callback) = &on_text_delta {
                                            callback(delta);
                                        }
                                    }
                                    for call in choice.delta.tool_calls.unwrap_or_default() {
                                        let index = call.index.unwrap_or(0);
                                        if tool_index.is_some_and(|current| current != index) {
                                            return Err(
                                                "Multiple tool calls are not allowed".to_string()
                                            );
                                        }
                                        tool_index = Some(index);
                                        if let Some(name) = call.function.name {
                                            tool_name.push_str(&name);
                                        }
                                        if let Some(arguments) = call.function.arguments {
                                            tool_arguments.push_str(&arguments);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let proposed_batch = if tool_index.is_some() {
                        if tool_name != "propose_commands" {
                            return Err(format!("Unsupported tool name: {tool_name}"));
                        }
                        Some(
                            serde_json::from_str::<serde_json::Value>(&tool_arguments).map_err(
                                |e| format!("Invalid arguments for propose_commands: {e}"),
                            )?,
                        )
                    } else {
                        None
                    };

                    Ok(AiResponse {
                        text,
                        proposed_batch,
                    })
                }
                AiProviderKind::Gemini => {
                    let base_url = if endpoint.trim().is_empty() {
                        "https://generativelanguage.googleapis.com"
                    } else {
                        endpoint
                    };
                    validate_endpoint(base_url, true, allow_loopback_http_for_https, false)?;

                    let model_prefix = if model.starts_with("models/") {
                        model.to_string()
                    } else {
                        format!("models/{}", model)
                    };
                    let operation = if on_text_delta.is_some() {
                        "streamGenerateContent?alt=sse"
                    } else {
                        "generateContent"
                    };
                    let url = format!(
                        "{}/v1beta/{}:{}",
                        base_url.trim_end_matches('/'),
                        model_prefix,
                        operation
                    );

                    #[derive(Serialize)]
                    struct GeminiRequest {
                        contents: Vec<GeminiContent>,
                        #[serde(
                            skip_serializing_if = "Option::is_none",
                            rename = "systemInstruction"
                        )]
                        system_instruction: Option<GeminiSystemInstruction>,
                        #[serde(skip_serializing_if = "Option::is_none")]
                        tools: Option<Vec<GeminiTool>>,
                        #[serde(skip_serializing_if = "Option::is_none", rename = "toolConfig")]
                        tool_config: Option<GeminiToolConfig>,
                    }
                    #[derive(Serialize)]
                    struct GeminiContent {
                        role: String,
                        parts: Vec<GeminiPart>,
                    }
                    #[derive(Serialize)]
                    #[serde(untagged)]
                    enum GeminiPart {
                        Text { text: String },
                    }
                    #[derive(Serialize)]
                    struct GeminiSystemInstruction {
                        parts: Vec<GeminiPart>,
                    }
                    #[derive(Serialize)]
                    struct GeminiTool {
                        #[serde(rename = "functionDeclarations")]
                        function_declarations: Vec<GeminiFunctionDecl>,
                    }
                    #[derive(Serialize)]
                    struct GeminiFunctionDecl {
                        name: String,
                        description: String,
                        #[serde(rename = "parametersJsonSchema")]
                        parameters_json_schema: serde_json::Value,
                    }
                    #[derive(Serialize)]
                    struct GeminiToolConfig {
                        #[serde(rename = "functionCallingConfig")]
                        function_calling_config: GeminiFunctionCallingConfig,
                    }
                    #[derive(Serialize)]
                    struct GeminiFunctionCallingConfig {
                        mode: String,
                        #[serde(rename = "allowedFunctionNames")]
                        allowed_function_names: Vec<String>,
                    }
                    #[derive(Deserialize)]
                    struct GeminiResponse {
                        candidates: Vec<GeminiCandidate>,
                    }
                    #[derive(Deserialize)]
                    struct GeminiCandidate {
                        content: GeminiCandidateContent,
                    }
                    #[derive(Deserialize)]
                    struct GeminiCandidateContent {
                        parts: Vec<GeminiCandidatePart>,
                    }
                    #[derive(Deserialize)]
                    #[serde(untagged)]
                    enum GeminiCandidatePart {
                        Text {
                            text: String,
                        },
                        FunctionCall {
                            #[serde(rename = "functionCall")]
                            function_call: GeminiFunctionCallResponse,
                        },
                    }
                    #[derive(Deserialize)]
                    struct GeminiFunctionCallResponse {
                        name: String,
                        args: serde_json::Value,
                    }

                    let mut req_contents = Vec::new();
                    for msg in messages {
                        let role = if msg.role == "model" { "model" } else { "user" };
                        req_contents.push(GeminiContent {
                            role: role.to_string(),
                            parts: vec![GeminiPart::Text {
                                text: msg.content.clone(),
                            }],
                        });
                    }

                    let sys_instr = system_instruction.map(|sys| GeminiSystemInstruction {
                        parts: vec![GeminiPart::Text {
                            text: sys.to_string(),
                        }],
                    });

                    let (tools, tool_config) = if let Some(sch) = schema {
                        let tool = GeminiTool {
                            function_declarations: vec![GeminiFunctionDecl {
                                name: "propose_commands".to_string(),
                                description: "Proposes a batch of editing commands to modify the DAW timeline/project.".to_string(),
                                parameters_json_schema: sch,
                            }],
                        };
                        let cfg = GeminiToolConfig {
                            function_calling_config: GeminiFunctionCallingConfig {
                                mode: "ANY".to_string(),
                                allowed_function_names: vec!["propose_commands".to_string()],
                            },
                        };
                        (Some(vec![tool]), Some(cfg))
                    } else {
                        (None, None)
                    };

                    let req_body = GeminiRequest {
                        contents: req_contents,
                        system_instruction: sys_instr,
                        tools,
                        tool_config,
                    };

                    let mut req = client.post(&url);
                    if let Some(sec) = secret.filter(|s| !s.as_str().is_empty()) {
                        req = req.header("x-goog-api-key", sec.as_str());
                    }

                    let resp = req
                        .json(&req_body)
                        .send()
                        .await
                        .map_err(|e| describe_transport_error(&e, secret))?;
                    if !resp.status().is_success() {
                        return Err(describe_http_error(resp, secret).await);
                    }

                    let mut text = String::new();
                    let mut proposed_batch = None;
                    let mut function_calls_count = 0;

                    let mut consume = |body: GeminiResponse| -> Result<(), String> {
                        for candidate in body.candidates {
                            for part in candidate.content.parts {
                                match part {
                                    GeminiCandidatePart::Text { text: delta } => {
                                        text.push_str(&delta);
                                        if let Some(callback) = &on_text_delta {
                                            callback(delta);
                                        }
                                    }
                                    GeminiCandidatePart::FunctionCall { function_call } => {
                                        function_calls_count += 1;
                                        if function_calls_count > 1 {
                                            return Err(
                                                "Multiple tool calls are not allowed".to_string()
                                            );
                                        }
                                        if function_call.name != "propose_commands" {
                                            return Err(format!(
                                                "Unsupported tool name: {}",
                                                function_call.name
                                            ));
                                        }
                                        proposed_batch = Some(function_call.args);
                                    }
                                }
                            }
                        }
                        Ok(())
                    };

                    if on_text_delta.is_none() {
                        let body: GeminiResponse = resp
                            .json()
                            .await
                            .map_err(|e| describe_transport_error(&e, secret))?;
                        consume(body)?;
                    } else {
                        let mut response = resp;
                        let mut pending = Vec::<u8>::new();
                        while let Some(chunk) = response
                            .chunk()
                            .await
                            .map_err(|e| describe_transport_error(&e, secret))?
                        {
                            pending.extend_from_slice(&chunk);
                            while let Some((end, separator_len)) = pending
                                .windows(2)
                                .position(|window| window == b"\n\n")
                                .map(|end| (end, 2))
                                .or_else(|| {
                                    pending
                                        .windows(4)
                                        .position(|window| window == b"\r\n\r\n")
                                        .map(|end| (end, 4))
                                })
                            {
                                let event =
                                    pending.drain(..end + separator_len).collect::<Vec<_>>();
                                let event = String::from_utf8(event).map_err(|_| {
                                    "Gemini returned invalid UTF-8 in its event stream".to_string()
                                })?;
                                for data in
                                    event.lines().filter_map(|line| line.strip_prefix("data:"))
                                {
                                    let data = data.trim();
                                    if data.is_empty() || data == "[DONE]" {
                                        continue;
                                    }
                                    let body: GeminiResponse =
                                        serde_json::from_str(data).map_err(|error| {
                                            format!("Invalid Gemini streaming response: {error}")
                                        })?;
                                    consume(body)?;
                                }
                            }
                        }
                    }

                    Ok(AiResponse {
                        text,
                        proposed_batch,
                    })
                }
            }
        })
    }
}

/// Keeps common embedding and reranking model identifiers out of chat model pickers.
///
/// OpenAI-compatible local model endpoints do not expose a consistent capability
/// field, so this conservative identifier filter covers common non-generative names.
fn is_generation_model_candidate(identifier: &str) -> bool {
    let identifier = identifier.to_ascii_lowercase();
    ![
        "embed",
        "embedding",
        "nomic-embed",
        "bge-",
        "e5-",
        "gte-",
        "rerank",
        "cross-encoder",
    ]
    .iter()
    .any(|marker| identifier.contains(marker))
}

/// A registry to track active AI requests and support cooperative cancellation using CancellationToken.
#[derive(Clone, Default)]
pub struct AiRequestRegistry {
    requests: std::sync::Arc<
        std::sync::Mutex<
            std::collections::HashMap<String, (u64, tokio_util::sync::CancellationToken)>,
        >,
    >,
    next_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl AiRequestRegistry {
    /// Creates a new, empty AI request registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a new request with a client-supplied ID, returning a cancellation token.
    pub fn register(&self, request_id: String) -> (u64, tokio_util::sync::CancellationToken) {
        let generation = self
            .next_generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let token = tokio_util::sync::CancellationToken::new();
        let old = self
            .requests
            .lock()
            .unwrap()
            .insert(request_id, (generation, token.clone()));
        if let Some((_, old_token)) = old {
            old_token.cancel();
        }
        (generation, token)
    }

    /// Unregisters an active request only when its generation still owns the ID.
    pub fn unregister(&self, request_id: &str, generation: u64) {
        let mut requests = self.requests.lock().unwrap();
        if requests
            .get(request_id)
            .is_some_and(|(active_generation, _)| *active_generation == generation)
        {
            requests.remove(request_id);
        }
    }

    /// Triggers cancellation on the request token associated with the given ID.
    pub fn cancel(&self, request_id: &str) {
        if let Some((_, token)) = self.requests.lock().unwrap().remove(request_id) {
            token.cancel();
        }
    }

    /// Cancels all active requests.
    pub fn cancel_all(&self) {
        let mut reqs = self.requests.lock().unwrap();
        for (_, (_, token)) in reqs.drain() {
            token.cancel();
        }
    }
}
