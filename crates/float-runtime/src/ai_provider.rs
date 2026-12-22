//! AI Provider Boundary with configurable local endpoints, a fixed official Gemini endpoint,
//! redirection prevention, loopback policies, secure credential containment, strict schema
//! tool calling, and replaceable Trait interface.

use crate::secrets::RedactedSecret;
use serde::{Deserialize, Serialize};
use serde_json::json;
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
    /// Official OpenAI API.
    OpenAi,
    /// Official Anthropic API.
    Anthropic,
    /// Named OpenAI-compatible connection.
    OpenAiCompatible(CompatibleConnection),
    /// Named Anthropic-compatible connection.
    AnthropicCompatible(CompatibleConnection),
    /// Ollama local provider.
    Ollama,
    /// LM Studio local provider.
    LmStudio,
    /// Gemini cloud provider.
    Gemini,
    /// ChatGPT subscription-backed Responses provider.
    ChatgptPlan,
}

/// Identity and base URL of a compatible connection. Credentials are bound to both.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompatibleConnection {
    /// User-defined connection identity.
    pub id: uuid::Uuid,
    /// Base URL including an optional path prefix.
    pub endpoint: String,
}

#[path = "ai_http_api.rs"]
mod api;
#[path = "ai_vision.rs"]
mod vision;

/// Model identification details.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AiModelInfo {
    /// Unique model identifier.
    pub id: String,
    /// User-friendly model name.
    pub name: String,
    /// Whether the documented catalog entry accepts image input.
    #[serde(default)]
    pub supports_vision: bool,
    /// Reasoning levels the model accepts; empty when it has no control the
    /// app can send, which hides the reasoning field.
    #[serde(default)]
    pub reasoning: crate::ai_reasoning::ReasoningLevels,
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
    /// Secret-free provider usage and generation-control telemetry.
    #[serde(default)]
    pub telemetry: Option<AiGenerationTelemetry>,
}

/// Optional usage data returned by a provider, safe to expose in diagnostics.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct AiGenerationTelemetry {
    /// Provider-reported input/prompt tokens.
    pub input_tokens: Option<u64>,
    /// Provider-reported output/completion tokens.
    pub output_tokens: Option<u64>,
    /// Provider-reported hidden reasoning tokens.
    pub reasoning_tokens: Option<u64>,
    /// End-to-end provider duration in milliseconds.
    pub duration_ms: Option<u64>,
    /// Configured reasoning mode, if a typed local control was applied.
    pub reasoning_mode: Option<ReasoningMode>,
    /// Configured maximum output token cap.
    pub max_output_tokens: Option<u32>,
    /// Whether a provider-specific cap was applied to the request.
    pub cap_applied: bool,
}

/// Whether a local generation should spend tokens on hidden reasoning.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningMode {
    /// Let the provider/model choose its default behavior.
    Default,
    /// Request a direct answer without Qwen's thinking trace.
    Off,
}

/// Bounded generation policy selected by the caller's use case.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GenerationUseCase {
    /// A conversational answer or project-context explanation.
    Conversation,
    /// A structured Command/Tool planner response.
    ToolPlanner,
}

/// Typed controls for providers that expose non-standard local generation knobs.
///
/// `None` is used when a provider does not advertise these controls. This keeps
/// Ollama and Gemini on their existing request contract instead of pretending
/// that OpenAI-compatible extensions are universally supported.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct GenerationControl {
    /// The route/use-case that selected this budget.
    pub use_case: GenerationUseCase,
    /// Whether hidden reasoning is enabled.
    pub reasoning: ReasoningMode,
    /// Output cap, or `None` to let the server use the model's own limit.
    pub max_output_tokens: Option<u32>,
}

impl GenerationControl {
    /// Select LM Studio controls while safely degrading unsupported providers.
    pub fn for_provider(kind: &AiProviderKind, use_case: GenerationUseCase) -> Option<Self> {
        if *kind != AiProviderKind::LmStudio {
            return None;
        }
        Some(Self {
            use_case,
            reasoning: ReasoningMode::Off,
            // No fixed cap: a cap that suits one use case truncates reasoning
            // models, and the server already stops at the model's limit.
            max_output_tokens: None,
        })
    }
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

    /// Resolves the maximum number of tool images per model request.
    /// Backends without a documented transport default to text-only.
    fn tool_image_limit<'a>(
        &'a self,
        _kind: &'a AiProviderKind,
        _endpoint: &'a str,
        _model: &'a str,
        _secret: Option<&'a RedactedSecret>,
        _timeout: Duration,
        _test_override: bool,
    ) -> BoxFuture<'a, usize> {
        Box::pin(async { 0 })
    }

    /// Sends a chat request with multiple native function tools.
    /// The loopback override is for injected mock callers; production always passes false.
    #[allow(clippy::too_many_arguments)]
    fn chat_tools<'a>(
        &'a self,
        _kind: &'a AiProviderKind,
        _endpoint: &'a str,
        _model: &'a str,
        _secret: Option<&'a RedactedSecret>,
        _request: crate::ai_tools::ToolChatRequest<'a>,
        _timeout: Duration,
        _allow_loopback_http_for_https: bool,
    ) -> BoxFuture<'a, Result<crate::ai_tools::ToolChatResponse, String>> {
        Box::pin(async { Err("tool calling is not supported by this provider".to_owned()) })
    }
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

fn client_builder(timeout: Duration) -> reqwest::ClientBuilder {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none());
    // AI work has no time limit; only probes (connection tests, model lists)
    // pass a bound. A response may take as long as the model needs.
    if timeout < NO_AI_TIME_LIMIT {
        builder = builder.timeout(timeout);
    }
    builder
}

fn build_client(timeout: Duration) -> Result<reqwest::Client, String> {
    client_builder(timeout)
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

fn join_lm_studio_path(base: &str, path: &str) -> Result<String, String> {
    let mut url = reqwest::Url::parse(base).map_err(|e| format!("Invalid URL: {}", e))?;
    url.set_path(&format!("/v1/{}", path.trim_start_matches('/')));
    Ok(url.to_string())
}

/// Official Gemini API origin. The Gemini API key is only ever sent here in production.
pub const GEMINI_API_BASE: &str = "https://generativelanguage.googleapis.com";

/// Resolves the Gemini origin for a request.
///
/// Users cannot redirect the Gemini API key to another host: a stored or
/// supplied endpoint is ignored unless the loopback test hook is enabled, which
/// only the in-process mock servers of the provider tests do.
fn gemini_base_url(endpoint: &str, allow_loopback_http_for_https: bool) -> Result<&str, String> {
    if allow_loopback_http_for_https && !endpoint.trim().is_empty() {
        validate_endpoint(endpoint, true, true, true)?;
        Ok(endpoint.trim_end_matches('/'))
    } else {
        Ok(GEMINI_API_BASE)
    }
}

/// Rewrites a JSON Schema into the subset Gemini enforces for `parametersJsonSchema`.
///
/// Gemini ignores `const`, so schemars' tagged enums (`{"const": "add_track"}`)
/// left the model free to invent tags such as `AddTrack`. A one-value `enum`
/// expresses the same constraint in a form Gemini enforces.
fn gemini_parameters_schema(mut schema: serde_json::Value) -> serde_json::Value {
    /// Rewrites one schema object. Keys of a `properties` map are field names,
    /// not keywords, so only their values are visited as schemas.
    fn rewrite_schema(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(map) => {
                map.remove("$schema");
                if !map.contains_key("enum")
                    && let Some(constant) = map.remove("const")
                {
                    map.insert("enum".to_owned(), serde_json::Value::Array(vec![constant]));
                }
                // Gemini's Schema supports `anyOf` but not JSON Schema's
                // `oneOf`; retain every alternative in its accepted union form.
                if !map.contains_key("anyOf")
                    && let Some(variants) = map.remove("oneOf")
                {
                    map.insert("anyOf".to_owned(), variants);
                }
                for (key, child) in map.iter_mut() {
                    if matches!(key.as_str(), "properties" | "$defs" | "definitions") {
                        if let serde_json::Value::Object(fields) = child {
                            fields.values_mut().for_each(rewrite_schema);
                        }
                    } else {
                        rewrite_schema(child);
                    }
                }
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(rewrite_schema),
            _ => {}
        }
    }
    rewrite_schema(&mut schema);
    schema
}

/// Keeps Gemini models that cannot answer a text chat out of the model picker.
///
/// `supportedGenerationMethods` alone is not enough: TTS, image, music, and
/// agent-preview models also advertise `generateContent`.
fn is_gemini_chat_model(name: &str, methods: &[String]) -> bool {
    let name = name.to_ascii_lowercase();
    methods.iter().any(|method| method == "generateContent")
        && is_generation_model_candidate(&name)
        && ![
            "-tts",
            "image",
            "banana",
            "lyria",
            "transcribe",
            "robotics",
            "computer-use",
            "deep-research",
            "antigravity",
            "omni",
            "customtools",
            "aqa",
        ]
        .iter()
        .any(|marker| name.contains(marker))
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

/// Time budget for AI work: chat, Draft refinement, routing, and the Partner
/// run have no time limit. The user stops a request with Cancel. Deadlines are
/// still computed from this value so existing budget arithmetic keeps working;
/// HTTP clients built with it set no overall request timeout.
pub const NO_AI_TIME_LIMIT: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);

/// Bound on establishing a connection, so an endpoint that is not running
/// fails instead of waiting forever. It does not limit a response.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Total time the model listing spends asking Ollama for per-model reasoning levels.
const OLLAMA_LEVELS_BUDGET: Duration = Duration::from_secs(3);

/// Maximum number of characters of a provider-supplied error message forwarded to the UI.
const MAX_PROVIDER_ERROR_CHARS: usize = 300;
/// Bound every decoded HTTP response, including model lists and error bodies.
const MAX_PROVIDER_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

fn validate_response_length(response: &reqwest::Response) -> Result<(), String> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_PROVIDER_RESPONSE_BYTES as u64)
    {
        return Err("The provider response body exceeds the size limit.".to_owned());
    }
    Ok(())
}

async fn read_response_body(
    mut response: reqwest::Response,
    secret: Option<&RedactedSecret>,
) -> Result<Vec<u8>, String> {
    validate_response_length(&response)?;
    let mut body = Vec::new();
    // Response::chunk polls the body stream without collecting it first.
    // Check even when Content-Length is absent or decompression changes size.
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| describe_transport_error(&error, secret))?
    {
        let length = body
            .len()
            .checked_add(chunk.len())
            .filter(|length| *length <= MAX_PROVIDER_RESPONSE_BYTES)
            .ok_or_else(|| "The provider response body exceeds the size limit.".to_owned())?;
        // Grow geometrically without reserving beyond the response budget.
        if length > body.capacity() {
            let capacity = length
                .max(body.capacity().saturating_mul(2))
                .min(MAX_PROVIDER_RESPONSE_BYTES);
            body.reserve_exact(capacity - body.len());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

async fn read_response_json<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
    secret: Option<&RedactedSecret>,
) -> Result<T, String> {
    let body = read_response_body(response, secret).await?;
    serde_json::from_slice(&body)
        .map_err(|_| "The provider returned a response body that could not be decoded.".to_owned())
}

fn describe_http_body_failure(
    status: reqwest::StatusCode,
    error: &str,
    secret: Option<&RedactedSecret>,
) -> String {
    sanitize_error(&format!("HTTP error: status {status} - {error}"), secret)
}

/// Converts a transport-level failure into an actionable, secret-free message.
///
/// `reqwest`'s own `Display` text for a timed-out or refused request is just
/// `error sending request for url (...)`, which tells the user nothing and
/// cannot be classified by the UI. Local providers such as LM Studio routinely
/// need more than the default timeout, so the timeout case must be explicit.
fn describe_transport_error(err: &reqwest::Error, secret: Option<&RedactedSecret>) -> String {
    let msg = if err.is_timeout() {
        "The AI provider timed out. Check that the provider is running and reachable.".to_string()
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
    match read_response_body(resp, secret).await {
        Ok(body) => describe_http_error_body(status, &body, secret),
        Err(error) => describe_http_body_failure(status, &error, secret),
    }
}

fn describe_http_error_body(
    status: reqwest::StatusCode,
    body: &[u8],
    secret: Option<&RedactedSecret>,
) -> String {
    let detail = serde_json::from_slice::<serde_json::Value>(body)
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

fn is_malformed_tool_xml_error(status: reqwest::StatusCode, body: &[u8]) -> bool {
    if status != reqwest::StatusCode::INTERNAL_SERVER_ERROR {
        return false;
    }
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(body) else {
        return false;
    };
    let Some(message) = body
        .get("error")
        .and_then(|error| error.get("message").or(Some(error)))
        .and_then(serde_json::Value::as_str)
    else {
        return false;
    };
    if message.trim() == "model returned malformed tool XML" {
        return true;
    }
    let Some(nested_json) = message
        .trim()
        .strip_prefix("Engine protocol predict stream returned an error: ")
    else {
        return false;
    };
    let Ok(nested_error) = serde_json::from_str::<serde_json::Value>(nested_json) else {
        return false;
    };
    nested_error
        .get("message")
        .and_then(serde_json::Value::as_str)
        == Some("model returned malformed tool XML")
        && nested_error.get("type").and_then(serde_json::Value::as_str) == Some("server_error")
        && nested_error.get("code").and_then(serde_json::Value::as_str)
            == Some("invalid_model_output")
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
                AiProviderKind::OpenAi
                | AiProviderKind::Anthropic
                | AiProviderKind::OpenAiCompatible(_)
                | AiProviderKind::AnthropicCompatible(_) => {
                    api::models(
                        &client,
                        timeout,
                        kind,
                        endpoint,
                        secret,
                        allow_loopback_http_for_https,
                    )
                    .await
                }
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

                    let body: OpenAiModelsResponse = read_response_json(resp, secret).await?;
                    let mut models = body
                        .data
                        .into_iter()
                        .filter(|model| is_generation_model_candidate(&model.id))
                        .map(|m| AiModelInfo {
                            name: m.id.clone(),
                            supports_vision: vision::documented_model(kind, &m.id),
                            reasoning: crate::ai_reasoning::static_levels(kind, &m.id),
                            id: m.id,
                        })
                        .collect::<Vec<_>>();
                    if *kind == AiProviderKind::Ollama {
                        // Ollama reports each model's accepted values itself. The lookups
                        // share one deadline so a slow server cannot hold the listing;
                        // models past it keep no reasoning control.
                        let deadline = tokio::time::Instant::now() + OLLAMA_LEVELS_BUDGET;
                        for model in models.iter_mut().take(64) {
                            let lookup = ollama_levels(&client, endpoint, &model.id, secret);
                            match tokio::time::timeout_at(deadline, lookup).await {
                                Ok(levels) => model.reasoning = levels,
                                Err(_) => break,
                            }
                        }
                    }
                    Ok(models)
                }
                AiProviderKind::ChatgptPlan => {
                    let (base, token) =
                        chatgpt_connection(endpoint, secret, allow_loopback_http_for_https).await?;
                    let response = client
                        .get(format!("{base}/v1/models"))
                        .bearer_auth(token.as_str())
                        .send()
                        .await
                        .map_err(|e| describe_transport_error(&e, Some(&token)))?;
                    if !response.status().is_success() {
                        return Err(chatgpt_http_error(response, &token).await);
                    }
                    let value: serde_json::Value =
                        read_response_json(response, Some(&token)).await?;
                    let models = value
                        .get("models")
                        .and_then(serde_json::Value::as_array)
                        .ok_or_else(|| "ChatGPT plan returned an invalid model list".to_owned())?;
                    Ok(models
                        .iter()
                        .filter(|m| {
                            m.get("visibility").and_then(serde_json::Value::as_str) == Some("list")
                        })
                        .filter_map(|m| {
                            Some(AiModelInfo {
                                supports_vision: vision::documented_model(
                                    kind,
                                    m.get("slug")?.as_str()?,
                                ),
                                reasoning: crate::ai_reasoning::levels_from_chatgpt_model(m),
                                id: m.get("slug")?.as_str()?.to_owned(),
                                name: m.get("display_name")?.as_str()?.to_owned(),
                            })
                        })
                        .collect())
                }
                AiProviderKind::Gemini => {
                    let base_url = gemini_base_url(endpoint, allow_loopback_http_for_https)?;
                    let url = format!("{base_url}/v1beta/models?pageSize=1000");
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
                        #[serde(rename = "supportedGenerationMethods", default)]
                        supported_generation_methods: Vec<String>,
                    }

                    let body: GeminiModelsResponse = read_response_json(resp, secret).await?;
                    Ok(body
                        .models
                        .into_iter()
                        .filter(|model| {
                            is_gemini_chat_model(&model.name, &model.supported_generation_methods)
                        })
                        .map(|m| {
                            let short_id = m
                                .name
                                .strip_prefix("models/")
                                .unwrap_or(&m.name)
                                .to_string();
                            AiModelInfo {
                                supports_vision: vision::documented_model(kind, &short_id),
                                reasoning: crate::ai_reasoning::static_levels(kind, &short_id),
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
                AiProviderKind::OpenAi
                | AiProviderKind::Anthropic
                | AiProviderKind::OpenAiCompatible(_)
                | AiProviderKind::AnthropicCompatible(_) => {
                    api::chat(
                        &client,
                        timeout,
                        kind,
                        endpoint,
                        model,
                        secret,
                        messages,
                        system_instruction,
                        schema,
                        on_text_delta,
                        allow_loopback_http_for_https,
                    )
                    .await
                }
                AiProviderKind::ChatgptPlan => {
                    chatgpt_chat(
                        &client,
                        kind,
                        endpoint,
                        model,
                        secret,
                        messages,
                        system_instruction,
                        schema,
                        on_text_delta,
                        allow_loopback_http_for_https,
                    )
                    .await
                }
                AiProviderKind::LmStudio => {
                    chat_lm_studio_responses(
                        &client,
                        endpoint,
                        model,
                        secret,
                        messages,
                        system_instruction,
                        schema,
                        on_text_delta,
                    )
                    .await
                }
                AiProviderKind::Ollama => {
                    validate_endpoint(endpoint, false, allow_loopback_http_for_https, true)?;
                    let url = join_openai_path(endpoint, "chat/completions")?;
                    let generation_control = GenerationControl::for_provider(
                        kind,
                        if schema.is_some() {
                            GenerationUseCase::ToolPlanner
                        } else {
                            GenerationUseCase::Conversation
                        },
                    );

                    #[derive(Serialize)]
                    struct OpenAiChatRequest {
                        model: String,
                        messages: Vec<OpenAiChatMessage>,
                        #[serde(skip_serializing_if = "Option::is_none")]
                        tools: Option<Vec<OpenAiTool>>,
                        #[serde(skip_serializing_if = "Option::is_none")]
                        tool_choice: Option<serde_json::Value>,
                        #[serde(skip_serializing_if = "Option::is_none")]
                        max_tokens: Option<u32>,
                        #[serde(skip_serializing_if = "Option::is_none")]
                        temperature: Option<f32>,
                        #[serde(skip_serializing_if = "Option::is_none")]
                        top_p: Option<f32>,
                        #[serde(skip_serializing_if = "Option::is_none")]
                        top_k: Option<u32>,
                        #[serde(skip_serializing_if = "Option::is_none")]
                        min_p: Option<f32>,
                        #[serde(skip_serializing_if = "Option::is_none")]
                        chat_template_kwargs: Option<serde_json::Value>,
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
                        max_tokens: generation_control
                            .and_then(|control| control.max_output_tokens),
                        // Qwen's documented non-thinking defaults for local
                        // generation. These fields are only sent to LM Studio.
                        temperature: generation_control.map(|_| 0.7),
                        top_p: generation_control.map(|_| 0.8),
                        top_k: generation_control.map(|_| 20),
                        min_p: generation_control.map(|_| 0.0),
                        chat_template_kwargs: generation_control.map(|control| {
                            serde_json::json!({
                                "enable_thinking": control.reasoning != ReasoningMode::Off,
                            })
                        }),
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
                        let body: OpenAiNonStreamResponse =
                            read_response_json(resp, secret).await?;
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
                            telemetry: None,
                        });
                    }

                    validate_response_length(&resp)?;
                    let mut response = resp;
                    let mut frames = BoundedStreamFrames::new(true);
                    let mut text = String::new();
                    let mut tool_name = String::new();
                    let mut tool_arguments = String::new();
                    let mut tool_index: Option<u64> = None;
                    while let Some(chunk) = response
                        .chunk()
                        .await
                        .map_err(|e| describe_transport_error(&e, secret))?
                    {
                        frames.push(&chunk, "Provider", |event| {
                            let event = std::str::from_utf8(event).map_err(|_| {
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
                            Ok(())
                        })?;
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
                        telemetry: None,
                    })
                }
                AiProviderKind::Gemini => {
                    let base_url = gemini_base_url(endpoint, allow_loopback_http_for_https)?;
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
                    let url = format!("{base_url}/v1beta/{model_prefix}:{operation}");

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
                    // Gemini 3 models attach `thoughtSignature` metadata to parts, may
                    // send a part that holds only that signature, and omit `content`
                    // on a blocked or truncated candidate, so every field is optional.
                    #[derive(Deserialize)]
                    #[serde(rename_all = "camelCase")]
                    struct GeminiResponse {
                        #[serde(default)]
                        candidates: Vec<GeminiCandidate>,
                        prompt_feedback: Option<GeminiPromptFeedback>,
                        usage_metadata: Option<GeminiUsageMetadata>,
                    }
                    #[derive(Deserialize)]
                    #[serde(rename_all = "camelCase")]
                    struct GeminiPromptFeedback {
                        block_reason: Option<String>,
                    }
                    #[derive(Deserialize)]
                    #[serde(rename_all = "camelCase")]
                    struct GeminiUsageMetadata {
                        prompt_token_count: Option<u64>,
                        candidates_token_count: Option<u64>,
                        thoughts_token_count: Option<u64>,
                    }
                    #[derive(Deserialize)]
                    #[serde(rename_all = "camelCase")]
                    struct GeminiCandidate {
                        content: Option<GeminiCandidateContent>,
                        finish_reason: Option<String>,
                    }
                    #[derive(Deserialize)]
                    struct GeminiCandidateContent {
                        #[serde(default)]
                        parts: Vec<GeminiCandidatePart>,
                    }
                    #[derive(Deserialize)]
                    #[serde(rename_all = "camelCase")]
                    struct GeminiCandidatePart {
                        text: Option<String>,
                        /// Thought summaries are internal reasoning, never the answer.
                        #[serde(default)]
                        thought: bool,
                        function_call: Option<GeminiFunctionCallResponse>,
                    }
                    #[derive(Deserialize)]
                    struct GeminiFunctionCallResponse {
                        name: String,
                        #[serde(default)]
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
                                parameters_json_schema: gemini_parameters_schema(sch),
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

                    let started = std::time::Instant::now();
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
                    let mut finish_reason: Option<String> = None;
                    let mut usage: Option<GeminiUsageMetadata> = None;

                    let mut consume = |body: GeminiResponse| -> Result<(), String> {
                        if let Some(reason) = body
                            .prompt_feedback
                            .and_then(|feedback| feedback.block_reason)
                        {
                            return Err(format!("Gemini blocked the prompt ({reason})"));
                        }
                        // Streaming chunks report cumulative usage; the last one wins.
                        if body.usage_metadata.is_some() {
                            usage = body.usage_metadata;
                        }
                        for candidate in body.candidates {
                            if candidate.finish_reason.is_some() {
                                finish_reason = candidate.finish_reason;
                            }
                            let parts = candidate.content.map(|c| c.parts).unwrap_or_default();
                            for part in parts {
                                if let Some(function_call) = part.function_call {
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
                                } else if let Some(delta) =
                                    part.text.filter(|delta| !part.thought && !delta.is_empty())
                                {
                                    text.push_str(&delta);
                                    if let Some(callback) = &on_text_delta {
                                        callback(delta);
                                    }
                                }
                            }
                        }
                        Ok(())
                    };

                    if on_text_delta.is_none() {
                        let body: GeminiResponse = read_response_json(resp, secret).await?;
                        consume(body)?;
                    } else {
                        validate_response_length(&resp)?;
                        let mut response = resp;
                        let mut frames = BoundedStreamFrames::new(true);
                        while let Some(chunk) = response
                            .chunk()
                            .await
                            .map_err(|e| describe_transport_error(&e, secret))?
                        {
                            frames.push(&chunk, "Gemini", |event| {
                                let event = std::str::from_utf8(event).map_err(|_| {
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
                                Ok(())
                            })?;
                        }
                    }

                    // An empty answer is only legitimate when the model stopped normally.
                    // Otherwise surface why, e.g. SAFETY or MALFORMED_FUNCTION_CALL.
                    if text.is_empty()
                        && proposed_batch.is_none()
                        && let Some(reason) =
                            finish_reason.as_deref().filter(|reason| *reason != "STOP")
                    {
                        return Err(format!(
                            "Gemini returned no answer (finish reason: {reason})"
                        ));
                    }

                    let telemetry = AiGenerationTelemetry {
                        input_tokens: usage.as_ref().and_then(|u| u.prompt_token_count),
                        output_tokens: usage.as_ref().and_then(|u| u.candidates_token_count),
                        reasoning_tokens: usage.as_ref().and_then(|u| u.thoughts_token_count),
                        duration_ms: Some(
                            started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
                        ),
                        reasoning_mode: None,
                        max_output_tokens: None,
                        cap_applied: false,
                    };
                    Ok(AiResponse {
                        text,
                        proposed_batch,
                        telemetry: Some(telemetry),
                    })
                }
            }
        })
    }

    fn tool_image_limit<'a>(
        &'a self,
        kind: &'a AiProviderKind,
        endpoint: &'a str,
        model: &'a str,
        secret: Option<&'a RedactedSecret>,
        timeout: Duration,
        test_override: bool,
    ) -> BoxFuture<'a, usize> {
        Box::pin(async move {
            let deadline = timeout.min(Duration::from_secs(3));
            if deadline.is_zero() {
                return 0;
            }
            let Ok(client) = build_client(deadline) else {
                return 0;
            };
            tokio::time::timeout(deadline, async {
                match kind {
                    AiProviderKind::Anthropic => {
                        if api::anthropic_model_vision(
                            &client,
                            endpoint,
                            model,
                            secret,
                            test_override,
                        )
                        .await
                        {
                            3
                        } else {
                            0
                        }
                    }
                    AiProviderKind::Ollama => {
                        usize::from(ollama_model_vision(&client, endpoint, model, secret).await)
                    }
                    _ if vision::is_openrouter(kind) => usize::from(
                        api::models(&client, deadline, kind, endpoint, secret, test_override)
                            .await
                            .is_ok_and(|catalog| {
                                catalog
                                    .iter()
                                    .any(|entry| entry.id == model && entry.supports_vision)
                            }),
                    ),
                    _ => vision::documented_image_limit(kind, model),
                }
            })
            .await
            .unwrap_or(0)
        })
    }

    fn chat_tools<'a>(
        &'a self,
        kind: &'a AiProviderKind,
        endpoint: &'a str,
        model: &'a str,
        secret: Option<&'a RedactedSecret>,
        request: crate::ai_tools::ToolChatRequest<'a>,
        timeout: Duration,
        allow_loopback_http_for_https: bool,
    ) -> BoxFuture<'a, Result<crate::ai_tools::ToolChatResponse, String>> {
        Box::pin(async move {
            let client = build_client(timeout)?;
            let mut request = request;
            let bounded;
            if vision::has_image(request.messages) {
                let limit = match request.image_limit {
                    Some(limit) => limit,
                    None => {
                        self.tool_image_limit(
                            kind,
                            endpoint,
                            model,
                            secret,
                            timeout,
                            allow_loopback_http_for_https,
                        )
                        .await
                    }
                };
                bounded = vision::bounded_images(request.messages, limit);
                request.messages = &bounded;
            }
            let includes_image = vision::has_image(request.messages);
            let response = match kind {
                AiProviderKind::OpenAi
                    if !crate::ai_reasoning::static_levels(kind, model)
                        .levels
                        .is_empty() =>
                {
                    responses_tools(
                        &client,
                        kind,
                        endpoint,
                        model,
                        secret,
                        request,
                        allow_loopback_http_for_https,
                    )
                    .await
                }
                AiProviderKind::OpenAi
                | AiProviderKind::Anthropic
                | AiProviderKind::OpenAiCompatible(_)
                | AiProviderKind::AnthropicCompatible(_) => {
                    api::tools(
                        &client,
                        timeout,
                        kind,
                        endpoint,
                        model,
                        secret,
                        request,
                        allow_loopback_http_for_https,
                    )
                    .await
                }
                AiProviderKind::ChatgptPlan => {
                    responses_tools(
                        &client,
                        kind,
                        endpoint,
                        model,
                        secret,
                        request,
                        allow_loopback_http_for_https,
                    )
                    .await
                }
                AiProviderKind::Gemini => {
                    chat_tools_gemini(
                        &client,
                        endpoint,
                        model,
                        secret,
                        request,
                        allow_loopback_http_for_https,
                    )
                    .await
                }
                AiProviderKind::LmStudio => {
                    chat_tools_lm_studio(&client, endpoint, model, secret, request).await
                }
                AiProviderKind::Ollama => {
                    chat_tools_ollama(&client, endpoint, model, secret, request).await
                }
            };
            if includes_image {
                // An upstream error body may echo the rejected image. Neither the
                // run trace nor the UI should receive that provider-supplied body.
                response.map_err(|error| vision::safe_error(&error))
            } else {
                response
            }
        })
    }
}

async fn chat_tools_gemini(
    client: &reqwest::Client,
    endpoint: &str,
    model: &str,
    secret: Option<&RedactedSecret>,
    request: crate::ai_tools::ToolChatRequest<'_>,
    allow_loopback_http_for_https: bool,
) -> Result<crate::ai_tools::ToolChatResponse, String> {
    use crate::ai_tools::{
        HarnessMessage, ToolCall, ToolChatResponse, normalized_tool, parse_arguments,
    };
    let base = gemini_base_url(endpoint, allow_loopback_http_for_https)?;
    let model = model.strip_prefix("models/").unwrap_or(model);
    let streaming = request.on_stream.is_some();
    let url = if streaming {
        format!("{base}/v1beta/models/{model}:streamGenerateContent?alt=sse")
    } else {
        format!("{base}/v1beta/models/{model}:generateContent")
    };
    let tools = request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "parametersJsonSchema": gemini_parameters_schema(normalized_tool(tool))
            })
        })
        .collect::<Vec<_>>();
    let mut contents: Vec<serde_json::Value> = Vec::new();
    // Maps harness-unique IDs back to Gemini IDs for this assistant turn.
    // Gemini may reuse a real ID in a later turn, while the harness must keep
    // local IDs unique to pair each ToolResult with its own call.
    let mut gemini_ids = std::collections::HashMap::new();
    for (index, message) in request.messages.iter().enumerate() {
        match message {
            HarnessMessage::User { content } => {
                contents.push(json!({"role":"user","parts":[{"text":content}]}))
            }
            HarnessMessage::Assistant {
                text,
                tool_calls,
                provider_echo,
            } => {
                gemini_ids.clear();
                let original_parts = provider_echo
                    .as_ref()
                    .and_then(|echo| echo.get("_gemini_provider_parts"))
                    .cloned()
                    .or_else(|| {
                        tool_calls.first().and_then(|call| {
                            call.provider_echo
                                .as_ref()
                                .and_then(|echo| echo.get("_gemini_provider_parts"))
                                .cloned()
                        })
                    });
                if let Some(parts) = original_parts {
                    for (call, original_call) in tool_calls.iter().zip(
                        parts
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|part| part.get("functionCall")),
                    ) {
                        if let Some(id) =
                            original_call.get("id").and_then(serde_json::Value::as_str)
                        {
                            gemini_ids.insert(call.id.clone(), id.to_owned());
                        }
                    }
                    contents.push(json!({"role":"model","parts":parts}));
                    continue;
                }
                let mut parts = Vec::new();
                if !text.is_empty() {
                    parts.push(json!({"text":text}));
                }
                for call in tool_calls {
                    let mut part = json!({"functionCall":{"name":call.name,"args":call.arguments}});
                    if let Some(echo) = &call.provider_echo {
                        let signature = echo
                            .get("thoughtSignature")
                            .cloned()
                            .unwrap_or_else(|| echo.clone());
                        part["thoughtSignature"] = signature;
                    }
                    parts.push(part);
                }
                contents.push(json!({"role":"model","parts":parts}));
            }
            HarnessMessage::ToolResult {
                call_id,
                name,
                content,
                is_error,
                image,
            } => {
                let mut response = json!({"functionResponse":{"name":name,"response":{"content":content,"is_error":is_error}}});
                if let Some(gemini_id) = gemini_ids.get(call_id) {
                    response["functionResponse"]["id"] = json!(gemini_id);
                }
                if let Some(image) = image {
                    let display_name = format!("float-daw-render-{index}.png");
                    let mut part = vision::Wire::Gemini.block(image);
                    part["inlineData"]["displayName"] = json!(display_name);
                    response["functionResponse"]["response"]["image"] =
                        json!({"$ref":display_name});
                    response["functionResponse"]["parts"] = json!([part]);
                }
                if let Some(last) = contents.last_mut().filter(|last| last["role"] == "user") {
                    last["parts"]
                        .as_array_mut()
                        .expect("user parts are arrays")
                        .push(response);
                } else {
                    contents.push(json!({"role":"user","parts":[response]}));
                }
            }
        }
    }
    let mut body = json!({
        "systemInstruction":{"parts":[{"text":request.system}]},
        "contents":contents,
        "generationConfig":{}
    });
    if !tools.is_empty() {
        // Unlike ANY, VALIDATED lets streamed turns explain their next action.
        let mode = match (request.require_tool, streaming) {
            (true, true) => "VALIDATED",
            (true, false) => "ANY",
            (false, _) => "AUTO",
        };
        body["tools"] = json!([{"functionDeclarations":tools}]);
        body["toolConfig"] = json!({"functionCallingConfig":{"mode":mode}});
    }
    let resolved = crate::ai_reasoning::resolve_static(
        &AiProviderKind::Gemini,
        model,
        request.reasoning,
        request.effort,
    );
    if let Some(config) = crate::ai_reasoning::gemini_thinking_config(resolved, streaming) {
        body["generationConfig"]["thinkingConfig"] = config;
    }
    let started = std::time::Instant::now();
    let mut builder = client.post(url).json(&body);
    if let Some(secret) = secret.filter(|secret| !secret.as_str().is_empty()) {
        builder = builder.header("x-goog-api-key", secret.as_str());
    }
    let response = builder
        .send()
        .await
        .map_err(|e| describe_transport_error(&e, secret))?;
    if !response.status().is_success() {
        return Err(describe_http_error(response, secret).await);
    }
    let value: serde_json::Value = if let Some(callback) = &request.on_stream {
        let mut aggregate = GeminiStreamAggregate::default();
        read_stream_frames(response, secret, "Gemini", true, |data| {
            let chunk: serde_json::Value = serde_json::from_str(data)
                .map_err(|error| format!("Invalid Gemini streaming response: {error}"))?;
            aggregate.push(&chunk, callback);
            Ok(())
        })
        .await?;
        aggregate.into_value()
    } else {
        read_response_json(response, secret).await?
    };
    let usage = value.get("usageMetadata");
    if let Some(reason) = value
        .pointer("/promptFeedback/blockReason")
        .and_then(serde_json::Value::as_str)
    {
        return Err(format!("Gemini blocked the prompt ({reason})"));
    }
    let mut text = String::new();
    let mut calls = Vec::new();
    let mut incomplete_reason = None;
    let finish_reason = value
        .pointer("/candidates/0/finishReason")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    if finish_reason.as_deref() != Some("STOP") {
        incomplete_reason = Some(match finish_reason.as_deref() {
            Some(reason) => format!("Gemini stopped with {reason}"),
            None => "Gemini response has no successful finishReason".to_owned(),
        });
    }
    let first_candidate = value.pointer("/candidates/0");
    let provider_parts = first_candidate
        .and_then(|candidate| candidate.pointer("/content/parts"))
        .and_then(serde_json::Value::as_array)
        .cloned();
    if first_candidate.is_none() {
        incomplete_reason = Some("Gemini response has no first candidate".to_owned());
    }
    for part in provider_parts.iter().flatten() {
        if part.get("thought").and_then(serde_json::Value::as_bool) != Some(true)
            && let Some(delta) = part.get("text").and_then(serde_json::Value::as_str)
        {
            text.push_str(delta);
        }
        if let Some(function) = part.get("functionCall") {
            let Some(name) = function.get("name").and_then(serde_json::Value::as_str) else {
                incomplete_reason = Some("Gemini returned a tool call without a name".to_owned());
                break;
            };
            let arguments =
                match parse_arguments(function.get("args").unwrap_or(&serde_json::Value::Null)) {
                    Ok(arguments) => arguments,
                    Err(reason) => {
                        incomplete_reason =
                            Some(format!("Gemini returned invalid tool arguments: {reason}"));
                        break;
                    }
                };
            let id = function
                .get("id")
                .and_then(serde_json::Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("gemini-{}", calls.len() + 1));
            calls.push(ToolCall {
                id,
                name: name.to_owned(),
                arguments,
                provider_echo: None,
            });
        }
    }
    let provider_echo = if incomplete_reason.is_none() {
        provider_parts
            .as_ref()
            .map(|parts| json!({"_gemini_provider_parts":parts}))
    } else {
        None
    };
    if let Some(echo) = &provider_echo {
        for call in &mut calls {
            call.provider_echo = Some(echo.clone());
        }
    }
    // Gemini returns native calls only; text is never promoted to an edit.
    if incomplete_reason.is_some() {
        calls.clear();
    }
    Ok(ToolChatResponse {
        text,
        tool_calls: calls,
        provider_echo,
        recovered_from_text: false,
        incomplete_reason,
        telemetry: Some(AiGenerationTelemetry {
            input_tokens: usage
                .and_then(|u| u.get("promptTokenCount"))
                .and_then(serde_json::Value::as_u64),
            output_tokens: usage
                .and_then(|u| u.get("candidatesTokenCount"))
                .and_then(serde_json::Value::as_u64),
            reasoning_tokens: usage
                .and_then(|u| u.get("thoughtsTokenCount"))
                .and_then(serde_json::Value::as_u64),
            duration_ms: Some(started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64),
            reasoning_mode: None,
            max_output_tokens: None,
            cap_applied: false,
        }),
    })
}

async fn chat_tools_lm_studio(
    client: &reqwest::Client,
    endpoint: &str,
    model: &str,
    secret: Option<&RedactedSecret>,
    request: crate::ai_tools::ToolChatRequest<'_>,
) -> Result<crate::ai_tools::ToolChatResponse, String> {
    use crate::ai_tools::{
        HarnessMessage, ToolCall, ToolChatResponse, normalized_tool, parse_arguments,
    };
    validate_endpoint(endpoint, false, false, true)?;
    let url = join_lm_studio_path(endpoint, "responses")?;
    let control =
        GenerationControl::for_provider(&AiProviderKind::LmStudio, GenerationUseCase::ToolPlanner)
            .expect("LM Studio has a generation control");
    let mut input = Vec::new();
    for message in request.messages {
        match message {
            HarnessMessage::User { content } => {
                input.push(json!({"role":"user","content":content}))
            }
            HarnessMessage::Assistant {
                text, tool_calls, ..
            } => {
                if !text.is_empty() {
                    input.push(json!({"role":"assistant","content":text}));
                }
                for call in tool_calls {
                    input.push(json!({"type":"function_call","call_id":call.id,"name":call.name,"arguments":call.arguments.to_string()}));
                }
            }
            HarnessMessage::ToolResult {
                call_id, content, ..
            } => input
                .push(json!({"type":"function_call_output","call_id":call_id,"output":content})),
        }
    }
    let tools = request.tools.iter().map(|tool| json!({"type":"function","name":tool.name,"description":tool.description,"parameters":normalized_tool(tool)})).collect::<Vec<_>>();
    let started = std::time::Instant::now();
    let streaming = request.on_stream.is_some();
    let effort = crate::ai_reasoning::lm_studio_effort(model, request.reasoning, request.effort);
    let body = json!({"model":model,"input":input,"instructions":request.system,"reasoning":{"effort":effort},"temperature":0.7,"top_p":0.8,"top_k":20,"min_p":0.0,"presence_penalty":1.5,"repeat_penalty":1.0,"tools":tools,"tool_choice":if request.require_tool {"required"} else {"auto"},"stream":streaming});
    let mut retried_malformed_tool_xml = false;
    let value: serde_json::Value = loop {
        let mut builder = client.post(&url).json(&body);
        if let Some(secret) = secret.filter(|secret| !secret.as_str().is_empty()) {
            builder = builder.bearer_auth(secret.as_str());
        }
        let response = builder
            .send()
            .await
            .map_err(|e| describe_transport_error(&e, secret))?;
        if response.status().is_success() {
            if let Some(callback) = &request.on_stream {
                break read_responses_stream(response, secret, callback).await?;
            }
            break read_response_json(response, secret).await?;
        }
        let status = response.status();
        let error_body = read_response_body(response, secret)
            .await
            .map_err(|error| describe_http_body_failure(status, &error, secret))?;
        if !retried_malformed_tool_xml && is_malformed_tool_xml_error(status, &error_body) {
            retried_malformed_tool_xml = true;
            continue;
        }
        return Err(describe_http_error_body(status, &error_body, secret));
    };
    let mut text = String::new();
    let mut calls = Vec::new();
    let mut malformed_reason = None;
    for item in value
        .get("output")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        match item.get("type").and_then(serde_json::Value::as_str) {
            Some("message") => {
                for part in item
                    .get("content")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(s) = part.get("text").and_then(serde_json::Value::as_str) {
                        text.push_str(s);
                    }
                }
            }
            Some("function_call") => {
                let Some(name) = item
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .filter(|name| !name.is_empty())
                else {
                    malformed_reason =
                        Some("LM Studio returned a tool call without a name".to_owned());
                    break;
                };
                let arguments = match parse_arguments(
                    item.get("arguments").unwrap_or(&serde_json::Value::Null),
                ) {
                    Ok(arguments) => arguments,
                    Err(reason) => {
                        malformed_reason = Some(format!(
                            "LM Studio returned invalid tool arguments: {reason}"
                        ));
                        break;
                    }
                };
                let id = item
                    .get("call_id")
                    .or_else(|| item.get("id"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                calls.push(ToolCall {
                    id: if id.is_empty() {
                        format!("responses-{}", calls.len() + 1)
                    } else {
                        id
                    },
                    name: name.to_owned(),
                    arguments,
                    provider_echo: None,
                });
            }
            _ => {}
        }
    }
    if streaming {
        text = split_think_tags(&text).0;
    }
    let status = value.get("status").and_then(serde_json::Value::as_str);
    let incomplete_reason = malformed_reason.or_else(|| {
        (status != Some("completed")).then(|| {
            format!(
                "LM Studio response did not complete (status: {})",
                status.unwrap_or("missing")
            )
        })
    });
    let (calls, recovered_from_text) = finish_local_tool_calls(
        &mut text,
        calls,
        incomplete_reason.as_deref(),
        request.tools,
    );
    let usage = value.get("usage");
    let telemetry = AiGenerationTelemetry {
        input_tokens: usage
            .and_then(|u| u.get("input_tokens"))
            .and_then(serde_json::Value::as_u64),
        output_tokens: usage
            .and_then(|u| u.get("output_tokens"))
            .and_then(serde_json::Value::as_u64),
        reasoning_tokens: usage
            .and_then(|u| u.pointer("/output_tokens_details/reasoning_tokens"))
            .and_then(serde_json::Value::as_u64),
        duration_ms: Some(started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64),
        reasoning_mode: Some(if request.reasoning {
            ReasoningMode::Default
        } else {
            ReasoningMode::Off
        }),
        max_output_tokens: control.max_output_tokens,
        cap_applied: control.max_output_tokens.is_some(),
    };
    Ok(ToolChatResponse {
        text,
        tool_calls: calls,
        provider_echo: None,
        telemetry: Some(telemetry),
        recovered_from_text,
        incomplete_reason,
    })
}

fn emit_stream(
    callback: &crate::ai_tools::ToolStreamCallback,
    delta: crate::ai_tools::ToolStreamDelta,
) {
    use crate::ai_tools::ToolStreamDelta;
    let empty = match &delta {
        ToolStreamDelta::Text(text) | ToolStreamDelta::Thinking(text) => text.is_empty(),
    };
    if !empty {
        callback(delta);
    }
}

// Streaming here carries text and typed tool JSON, not audio/media bytes.
// Allow large command batches and final Responses events while bounding a
// malformed endpoint's unterminated frame, independent of HTTP chunk size.
const MAX_STREAM_FRAME_BYTES: usize = 8 * 1024 * 1024;
// Also bound aggregate text, tool arguments and output items when an endpoint
// keeps sending valid frames without ever completing its response.
const MAX_STREAM_RESPONSE_BYTES: usize = MAX_PROVIDER_RESPONSE_BYTES;

struct BoundedStreamFrames {
    pending: Vec<u8>,
    received_bytes: usize,
    sse: bool,
}

impl BoundedStreamFrames {
    fn new(sse: bool) -> Self {
        Self {
            pending: Vec::new(),
            received_bytes: 0,
            sse,
        }
    }

    fn push(
        &mut self,
        chunk: &[u8],
        provider: &str,
        mut on_frame: impl FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        let received_bytes = self
            .received_bytes
            .checked_add(chunk.len())
            .filter(|bytes| *bytes <= MAX_STREAM_RESPONSE_BYTES)
            .ok_or_else(|| format!("{provider} event stream response exceeds the size limit"))?;
        self.received_bytes = received_bytes;
        // Scan each incoming byte once. Never append an entire network chunk:
        // one chunk may contain many valid frames or one oversized frame.
        for &byte in chunk {
            if self.pending.len() == MAX_STREAM_FRAME_BYTES {
                return Err(format!(
                    "{provider} event stream frame exceeds the size limit"
                ));
            }
            self.pending.push(byte);
            let complete = if self.sse {
                self.pending.ends_with(b"\n\n") || self.pending.ends_with(b"\r\n\r\n")
            } else {
                byte == b'\n'
            };
            if complete {
                on_frame(&self.pending)?;
                self.pending.clear();
            }
        }
        Ok(())
    }
}

/// Reads an SSE (`sse = true`) or NDJSON response and passes each event's
/// data payload / each line to `on_frame` as it arrives.
async fn read_stream_frames(
    mut response: reqwest::Response,
    secret: Option<&RedactedSecret>,
    provider: &str,
    sse: bool,
    mut on_frame: impl FnMut(&str) -> Result<(), String>,
) -> Result<(), String> {
    validate_response_length(&response)?;
    fn dispatch(
        frame: &[u8],
        sse: bool,
        provider: &str,
        on_frame: &mut impl FnMut(&str) -> Result<(), String>,
    ) -> Result<(), String> {
        let frame = std::str::from_utf8(frame)
            .map_err(|_| format!("{provider} returned invalid UTF-8 in its event stream"))?;
        if sse {
            let data = frame
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .map(str::trim)
                .collect::<Vec<_>>()
                .join("\n");
            if !data.is_empty() && data != "[DONE]" {
                on_frame(&data)?;
            }
        } else {
            let line = frame.trim();
            if !line.is_empty() {
                on_frame(line)?;
            }
        }
        Ok(())
    }
    let mut frames = BoundedStreamFrames::new(sse);
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| describe_transport_error(&e, secret))?
    {
        frames.push(&chunk, provider, |frame| {
            dispatch(frame, sse, provider, &mut on_frame)
        })?;
    }
    if !frames.pending.is_empty() {
        dispatch(&frames.pending, sse, provider, &mut on_frame)?;
    }
    Ok(())
}

/// Merges Gemini streaming chunks into one `generateContent`-shaped value.
#[derive(Default)]
struct GeminiStreamAggregate {
    parts: Vec<serde_json::Value>,
    saw_candidate: bool,
    finish_reason: Option<serde_json::Value>,
    usage: Option<serde_json::Value>,
    prompt_feedback: Option<serde_json::Value>,
}

impl GeminiStreamAggregate {
    fn push(&mut self, chunk: &serde_json::Value, callback: &crate::ai_tools::ToolStreamCallback) {
        use crate::ai_tools::ToolStreamDelta;
        if let Some(usage) = chunk.get("usageMetadata") {
            self.usage = Some(usage.clone());
        }
        if let Some(feedback) = chunk.get("promptFeedback") {
            self.prompt_feedback = Some(feedback.clone());
        }
        let Some(candidate) = chunk.pointer("/candidates/0") else {
            return;
        };
        self.saw_candidate = true;
        if let Some(reason) = candidate.get("finishReason").filter(|r| !r.is_null()) {
            self.finish_reason = Some(reason.clone());
        }
        for part in candidate
            .pointer("/content/parts")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            let thought = part.get("thought").and_then(serde_json::Value::as_bool) == Some(true);
            let text = part.get("text").and_then(serde_json::Value::as_str);
            if let Some(text) = text {
                emit_stream(
                    callback,
                    if thought {
                        ToolStreamDelta::Thinking(text.to_owned())
                    } else {
                        ToolStreamDelta::Text(text.to_owned())
                    },
                );
            }
            // Adjacent text of the same kind is one logical part. A part that
            // carries its own signature stays separate so the signature is kept.
            let merge = text.is_some()
                && part.get("thoughtSignature").is_none()
                && self.parts.last().is_some_and(|last| {
                    last.get("text").is_some()
                        && last.get("functionCall").is_none()
                        && (last.get("thought").and_then(serde_json::Value::as_bool) == Some(true))
                            == thought
                });
            if merge
                && let Some(last) = self.parts.last_mut()
                && let Some(existing) = last.get("text").and_then(serde_json::Value::as_str)
            {
                last["text"] = json!(format!("{existing}{}", text.unwrap_or_default()));
            } else {
                self.parts.push(part.clone());
            }
        }
    }

    fn into_value(self) -> serde_json::Value {
        let mut value = json!({});
        if self.saw_candidate {
            let mut candidate = json!({"content":{"role":"model","parts":self.parts}});
            if let Some(reason) = self.finish_reason {
                candidate["finishReason"] = reason;
            }
            value["candidates"] = json!([candidate]);
        }
        if let Some(usage) = self.usage {
            value["usageMetadata"] = usage;
        }
        if let Some(feedback) = self.prompt_feedback {
            value["promptFeedback"] = feedback;
        }
        value
    }
}

/// Incrementally separates `<think>...</think>` spans from visible text,
/// including tags that arrive split across deltas.
#[derive(Default)]
struct ThinkSplitter {
    in_think: bool,
    held: String,
}

impl ThinkSplitter {
    fn push(&mut self, delta: &str) -> Vec<crate::ai_tools::ToolStreamDelta> {
        self.held.push_str(delta);
        self.drain(false)
    }

    fn finish(&mut self) -> Vec<crate::ai_tools::ToolStreamDelta> {
        self.drain(true)
    }

    fn drain(&mut self, flush: bool) -> Vec<crate::ai_tools::ToolStreamDelta> {
        use crate::ai_tools::ToolStreamDelta;
        let mut out = Vec::new();
        loop {
            let tag = if self.in_think { "</think>" } else { "<think>" };
            let make = |s: String, thinking: bool| {
                if thinking {
                    ToolStreamDelta::Thinking(s)
                } else {
                    ToolStreamDelta::Text(s)
                }
            };
            if let Some(index) = self.held.find(tag) {
                let before = self.held[..index].to_owned();
                if !before.is_empty() {
                    out.push(make(before, self.in_think));
                }
                self.held.drain(..index + tag.len());
                self.in_think = !self.in_think;
                continue;
            }
            // Keep back a trailing fragment that could still become the tag.
            let keep = if flush {
                0
            } else {
                (1..tag.len().min(self.held.len() + 1))
                    .rev()
                    .find(|n| {
                        self.held.is_char_boundary(self.held.len() - n)
                            && tag.starts_with(&self.held[self.held.len() - n..])
                    })
                    .unwrap_or(0)
            };
            let emit_to = self.held.len() - keep;
            let emit = self.held[..emit_to].to_owned();
            if !emit.is_empty() {
                out.push(make(emit, self.in_think));
            }
            self.held.drain(..emit_to);
            return out;
        }
    }
}

/// Returns `(visible, thinking)` with all `<think>` spans removed from visible text.
fn split_think_tags(text: &str) -> (String, String) {
    use crate::ai_tools::ToolStreamDelta;
    let mut splitter = ThinkSplitter::default();
    let mut visible = String::new();
    let mut thinking = String::new();
    for delta in splitter.push(text).into_iter().chain(splitter.finish()) {
        match delta {
            ToolStreamDelta::Text(t) => visible.push_str(&t),
            ToolStreamDelta::Thinking(t) => thinking.push_str(&t),
        }
    }
    (visible, thinking)
}

/// Reads a Responses API event stream and returns the final `response` object.
async fn read_responses_stream(
    response: reqwest::Response,
    secret: Option<&RedactedSecret>,
    callback: &crate::ai_tools::ToolStreamCallback,
) -> Result<serde_json::Value, String> {
    use crate::ai_tools::ToolStreamDelta;
    let mut splitter = ThinkSplitter::default();
    let mut final_response: Option<serde_json::Value> = None;
    let mut text = String::new();
    read_stream_frames(response, secret, "LM Studio", true, |data| {
        let event: serde_json::Value = serde_json::from_str(data)
            .map_err(|error| format!("Invalid LM Studio streaming response: {error}"))?;
        let delta = event.get("delta").and_then(serde_json::Value::as_str);
        match event.get("type").and_then(serde_json::Value::as_str) {
            Some("response.output_text.delta") => {
                if let Some(delta) = delta {
                    text.push_str(delta);
                    for piece in splitter.push(delta) {
                        emit_stream(callback, piece);
                    }
                }
            }
            Some("response.reasoning_text.delta" | "response.reasoning_summary_text.delta") => {
                if let Some(delta) = delta {
                    emit_stream(callback, ToolStreamDelta::Thinking(delta.to_owned()));
                }
            }
            Some("response.completed" | "response.incomplete" | "response.failed") => {
                final_response = event.get("response").cloned();
            }
            Some("error") => return Err("LM Studio reported an error in its event stream".into()),
            _ => {}
        }
        Ok(())
    })
    .await?;
    for piece in splitter.finish() {
        emit_stream(callback, piece);
    }
    // Without a terminal event the response is reported as incomplete.
    Ok(final_response
        .unwrap_or_else(|| json!({"output":[{"type":"message","content":[{"text":text}]}]})))
}

/// Reads Ollama's NDJSON chat stream and returns a non-streaming-shaped value.
async fn read_ollama_stream(
    response: reqwest::Response,
    secret: Option<&RedactedSecret>,
    callback: &crate::ai_tools::ToolStreamCallback,
) -> Result<serde_json::Value, String> {
    use crate::ai_tools::ToolStreamDelta;
    let mut splitter = ThinkSplitter::default();
    let mut content = String::new();
    let mut tool_calls = Vec::<serde_json::Value>::new();
    let mut last: Option<serde_json::Value> = None;
    read_stream_frames(response, secret, "Ollama", false, |line| {
        let chunk: serde_json::Value = serde_json::from_str(line)
            .map_err(|error| format!("Invalid Ollama streaming response: {error}"))?;
        if chunk.get("error").is_some() {
            return Err("Ollama reported an error in its stream".into());
        }
        if let Some(thinking) = chunk
            .pointer("/message/thinking")
            .and_then(serde_json::Value::as_str)
        {
            emit_stream(callback, ToolStreamDelta::Thinking(thinking.to_owned()));
        }
        if let Some(delta) = chunk
            .pointer("/message/content")
            .and_then(serde_json::Value::as_str)
        {
            content.push_str(delta);
            for piece in splitter.push(delta) {
                emit_stream(callback, piece);
            }
        }
        if let Some(calls) = chunk
            .pointer("/message/tool_calls")
            .and_then(serde_json::Value::as_array)
        {
            tool_calls.extend(calls.iter().cloned());
        }
        last = Some(chunk);
        Ok(())
    })
    .await?;
    for piece in splitter.finish() {
        emit_stream(callback, piece);
    }
    let mut value = last.unwrap_or_else(|| json!({}));
    value["message"] = json!({"content":content,"tool_calls":tool_calls});
    Ok(value)
}

/// Applies the local-model completion rules: an incomplete response executes
/// nothing, and text is recovered as a call only when no native call exists.
fn finish_local_tool_calls(
    text: &mut String,
    calls: Vec<crate::ai_tools::ToolCall>,
    incomplete_reason: Option<&str>,
    tools: &[crate::ai_tools::ToolSpec],
) -> (Vec<crate::ai_tools::ToolCall>, bool) {
    if incomplete_reason.is_some() {
        return (Vec::new(), false);
    }
    if !calls.is_empty() {
        return (calls, false);
    }
    match crate::ai_tools::recover_single_tool_call(text, tools) {
        Some(call) => {
            text.clear();
            (vec![call], true)
        }
        None => (Vec::new(), false),
    }
}

/// Reads the thinking values an Ollama model accepts from `/api/show`. A
/// failed lookup means no control is offered.
async fn ollama_levels(
    client: &reqwest::Client,
    endpoint: &str,
    model: &str,
    secret: Option<&RedactedSecret>,
) -> crate::ai_reasoning::ReasoningLevels {
    if validate_endpoint(endpoint, false, false, true).is_err() {
        return Default::default();
    }
    let Ok(mut url) = reqwest::Url::parse(endpoint) else {
        return Default::default();
    };
    url.set_path("/api/show");
    let mut request = client
        .post(url)
        .json(&json!({"model": model}))
        .timeout(Duration::from_secs(3));
    if let Some(secret) = secret.filter(|secret| !secret.as_str().is_empty()) {
        request = request.bearer_auth(secret.as_str());
    }
    let Ok(response) = request
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
    else {
        return Default::default();
    };
    read_response_json::<serde_json::Value>(response, secret)
        .await
        .map(|show| crate::ai_reasoning::levels_from_ollama_show(&show))
        .unwrap_or_default()
}

async fn ollama_model_vision(
    client: &reqwest::Client,
    endpoint: &str,
    model: &str,
    secret: Option<&RedactedSecret>,
) -> bool {
    if validate_endpoint(endpoint, false, false, true).is_err() {
        return false;
    }
    let Ok(mut url) = reqwest::Url::parse(endpoint) else {
        return false;
    };
    url.set_path("/api/show");
    let mut request = client
        .post(url)
        .json(&json!({"model": model}))
        .timeout(Duration::from_secs(3));
    if let Some(secret) = secret.filter(|secret| !secret.as_str().is_empty()) {
        request = request.bearer_auth(secret.as_str());
    }
    let Ok(response) = request
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
    else {
        return false;
    };
    read_response_json::<serde_json::Value>(response, secret)
        .await
        .is_ok_and(|value| {
            value["capabilities"]
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item == "vision"))
        })
}

async fn chat_tools_ollama(
    client: &reqwest::Client,
    endpoint: &str,
    model: &str,
    secret: Option<&RedactedSecret>,
    request: crate::ai_tools::ToolChatRequest<'_>,
) -> Result<crate::ai_tools::ToolChatResponse, String> {
    use crate::ai_tools::{
        HarnessMessage, ToolCall, ToolChatResponse, normalized_tool, parse_arguments,
    };
    validate_endpoint(endpoint, false, false, true)?;
    let mut url =
        reqwest::Url::parse(endpoint).map_err(|_| "Invalid Ollama endpoint".to_owned())?;
    url.set_path("/api/chat");
    let mut messages = vec![json!({"role":"system","content":request.system})];
    let mut pending_images = Vec::new();
    for (index, message) in request.messages.iter().enumerate() {
        match message {
            HarnessMessage::User { content } => messages.push(json!({"role":"user","content":content})),
            HarnessMessage::Assistant { text, tool_calls, .. } => messages.push(json!({"role":"assistant","content":text,"tool_calls":tool_calls.iter().map(|call| json!({"function":{"name":call.name,"arguments":call.arguments}})).collect::<Vec<_>>()})),
            HarnessMessage::ToolResult { name, content, image, .. } => {
                messages.push(json!({"role":"tool","content":content,"tool_name":name}));
                if let Some(image) = image { pending_images.push(vision::Wire::Ollama.block(image)); }
                if !pending_images.is_empty() && vision::ends_tool_group(request.messages, index) {
                    messages.push(json!({"role":"user","content":"Images for the preceding Float DAW tool results, in result order.","images":std::mem::take(&mut pending_images)}));
                }
            }
        }
    }
    let tools = request.tools.iter().map(|tool| json!({"type":"function","function":{"name":tool.name,"description":tool.description,"parameters":normalized_tool(tool)}})).collect::<Vec<_>>();
    let streaming = request.on_stream.is_some();
    let mut body = json!({"model":model,"messages":messages,"tools":tools,"stream":streaming});
    // The earlier on/off switch keeps its behavior without a lookup; only a
    // chosen level is checked against what the model reports.
    let resolved = match request.effort {
        None if streaming && request.reasoning => crate::ai_reasoning::Resolved::On,
        None if streaming => crate::ai_reasoning::Resolved::Off,
        None => crate::ai_reasoning::Resolved::Default,
        Some(_) => {
            let levels = ollama_levels(client, endpoint, model, secret).await;
            crate::ai_reasoning::resolve(
                &AiProviderKind::Ollama,
                &levels,
                request.reasoning,
                request.effort,
            )
        }
    };
    if let Some(think) = crate::ai_reasoning::ollama_think(resolved) {
        body["think"] = think;
    }
    let started = std::time::Instant::now();
    let mut builder = client.post(url).json(&body);
    if let Some(secret) = secret.filter(|secret| !secret.as_str().is_empty()) {
        builder = builder.bearer_auth(secret.as_str());
    }
    let response = builder
        .send()
        .await
        .map_err(|e| describe_transport_error(&e, secret))?;
    if !response.status().is_success() {
        return Err(describe_http_error(response, secret).await);
    }
    let value: serde_json::Value = if let Some(callback) = &request.on_stream {
        read_ollama_stream(response, secret, callback).await?
    } else {
        read_response_json(response, secret).await?
    };
    let message = value.get("message").unwrap_or(&serde_json::Value::Null);
    let mut text = message
        .get("content")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if streaming {
        text = split_think_tags(&text).0;
    }
    let mut calls = Vec::new();
    let mut malformed_reason = None;
    for item in message
        .get("tool_calls")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        let function = item.get("function").unwrap_or(item);
        let Some(name) = function
            .get("name")
            .and_then(serde_json::Value::as_str)
            .filter(|name| !name.is_empty())
        else {
            malformed_reason = Some("Ollama returned a tool call without a name".to_owned());
            break;
        };
        let arguments = match parse_arguments(
            function
                .get("arguments")
                .unwrap_or(&serde_json::Value::Null),
        ) {
            Ok(arguments) => arguments,
            Err(reason) => {
                malformed_reason =
                    Some(format!("Ollama returned invalid tool arguments: {reason}"));
                break;
            }
        };
        let id = item
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_owned();
        calls.push(ToolCall {
            id: if id.is_empty() {
                format!("call-{}", calls.len() + 1)
            } else {
                id
            },
            name: name.to_owned(),
            arguments,
            provider_echo: None,
        });
    }
    let incomplete_reason = malformed_reason.or_else(|| {
        if value.get("done").and_then(serde_json::Value::as_bool) != Some(true) {
            Some("Ollama response did not complete (done was not true)".to_owned())
        } else if value.get("done_reason").and_then(serde_json::Value::as_str) == Some("length") {
            Some("Ollama stopped at the output length limit".to_owned())
        } else if request.tools.is_empty()
            && value
                .get("done_reason")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|reason| reason != "stop")
        {
            Some("Ollama did not stop normally".to_owned())
        } else {
            None
        }
    });
    let (calls, recovered_from_text) = finish_local_tool_calls(
        &mut text,
        calls,
        incomplete_reason.as_deref(),
        request.tools,
    );
    Ok(ToolChatResponse {
        text,
        tool_calls: calls,
        provider_echo: None,
        telemetry: Some(AiGenerationTelemetry {
            input_tokens: value
                .get("prompt_eval_count")
                .and_then(serde_json::Value::as_u64),
            output_tokens: value.get("eval_count").and_then(serde_json::Value::as_u64),
            reasoning_tokens: None,
            duration_ms: Some(started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64),
            reasoning_mode: None,
            max_output_tokens: None,
            cap_applied: false,
        }),
        recovered_from_text,
        incomplete_reason,
    })
}
/// Calls LM Studio's OpenAI-compatible Responses API. Unlike its Chat
/// Completions endpoint, Responses honors Qwen's typed `reasoning.effort`
/// control while still accepting inline function tools.
#[allow(clippy::too_many_arguments)]
async fn chat_lm_studio_responses(
    client: &reqwest::Client,
    endpoint: &str,
    model: &str,
    secret: Option<&RedactedSecret>,
    messages: &[AiChatRole],
    system_instruction: Option<&str>,
    schema: Option<serde_json::Value>,
    on_text_delta: Option<TextDeltaCallback>,
) -> Result<AiResponse, String> {
    validate_endpoint(endpoint, false, false, true)?;
    let url = join_lm_studio_path(endpoint, "responses")?;
    let use_case = if schema.is_some() {
        GenerationUseCase::ToolPlanner
    } else {
        GenerationUseCase::Conversation
    };
    let control = GenerationControl::for_provider(&AiProviderKind::LmStudio, use_case)
        .expect("LM Studio Responses transport always has a generation control");

    #[derive(Serialize)]
    struct InputMessage {
        role: String,
        content: String,
    }
    #[derive(Serialize)]
    struct FunctionTool {
        #[serde(rename = "type")]
        r#type: &'static str,
        name: &'static str,
        description: &'static str,
        parameters: serde_json::Value,
    }
    #[derive(Serialize)]
    struct Reasoning {
        effort: &'static str,
    }
    #[derive(Serialize)]
    struct ResponsesRequest {
        model: String,
        input: Vec<InputMessage>,
        #[serde(skip_serializing_if = "Option::is_none")]
        instructions: Option<String>,
        reasoning: Reasoning,
        #[serde(skip_serializing_if = "Option::is_none")]
        max_output_tokens: Option<u32>,
        temperature: f32,
        top_p: f32,
        top_k: u32,
        min_p: f32,
        presence_penalty: f32,
        repeat_penalty: f32,
        #[serde(skip_serializing_if = "Option::is_none")]
        tools: Option<Vec<FunctionTool>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        tool_choice: Option<&'static str>,
        stream: bool,
    }

    let input = messages
        .iter()
        .map(|message| InputMessage {
            role: if message.role == "model" {
                "assistant".to_owned()
            } else {
                "user".to_owned()
            },
            content: message.content.clone(),
        })
        .collect();
    let tools = schema.map(|parameters| {
        vec![FunctionTool {
            r#type: "function",
            name: "propose_commands",
            description: "Proposes a batch of editing commands to modify the DAW timeline/project.",
            parameters,
        }]
    });
    let body = ResponsesRequest {
        model: model.to_owned(),
        input,
        instructions: system_instruction.map(str::to_owned),
        reasoning: Reasoning { effort: "none" },
        max_output_tokens: control.max_output_tokens,
        temperature: 0.7,
        top_p: 0.8,
        top_k: 20,
        min_p: 0.0,
        presence_penalty: 1.5,
        repeat_penalty: 1.0,
        tool_choice: tools.as_ref().map(|_| "required"),
        tools,
        // Responses streaming is intentionally disabled until the
        // event stream is promoted to the same callback contract as chat.
        stream: false,
    };
    let started = std::time::Instant::now();
    let mut request = client.post(url).json(&body);
    if let Some(secret) = secret.filter(|value| !value.as_str().is_empty()) {
        request = request.bearer_auth(secret.as_str());
    }
    let response = request
        .send()
        .await
        .map_err(|error| describe_transport_error(&error, secret))?;
    if !response.status().is_success() {
        return Err(describe_http_error(response, secret).await);
    }

    let response: serde_json::Value = read_response_json(response, secret).await?;
    let mut text = String::new();
    let mut proposed_batch = None;
    for item in response
        .get("output")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        match item.get("type").and_then(serde_json::Value::as_str) {
            Some("message") => {
                for part in item
                    .get("content")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(value) = part.get("text").and_then(serde_json::Value::as_str) {
                        text.push_str(value);
                    }
                }
            }
            Some("function_call") => {
                let name = item
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                if name != "propose_commands" {
                    return Err(format!("Unsupported tool name: {name}"));
                }
                let arguments = item
                    .get("arguments")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                proposed_batch =
                    Some(serde_json::from_str(arguments).map_err(|error| {
                        format!("Invalid arguments for propose_commands: {error}")
                    })?);
            }
            _ => {}
        }
    }
    if let Some(callback) = on_text_delta
        && !text.is_empty()
    {
        callback(text.clone());
    }
    let usage = response.get("usage");
    let telemetry = AiGenerationTelemetry {
        input_tokens: usage
            .and_then(|value| value.get("input_tokens"))
            .and_then(serde_json::Value::as_u64),
        output_tokens: usage
            .and_then(|value| value.get("output_tokens"))
            .and_then(serde_json::Value::as_u64),
        reasoning_tokens: usage
            .and_then(|value| value.get("output_tokens_details"))
            .and_then(|value| value.get("reasoning_tokens"))
            .and_then(serde_json::Value::as_u64),
        duration_ms: Some(started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64),
        reasoning_mode: Some(control.reasoning),
        max_output_tokens: control.max_output_tokens,
        cap_applied: control.max_output_tokens.is_some(),
    };
    Ok(AiResponse {
        text,
        proposed_batch,
        telemetry: Some(telemetry),
    })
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

    /// Runs an event emission while the request generation still owns its ID.
    ///
    /// The registry lock remains held for the callback so replacement, cancellation,
    /// and unregistration cannot race between the ownership check and the emission.
    /// Callbacks must only emit local events: they must not re-enter this registry,
    /// wait, or perform network or other blocking work.
    pub fn with_current_request(
        &self,
        request_id: &str,
        generation: u64,
        emit: impl FnOnce(),
    ) -> bool {
        let requests = self.requests.lock().unwrap();
        if requests
            .get(request_id)
            .is_some_and(|(active_generation, _)| *active_generation == generation)
        {
            emit();
            true
        } else {
            false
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_frames_handle_split_separators_and_utf8() {
        for (sse, input) in [
            (true, "data: 日本語\r\n\r\ndata: next\n\n"),
            (false, "{\"text\":\"日本語\"}\n{}\n"),
        ] {
            let mut frames = BoundedStreamFrames::new(sse);
            let mut received = Vec::new();
            for byte in input.as_bytes() {
                frames
                    .push(&[*byte], "test", |frame| {
                        received.push(std::str::from_utf8(frame).unwrap().to_owned());
                        Ok(())
                    })
                    .unwrap();
            }
            assert_eq!(received.len(), 2);
            assert_eq!(received.concat(), input);
            assert!(frames.pending.is_empty());
        }
    }

    #[test]
    fn stream_frames_reject_unterminated_and_oversized_frames_before_append() {
        for sse in [true, false] {
            // Split unterminated input reaches the bound without repeated scans.
            let mut frames = BoundedStreamFrames::new(sse);
            let half = vec![b'x'; MAX_STREAM_FRAME_BYTES / 2];
            for _ in 0..2 {
                frames
                    .push(&half, "test", |_| panic!("no complete frame"))
                    .unwrap();
            }
            assert_eq!(frames.pending.len(), MAX_STREAM_FRAME_BYTES);
            let error = frames
                .push(b"x", "test", |_| panic!("no complete frame"))
                .unwrap_err();
            assert!(error.contains("frame exceeds the size limit"));
            assert_eq!(frames.pending.len(), MAX_STREAM_FRAME_BYTES);

            // A single huge HTTP chunk is never appended as a whole.
            let mut frames = BoundedStreamFrames::new(sse);
            let huge = vec![b'x'; MAX_STREAM_FRAME_BYTES + 1024];
            assert!(
                frames
                    .push(&huge, "test", |_| panic!("no complete frame"))
                    .is_err()
            );
            assert_eq!(frames.pending.len(), MAX_STREAM_FRAME_BYTES);
            assert!(frames.pending.capacity() <= MAX_STREAM_FRAME_BYTES);
        }
    }

    #[test]
    fn stream_frames_bound_total_response_even_with_valid_separators() {
        for (sse, separator) in [(true, b"\n\n".as_slice()), (false, b"\n".as_slice())] {
            let mut frame = vec![b'x'; MAX_STREAM_FRAME_BYTES - separator.len()];
            frame.extend_from_slice(separator);
            let mut frames = BoundedStreamFrames::new(sse);
            let mut count = 0;
            for _ in 0..MAX_STREAM_RESPONSE_BYTES / frame.len() {
                frames
                    .push(&frame, "test", |_| {
                        count += 1;
                        Ok(())
                    })
                    .unwrap();
            }
            assert_eq!(frames.received_bytes, MAX_STREAM_RESPONSE_BYTES);
            assert!(frames.pending.is_empty());
            let error = frames
                .push(&frame, "test", |_| {
                    panic!("over-budget frame must not dispatch")
                })
                .unwrap_err();
            assert!(error.contains("response exceeds the size limit"));
            assert_eq!(count, MAX_STREAM_RESPONSE_BYTES / frame.len());
            assert_eq!(frames.received_bytes, MAX_STREAM_RESPONSE_BYTES);
            assert!(
                frames.pending.is_empty(),
                "reject before appending any bytes"
            );
        }
        let mut frames = BoundedStreamFrames::new(false);
        frames.received_bytes = usize::MAX;
        assert!(
            frames
                .push(b"x\n", "test", |_| panic!("overflow must fail"))
                .is_err()
        );
        assert!(frames.pending.is_empty());
    }

    #[test]
    fn stream_frames_limit_each_frame_not_the_combined_chunk() {
        for (sse, separator) in [(true, b"\r\n\r\n".as_slice()), (false, b"\n".as_slice())] {
            let mut frame = vec![b'x'; MAX_STREAM_FRAME_BYTES - separator.len()];
            frame.extend_from_slice(separator);
            let chunk = frame.repeat(2);
            let mut frames = BoundedStreamFrames::new(sse);
            let mut count = 0;
            frames
                .push(&chunk, "test", |received| {
                    assert_eq!(received, frame);
                    count += 1;
                    Ok(())
                })
                .unwrap();
            assert_eq!(count, 2);
            assert!(frames.pending.is_empty());
            assert!(frames.pending.capacity() <= MAX_STREAM_FRAME_BYTES);
        }
    }

    #[test]
    fn request_replacement_is_linearized_with_event_emission() {
        use std::sync::{Arc, Barrier, Mutex};
        use std::thread;

        let registry = AiRequestRegistry::new();
        let (old_generation, _old_token) = registry.register("reused-id".into());
        let callback_entered = Arc::new(Barrier::new(2));
        let allow_callback_to_finish = Arc::new(Barrier::new(2));
        let replacement_started = Arc::new(Barrier::new(2));
        let events = Arc::new(Mutex::new(Vec::new()));

        let callback_registry = registry.clone();
        let callback_entered_thread = Arc::clone(&callback_entered);
        let allow_callback_thread = Arc::clone(&allow_callback_to_finish);
        let callback_events = Arc::clone(&events);
        let callback = thread::spawn(move || {
            callback_registry.with_current_request("reused-id", old_generation, || {
                callback_entered_thread.wait();
                allow_callback_thread.wait();
                callback_events.lock().unwrap().push("old-emitted");
            })
        });

        callback_entered.wait();
        let replacement_registry = registry.clone();
        let replacement_started_thread = Arc::clone(&replacement_started);
        let replacement_events = Arc::clone(&events);
        let replacement = thread::spawn(move || {
            replacement_started_thread.wait();
            let (new_generation, _new_token) = replacement_registry.register("reused-id".into());
            replacement_events
                .lock()
                .unwrap()
                .push("replacement-registered");
            new_generation
        });

        replacement_started.wait();
        allow_callback_to_finish.wait();
        assert!(callback.join().unwrap());
        let new_generation = replacement.join().unwrap();

        assert_eq!(
            *events.lock().unwrap(),
            vec!["old-emitted", "replacement-registered"]
        );
        let stale_was_emitted = registry.with_current_request("reused-id", old_generation, || {
            events.lock().unwrap().push("stale-emitted");
        });
        assert!(!stale_was_emitted);
        assert_eq!(
            *events.lock().unwrap(),
            vec!["old-emitted", "replacement-registered"]
        );
        assert!(registry.with_current_request("reused-id", new_generation, || {}));
    }

    #[test]
    fn retries_only_the_exact_lm_studio_malformed_xml_error() {
        let wrapped = serde_json::json!({
            "error": {"message": "Engine protocol predict stream returned an error: {\"message\":\"model returned malformed tool XML\",\"type\":\"server_error\",\"code\":\"invalid_model_output\"}"}
        });
        assert!(is_malformed_tool_xml_error(
            reqwest::StatusCode::INTERNAL_SERVER_ERROR,
            &serde_json::to_vec(&wrapped).unwrap()
        ));

        for body in [
            serde_json::json!({"error":{"message":"another error mentioning malformed tool XML"}}),
            serde_json::json!({"error":{"message":"Engine protocol predict stream returned an error: {\"message\":\"model returned malformed tool XML\",\"type\":\"server_error\",\"code\":\"other_code\"}"}}),
        ] {
            assert!(!is_malformed_tool_xml_error(
                reqwest::StatusCode::INTERNAL_SERVER_ERROR,
                &serde_json::to_vec(&body).unwrap()
            ));
        }
        assert!(!is_malformed_tool_xml_error(
            reqwest::StatusCode::BAD_GATEWAY,
            &serde_json::to_vec(&wrapped).unwrap()
        ));
    }

    #[test]
    fn gemini_endpoint_cannot_be_redirected_outside_the_test_hook() {
        assert_eq!(
            gemini_base_url("https://attacker.example", false).unwrap(),
            GEMINI_API_BASE
        );
        assert_eq!(
            gemini_base_url("http://127.0.0.1:9", false).unwrap(),
            GEMINI_API_BASE
        );
        assert_eq!(gemini_base_url("", true).unwrap(), GEMINI_API_BASE);
        assert_eq!(
            gemini_base_url("http://127.0.0.1:9/", true).unwrap(),
            "http://127.0.0.1:9"
        );
        assert!(gemini_base_url("https://attacker.example", true).is_err());
    }

    #[test]
    fn gemini_schema_rewrites_const_keywords_but_not_field_names() {
        let schema = serde_json::json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "properties": {
                "kind": {"const": "add_track", "type": "string"},
                "const": {"type": "boolean"},
                "enum": {"type": "string"},
                "$schema": {"type": "string"}
            },
            "$defs": {"Tag": {"oneOf": [{"const": "audio"}, {"const": "midi"}]}}
        });
        let rewritten = gemini_parameters_schema(schema);
        assert_eq!(
            rewritten,
            serde_json::json!({
                "type": "object",
                "properties": {
                    "kind": {"enum": ["add_track"], "type": "string"},
                    "const": {"type": "boolean"},
                    "enum": {"type": "string"},
                    "$schema": {"type": "string"}
                },
                "$defs": {"Tag": {"anyOf": [{"enum": ["audio"]}, {"enum": ["midi"]}]}}
            })
        );
    }
}

// The test override never sends the real credential to a supplied endpoint.
async fn chatgpt_connection(
    endpoint: &str,
    injected: Option<&RedactedSecret>,
    allow_loopback: bool,
) -> Result<(String, RedactedSecret), String> {
    if cfg!(test) && allow_loopback && !endpoint.trim().is_empty() {
        validate_endpoint(endpoint, true, true, true)?;
        let token = injected.ok_or_else(|| "A mock credential is required".to_owned())?;
        return Ok((
            endpoint.trim_end_matches('/').to_owned(),
            RedactedSecret(token.as_str().to_owned()),
        ));
    }
    Ok((
        "https://api.openai.com".to_owned(),
        crate::chatgpt_auth::access_token().await?,
    ))
}

/// Connection for the Responses transport shared by ChatGPT sign-in and the
/// OpenAI API. The API key is never sent to a test endpoint outside tests.
async fn responses_connection(
    kind: &AiProviderKind,
    endpoint: &str,
    injected: Option<&RedactedSecret>,
    allow_loopback: bool,
) -> Result<(String, RedactedSecret), String> {
    if *kind == AiProviderKind::ChatgptPlan {
        return chatgpt_connection(endpoint, injected, allow_loopback).await;
    }
    let key = injected
        .filter(|key| !key.as_str().is_empty())
        .ok_or_else(|| "OpenAI API key is not set".to_owned())?;
    let base = if cfg!(test) && allow_loopback && !endpoint.trim().is_empty() {
        validate_endpoint(endpoint, true, true, true)?;
        endpoint.trim_end_matches('/').to_owned()
    } else {
        "https://api.openai.com".to_owned()
    };
    Ok((base, RedactedSecret(key.as_str().to_owned())))
}

/// Reads a ChatGPT sign-in model's reasoning levels from its model list.
async fn chatgpt_levels(
    client: &reqwest::Client,
    base: &str,
    token: &RedactedSecret,
    model: &str,
) -> crate::ai_reasoning::ReasoningLevels {
    let Ok(response) = client
        .get(format!("{base}/v1/models"))
        .bearer_auth(token.as_str())
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
    else {
        return Default::default();
    };
    let Ok(value) = read_response_json::<serde_json::Value>(response, Some(token)).await else {
        return Default::default();
    };
    value
        .get("models")
        .and_then(serde_json::Value::as_array)
        .and_then(|models| {
            models
                .iter()
                .find(|entry| entry.get("slug").and_then(serde_json::Value::as_str) == Some(model))
        })
        .map(crate::ai_reasoning::levels_from_chatgpt_model)
        .unwrap_or_default()
}

async fn chatgpt_http_error(response: reqwest::Response, token: &RedactedSecret) -> String {
    let status = response.status();
    let request_id = response
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .filter(|id| {
            id.starts_with("req_")
                && id.len() <= 96
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
        .unwrap_or("")
        .to_owned();
    let body = read_response_body(response, Some(token))
        .await
        .unwrap_or_default();
    let value: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
    use crate::chatgpt_plan::PlanErrorCode;
    let code = PlanErrorCode::from_code(
        value
            .pointer("/error/code")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(""),
    );
    let message = match (
        code,
        status.as_u16(),
        value
            .get("detail")
            .is_some_and(serde_json::Value::is_string),
    ) {
        (PlanErrorCode::Other, 401, true) => "Check your ChatGPT account and plan permission",
        (PlanErrorCode::Other, 403, true) => "ChatGPT plan admission was restricted",
        (PlanErrorCode::Other, 503, true) => "ChatGPT plan is temporarily unavailable",
        (code, _, _) => code.message(),
    };
    let request_note = if request_id.is_empty() {
        String::new()
    } else {
        format!(" (request {request_id})")
    };
    sanitize_error(
        &format!("ChatGPT plan HTTP {status}: {message}{request_note}"),
        Some(token),
    )
}

async fn chatgpt_send(
    client: &reqwest::Client,
    base: &str,
    token: &RedactedSecret,
    body: &serde_json::Value,
    callback: Option<&crate::ai_tools::ToolStreamCallback>,
) -> Result<serde_json::Value, String> {
    let response = client
        .post(format!("{base}/v1/responses"))
        .bearer_auth(token.as_str())
        .json(body)
        .send()
        .await
        .map_err(|e| describe_transport_error(&e, Some(token)))?;
    if !response.status().is_success() {
        return Err(chatgpt_http_error(response, token).await);
    }
    let mut terminal = crate::chatgpt_plan::StreamTerminal::default();
    read_stream_frames(response, Some(token), "ChatGPT plan", true, |data| {
        let event: serde_json::Value = serde_json::from_str(data)
            .map_err(|_| "Invalid ChatGPT plan stream event".to_owned())?;
        terminal
            .observe(&event)
            .map_err(|e| sanitize_error(&e, Some(token)))?;
        if event.get("type").and_then(serde_json::Value::as_str)
            == Some("response.output_text.delta")
            && let Some(delta) = event.get("delta").and_then(serde_json::Value::as_str)
            && let Some(callback) = callback
        {
            emit_stream(
                callback,
                crate::ai_tools::ToolStreamDelta::Text(delta.to_owned()),
            );
        }
        Ok(())
    })
    .await?;
    terminal.finish()
}

fn chatgpt_output(
    value: &serde_json::Value,
    allowed: &[String],
) -> Result<(String, Vec<crate::ai_tools::ToolCall>), String> {
    use crate::ai_tools::{ToolCall, parse_arguments};
    let output = value
        .get("output")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "ChatGPT plan returned invalid output".to_owned())?;
    let mut text = String::new();
    let mut calls = Vec::new();
    let mut ids = std::collections::HashSet::new();
    for item in output {
        match item.get("type").and_then(serde_json::Value::as_str) {
            Some("message") => {
                for part in item
                    .get("content")
                    .and_then(serde_json::Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(s) = part.get("text").and_then(serde_json::Value::as_str) {
                        text.push_str(s);
                    }
                }
            }
            Some("function_call") => {
                let name = item
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("");
                let namespace = item.get("namespace").and_then(serde_json::Value::as_str);
                let name = name.strip_prefix("float.").unwrap_or(name);
                if namespace.is_some_and(|ns| ns != "float") || !allowed.iter().any(|n| n == name) {
                    return Err("ChatGPT plan returned an unknown tool".to_owned());
                }
                let id = item
                    .get("call_id")
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "ChatGPT plan returned a tool call without an ID".to_owned())?;
                if !ids.insert(id.to_owned()) {
                    return Err("ChatGPT plan returned duplicate tool call IDs".to_owned());
                }
                let arguments =
                    parse_arguments(item.get("arguments").unwrap_or(&serde_json::Value::Null))?;
                calls.push(ToolCall {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    arguments,
                    provider_echo: None,
                });
            }
            _ => {}
        }
    }
    Ok((text, calls))
}

#[allow(clippy::too_many_arguments)]
async fn chatgpt_chat(
    client: &reqwest::Client,
    kind: &AiProviderKind,
    endpoint: &str,
    model: &str,
    secret: Option<&RedactedSecret>,
    messages: &[AiChatRole],
    system: Option<&str>,
    schema: Option<serde_json::Value>,
    callback: Option<TextDeltaCallback>,
    allow_loopback: bool,
) -> Result<AiResponse, String> {
    let (base, token) = responses_connection(kind, endpoint, secret, allow_loopback).await?;
    let input = messages.iter().map(|m| json!({"role": if m.role == "model" || m.role == "assistant" {"assistant"} else {"user"}, "content":m.content})).collect();
    let tools = schema.map(|parameters| vec![json!({"name":"propose_commands","description":"Propose editing commands", "parameters":parameters})]).unwrap_or_default();
    let allowed = tools
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    let body = crate::chatgpt_plan::responses_request(model, system.unwrap_or(""), input, tools);
    let stream_callback = callback.map(|cb| {
        Arc::new(move |delta| {
            if let crate::ai_tools::ToolStreamDelta::Text(text) = delta {
                cb(text)
            }
        }) as crate::ai_tools::ToolStreamCallback
    });
    let value = chatgpt_send(client, &base, &token, &body, stream_callback.as_ref()).await?;
    let (text, calls) = chatgpt_output(&value, &allowed)?;
    if calls.len() > 1 {
        return Err("ChatGPT plan returned multiple proposals".to_owned());
    }
    Ok(AiResponse {
        text,
        proposed_batch: calls.into_iter().next().map(|call| call.arguments),
        telemetry: None,
    })
}

/// Tool turn over the stateless Responses API, for ChatGPT sign-in and the
/// OpenAI API. The chosen reasoning level is sent as `reasoning.effort`, and
/// reasoning items are echoed back so the model keeps its thread across calls.
async fn responses_tools(
    client: &reqwest::Client,
    kind: &AiProviderKind,
    endpoint: &str,
    model: &str,
    secret: Option<&RedactedSecret>,
    request: crate::ai_tools::ToolChatRequest<'_>,
    allow_loopback: bool,
) -> Result<crate::ai_tools::ToolChatResponse, String> {
    use crate::ai_tools::{HarnessMessage, ToolChatResponse, normalized_tool};
    let (base, token) = responses_connection(kind, endpoint, secret, allow_loopback).await?;
    let mut input = Vec::new();
    let mut pending_images = Vec::new();
    for (index, message) in request.messages.iter().enumerate() {
        match message {
            HarnessMessage::User { content } => {
                input.push(json!({"role":"user","content":content}))
            }
            HarnessMessage::Assistant {
                text,
                tool_calls,
                provider_echo,
            } => {
                if let Some(items) = provider_echo.as_ref().and_then(serde_json::Value::as_array) {
                    input.extend(items.iter().cloned());
                }
                if !text.is_empty() {
                    input.push(json!({"role":"assistant","content":text}));
                }
                for call in tool_calls {
                    input.push(json!({"type":"function_call","namespace":"float","name":call.name,"call_id":call.id,"arguments":call.arguments.to_string()}));
                }
            }
            HarnessMessage::ToolResult {
                call_id,
                content,
                image,
                ..
            } => {
                input.push(
                    json!({"type":"function_call_output","call_id":call_id,"output":content}),
                );
                if let Some(image) = image {
                    pending_images.push(json!({"type":"input_text","text":format!("Float DAW tool image for call {call_id}:")}));
                    pending_images.push(vision::Wire::Responses.block(image));
                }
                if !pending_images.is_empty() && vision::ends_tool_group(request.messages, index) {
                    input
                        .push(json!({"role":"user","content":std::mem::take(&mut pending_images)}));
                }
            }
        }
    }
    let tools = request
        .tools
        .iter()
        .map(|t| json!({"name":t.name,"description":t.description,"parameters":normalized_tool(t)}))
        .collect();
    let mut body = crate::chatgpt_plan::responses_request(model, request.system, input, tools);
    // Untouched settings send nothing and need no lookup.
    if request.reasoning || request.effort.is_some() {
        let levels = if *kind == AiProviderKind::ChatgptPlan {
            chatgpt_levels(client, &base, &token, model).await
        } else {
            crate::ai_reasoning::static_levels(kind, model)
        };
        let resolved =
            crate::ai_reasoning::resolve(kind, &levels, request.reasoning, request.effort);
        if let Some(reasoning) = crate::ai_reasoning::responses_reasoning(resolved) {
            body["reasoning"] = reasoning;
            // Stateless turns carry the reasoning thread as encrypted items;
            // the public API returns them by default, and this value keeps the
            // ChatGPT endpoint (which follows the Codex client) doing the same.
            body["include"] = json!(["reasoning.encrypted_content"]);
        }
    }
    let value = chatgpt_send(client, &base, &token, &body, request.on_stream.as_ref()).await?;
    let allowed = request
        .tools
        .iter()
        .map(|t| t.name.clone())
        .collect::<Vec<_>>();
    // The harness interprets an empty tool list according to its current stage:
    // it can request another tool or accept a final response after the work.
    let (text, tool_calls) = chatgpt_output(&value, &allowed)?;
    // Stateless turns must return the encrypted reasoning items that came
    // with a tool call; text-only turns need none.
    let reasoning_items = if tool_calls.is_empty() {
        Vec::new()
    } else {
        value
            .get("output")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter(|item| {
                item.get("type").and_then(serde_json::Value::as_str) == Some("reasoning")
                    && item.get("encrypted_content").is_some_and(|c| !c.is_null())
            })
            .cloned()
            .collect()
    };
    Ok(ToolChatResponse {
        text,
        tool_calls,
        provider_echo: (!reasoning_items.is_empty()).then(|| json!(reasoning_items)),
        telemetry: None,
        recovered_from_text: false,
        incomplete_reason: None,
    })
}

#[cfg(test)]
mod chatgpt_plan_adapter_tests {
    use super::*;
    use std::io::{Read, Write};

    fn server(
        status: &str,
        content_type: &str,
        body: &str,
    ) -> (String, std::thread::JoinHandle<String>) {
        let (url, handle) = server_sequence(&[(status, content_type, body)]);
        (
            url,
            std::thread::spawn(move || handle.join().unwrap().remove(0)),
        )
    }

    fn server_sequence(
        responses: &[(&str, &str, &str)],
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let responses: Vec<_> = responses.iter().map(|(status, content_type, body)| format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )).collect();
        let thread = std::thread::spawn(move || {
            responses
                .into_iter()
                .map(|response| {
                    let (mut socket, _) = listener.accept().unwrap();
                    socket
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let mut bytes = Vec::new();
                    let mut buf = [0; 4096];
                    loop {
                        let n = socket.read(&mut buf).unwrap();
                        if n == 0 {
                            break;
                        }
                        bytes.extend_from_slice(&buf[..n]);
                        if let Some(pos) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head = String::from_utf8_lossy(&bytes[..pos]);
                            let length = head
                                .lines()
                                .find_map(|line| {
                                    line.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .and_then(|s| s.trim().parse::<usize>().ok())
                                })
                                .unwrap_or(0);
                            if bytes.len() >= pos + 4 + length {
                                break;
                            }
                        }
                    }
                    socket.write_all(response.as_bytes()).unwrap();
                    String::from_utf8(bytes).unwrap()
                })
                .collect()
        });
        (format!("http://{address}"), thread)
    }

    #[tokio::test]
    async fn vision_gemini_parallel_results_keep_their_own_image_parts() {
        vision_provider_case("gemini").await;
    }
    #[tokio::test]
    async fn vision_gemini_25_receives_numeric_summaries_only() {
        vision_provider_case("gemini25").await;
    }
    #[tokio::test]
    async fn vision_chatgpt_plan_recognizes_sol() {
        vision_provider_case("chatgpt_plan").await;
    }
    #[tokio::test]
    async fn vision_ollama_sends_only_the_first_of_multiple_images() {
        vision_provider_case("ollama").await;
    }
    #[tokio::test]
    async fn vision_anthropic_catalog_flag_is_authoritative() {
        let (endpoint, server) = server(
            "200 OK",
            "application/json",
            r#"{"data":[
            {"id":"claude-opus-4-8","capabilities":{"image_input":{"supported":true}}},
            {"id":"claude-opus-4-6","capabilities":{"image_input":{"supported":false}}}
        ]}"#,
        );
        let credential = RedactedSecret("fixture-credential".into());
        let models = RealAiProvider
            .list_models(
                &AiProviderKind::Anthropic,
                &endpoint,
                Some(&credential),
                Duration::from_secs(5),
                true,
            )
            .await
            .unwrap();
        assert!(server.join().unwrap().starts_with("GET /v1/models "));
        assert_eq!(
            models.iter().map(|m| m.supports_vision).collect::<Vec<_>>(),
            [true, false]
        );
    }
    #[tokio::test]
    async fn vision_chatgpt_errors_keep_usage_class_but_not_echoed_bytes() {
        let (endpoint, server) = server(
            "429 Too Many Requests",
            "application/json",
            r#"{"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"iVBORw== private echo"}}"#,
        );
        let messages = [crate::ai_tools::HarnessMessage::ToolResult {
            call_id: "one".into(),
            name: "render_visual".into(),
            content: "summary".into(),
            is_error: false,
            image: Some(float_tools::VisualImage {
                mime_type: "image/png".into(),
                bytes: vec![137, 80, 78, 71],
            }),
        }];
        let token = RedactedSecret("fixture-credential".into());
        let result = RealAiProvider
            .chat_tools(
                &AiProviderKind::ChatgptPlan,
                &endpoint,
                "gpt-5",
                Some(&token),
                crate::ai_tools::ToolChatRequest {
                    image_limit: None,
                    system: "",
                    messages: &messages,
                    tools: &[],
                    require_tool: false,
                    on_stream: None,
                    reasoning: false,
                    effort: None,
                },
                Duration::from_secs(5),
                true,
            )
            .await;
        assert!(server.join().unwrap().contains("iVBORw=="));
        let error = result.expect_err("request must fail");
        assert!(
            error.contains("429") && error.contains("subscription_sharing_usage_limit_exceeded"),
            "{error}"
        );
        assert!(!error.contains("iVBORw==") && !error.contains("private echo"));
    }
    #[tokio::test]
    async fn vision_openai_and_anthropic_provider_blocks() {
        vision_provider_case("openai").await;
        vision_provider_case("anthropic").await;
    }

    async fn vision_provider_case(case: &str) {
        use crate::ai_tools::{HarnessMessage, ToolCall, ToolChatRequest};
        let calls = ["a", "b"].map(|id| ToolCall {
            id: id.into(),
            name: "render_visual".into(),
            arguments: json!({"kind": "stems"}),
            provider_echo: None,
        });
        let messages = [
            HarnessMessage::Assistant {
                text: String::new(),
                tool_calls: calls.to_vec(),
                provider_echo: None,
            },
            HarnessMessage::ToolResult {
                call_id: "a".into(),
                name: "render_visual".into(),
                content: "first result".into(),
                is_error: false,
                image: Some(float_tools::VisualImage {
                    mime_type: "image/png".into(),
                    bytes: vec![137, 80, 78, 71],
                }),
            },
            HarnessMessage::ToolResult {
                call_id: "b".into(),
                name: "render_visual".into(),
                content: "second result".into(),
                is_error: false,
                image: Some(float_tools::VisualImage {
                    mime_type: "image/png".into(),
                    bytes: vec![1, 2, 3],
                }),
            },
        ];
        let token = RedactedSecret("fixture-credential".into());
        let comparison = [
            (
                "chatgpt_plan",
                AiProviderKind::ChatgptPlan,
                "gpt-6.2-sol",
                "text/event-stream",
                "data: {\"type\":\"response.completed\",\"response\":{\"output\":[{\"type\":\"message\",\"content\":[{\"text\":\"OK\"}]}]}}\n\n",
                "/input/4/content/1/image_url",
            ),
            (
                "openai",
                AiProviderKind::OpenAi,
                "gpt-4o",
                "application/json",
                r#"{"choices":[{"message":{"content":"OK"},"finish_reason":"stop"}]}"#,
                "/messages/4/content/1/image_url/url",
            ),
            (
                "anthropic",
                AiProviderKind::Anthropic,
                "claude-opus-4-8",
                "application/json",
                r#"{"content":[{"type":"text","text":"OK"}],"stop_reason":"end_turn"}"#,
                "/messages/1/content/0/content/1/source/data",
            ),
            (
                "gemini",
                AiProviderKind::Gemini,
                "gemini-3-flash-preview",
                "application/json",
                r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"OK"}]},"finishReason":"STOP"}]}"#,
                "/contents/1/parts/0/functionResponse/parts/0/inlineData/data",
            ),
            (
                "gemini25",
                AiProviderKind::Gemini,
                "gemini-2.5-flash",
                "application/json",
                r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"OK"}]},"finishReason":"STOP"}]}"#,
                "/contents/1/parts/0/functionResponse/parts/0/inlineData/data",
            ),
            (
                "ollama",
                AiProviderKind::Ollama,
                "vision-mock",
                "application/json",
                r#"{"message":{"content":"OK"},"done":true}"#,
                "/messages/4/images/0",
            ),
        ];
        for (_, kind, model, mime, response, pointer) in
            comparison.into_iter().filter(|row| row.0 == case)
        {
            let mut responses = Vec::new();
            if matches!(kind, AiProviderKind::Ollama) {
                responses.push((
                    "200 OK",
                    "application/json",
                    r#"{"capabilities":["vision","tools"]}"#,
                ));
            }
            if matches!(kind, AiProviderKind::Anthropic) {
                responses.push((
                    "200 OK",
                    "application/json",
                    r#"{"id":"claude-opus-4-8","capabilities":{"image_input":{"supported":true}}}"#,
                ));
            }
            responses.push(("200 OK", mime, response));
            let (endpoint, server) = server_sequence(&responses);
            let result = RealAiProvider
                .chat_tools(
                    &kind,
                    &endpoint,
                    model,
                    Some(&token),
                    ToolChatRequest {
                        image_limit: None,
                        system: "rules",
                        messages: &messages,
                        tools: &[],
                        require_tool: false,
                        on_stream: None,
                        reasoning: false,
                        effort: None,
                    },
                    Duration::from_secs(5),
                    true,
                )
                .await
                .unwrap();
            assert_eq!(result.text, "OK", "{kind:?}");
            let requests = server.join().unwrap();
            if matches!(kind, AiProviderKind::Anthropic) {
                assert!(requests[0].starts_with("GET /v1/models/claude-opus-4-8 "));
                assert!(!requests[0].contains("iVBORw=="));
            }
            if matches!(kind, AiProviderKind::Ollama) {
                assert!(requests[0].starts_with("POST /api/show "));
                assert!(!requests[0].contains("iVBORw=="));
            }
            let body: serde_json::Value =
                serde_json::from_str(requests.last().unwrap().split_once("\r\n\r\n").unwrap().1)
                    .unwrap();
            if case == "gemini25" {
                assert_eq!(body["contents"][1]["parts"].as_array().unwrap().len(), 2);
                assert!(!body.to_string().contains("inlineData"));
                assert!(
                    body.to_string().contains("first result")
                        && body.to_string().contains("second result")
                );
                continue;
            }
            assert!(
                body.pointer(pointer)
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|s| s.ends_with("iVBORw==")),
                "{kind:?} {body}"
            );
            assert!(body.to_string().contains("second result"));
            if case == "gemini" {
                assert_eq!(body["contents"][1]["parts"].as_array().unwrap().len(), 2);
                assert_eq!(
                    body.pointer("/contents/1/parts/1/functionResponse/parts/0/inlineData/data")
                        .unwrap(),
                    "AQID"
                );
                for function in body["contents"][1]["parts"].as_array().unwrap() {
                    let response = &function["functionResponse"];
                    assert_eq!(
                        response["response"]["image"]["$ref"],
                        response["parts"][0]["inlineData"]["displayName"]
                    );
                }
            }
            if case == "ollama" {
                assert_eq!(body["messages"][4]["images"].as_array().unwrap().len(), 1);
                assert!(
                    body["messages"][3]["content"]
                        .as_str()
                        .unwrap()
                        .contains("not attached")
                );
            }
        }
    }

    #[tokio::test]
    async fn vision_unknown_model_keeps_text_only() {
        use crate::ai_tools::{HarnessMessage, ToolChatRequest};
        let token = RedactedSecret("fixture-credential".into());
        let (endpoint, server) = server(
            "200 OK",
            "application/json",
            r#"{"choices":[{"message":{"content":"OK"},"finish_reason":"stop"}]}"#,
        );
        let messages = [HarnessMessage::ToolResult {
            call_id: "a".into(),
            name: "render_visual".into(),
            content: "numeric summary".into(),
            is_error: false,
            image: Some(float_tools::VisualImage {
                mime_type: "image/png".into(),
                bytes: vec![137, 80, 78, 71],
            }),
        }];
        RealAiProvider
            .chat_tools(
                &AiProviderKind::OpenAi,
                &endpoint,
                "unknown-vision-model",
                Some(&token),
                ToolChatRequest {
                    image_limit: None,
                    system: "",
                    messages: &messages,
                    tools: &[],
                    require_tool: false,
                    on_stream: None,
                    reasoning: false,
                    effort: None,
                },
                Duration::from_secs(5),
                true,
            )
            .await
            .unwrap();
        let raw = server.join().unwrap();
        let value: serde_json::Value =
            serde_json::from_str(raw.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(
            value["messages"],
            json!([{"role":"tool","tool_call_id":"a","content":format!("numeric summary\n{}",vision::OMITTED)}])
        );
        assert!(!raw.contains("iVBORw=="));
    }

    #[tokio::test]
    async fn api_anthropic_stream_preserves_initial_tool_input_without_deltas() {
        for (input, deltas, expected) in [
            (json!({}), vec![], json!({})),
            (
                json!({"initial": true}),
                vec!["{\"bat", "ches\":2}"],
                json!({"batches":2}),
            ),
        ] {
            let mut events = vec![
                json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"tool-1","name":"project_summary","input":input}}),
            ];
            events.extend(deltas.into_iter().map(|delta| json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":delta}})));
            events.extend([
                json!({"type":"content_block_stop","index":0}),
                json!({"type":"message_delta","delta":{"stop_reason":"tool_use"}}),
                json!({"type":"message_stop"}),
            ]);
            let frames: String = events
                .into_iter()
                .map(|event| format!("data: {event}\n\n"))
                .collect();
            let (url, handle) = server("200 OK", "text/event-stream", &frames);
            let kind = AiProviderKind::AnthropicCompatible(CompatibleConnection {
                id: uuid::Uuid::new_v4(),
                endpoint: url,
            });
            let tools = [crate::ai_tools::ToolSpec {
                name: "project_summary".into(),
                description: "Summarize".into(),
                parameters: json!({"type":"object"}),
            }];
            let result = RealAiProvider
                .chat_tools(
                    &kind,
                    "",
                    "fixture-model",
                    None,
                    crate::ai_tools::ToolChatRequest {
                        image_limit: None,
                        system: "",
                        messages: &[],
                        tools: &tools,
                        require_tool: true,
                        reasoning: false,
                        effort: None,
                        on_stream: Some(Arc::new(|_| {})),
                    },
                    Duration::from_secs(3),
                    false,
                )
                .await;
            handle.join().unwrap();
            let result = result.unwrap();
            assert_eq!(result.tool_calls.len(), 1);
            assert_eq!(result.tool_calls[0].arguments, expected);
        }
    }

    #[tokio::test]
    async fn api_openai_official_catalog_excludes_non_chat_models() {
        let (url, handle) = server(
            "200 OK",
            "application/json",
            r#"{"data":[{"id":"whisper-1"},{"id":"tts-1-hd"},{"id":"dall-e-3"},{"id":"text-embedding-3-small"},{"id":"omni-moderation-latest"},{"id":"gpt-image-1"},{"id":"gpt-audio"},{"id":"gpt-realtime"},{"id":"gpt-4o-transcribe"},{"id":"gpt-4o-mini"},{"id":"o3"}]}"#,
        );
        let token = RedactedSecret("fixture-token".into());
        let result = RealAiProvider
            .list_models(
                &AiProviderKind::OpenAi,
                &url,
                Some(&token),
                Duration::from_secs(3),
                true,
            )
            .await;
        handle.join().unwrap();
        assert_eq!(
            result
                .unwrap()
                .into_iter()
                .map(|model| model.id)
                .collect::<Vec<_>>(),
            ["gpt-4o-mini", "o3"]
        );
    }

    #[tokio::test]
    async fn api_compatible_catalog_preserves_custom_model_names() {
        let (url, handle) = server(
            "200 OK",
            "application/json",
            r#"{"data":[{"id":"audio-assistant"},{"id":"studio-embedding-explainer"}]}"#,
        );
        let kind = AiProviderKind::OpenAiCompatible(CompatibleConnection {
            id: uuid::Uuid::new_v4(),
            endpoint: url,
        });
        let result = RealAiProvider
            .list_models(&kind, "", None, Duration::from_secs(3), false)
            .await;
        handle.join().unwrap();
        assert_eq!(
            result
                .unwrap()
                .into_iter()
                .map(|model| model.id)
                .collect::<Vec<_>>(),
            ["audio-assistant", "studio-embedding-explainer"]
        );
    }

    #[tokio::test]
    async fn api_model_catalogs_use_protocol_specific_authentication() {
        for (kind, response, auth) in [
            (
                "open_ai",
                r#"{"data":[{"id":"fixture-model"}]}"#,
                "authorization: bearer fixture-token",
            ),
            (
                "anthropic",
                r#"{"data":[{"id":"fixture-model","display_name":"Fixture"}],"has_more":false}"#,
                "x-api-key: fixture-token",
            ),
        ] {
            let (url, handle) = server("200 OK", "application/json", response);
            let provider: AiProviderKind = serde_json::from_value(json!(kind)).unwrap();
            let token = RedactedSecret("fixture-token".into());
            let models = RealAiProvider
                .list_models(&provider, &url, Some(&token), Duration::from_secs(2), true)
                .await
                .unwrap();
            assert_eq!(models[0].id, "fixture-model");
            let request = handle.join().unwrap().to_ascii_lowercase();
            assert!(request.starts_with("get /v1/models "));
            assert!(request.contains(auth));
        }
    }

    #[tokio::test]
    async fn compatible_chat_streams_through_the_existing_provider_boundary() {
        for (anthropic, path, frames) in [
            (
                false,
                "chat/completions",
                concat!(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                    "data: [DONE]\n\n"
                ),
            ),
            (
                true,
                "messages",
                concat!(
                    "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n",
                    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
                    "data: {\"type\":\"message_stop\"}\n\n"
                ),
            ),
        ] {
            let (url, handle) = server("200 OK", "text/event-stream", frames);
            let connection = CompatibleConnection {
                id: uuid::Uuid::new_v4(),
                endpoint: format!("{url}/custom/v1"),
            };
            let kind = if anthropic {
                AiProviderKind::AnthropicCompatible(connection)
            } else {
                AiProviderKind::OpenAiCompatible(connection)
            };
            let streamed = Arc::new(std::sync::Mutex::new(String::new()));
            let store = Arc::clone(&streamed);
            let result = RealAiProvider
                .chat(
                    &kind,
                    "",
                    "music-model",
                    None,
                    &[AiChatRole {
                        role: "user".into(),
                        content: "Check the chorus".into(),
                    }],
                    Some("Music only"),
                    None,
                    Some(Arc::new(move |delta| {
                        store.lock().unwrap().push_str(&delta)
                    })),
                    Duration::from_secs(3),
                    false,
                )
                .await
                .unwrap();
            assert_eq!(result.text, "hi");
            assert_eq!(*streamed.lock().unwrap(), "hi");
            let request = handle.join().unwrap();
            assert!(request.starts_with(&format!("POST /custom/v1/{path} ")));
            assert!(!request.to_ascii_lowercase().contains("authorization:"));
            let body: serde_json::Value =
                serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
            assert_eq!(body["stream"], true);
            assert_eq!(body["model"], "music-model");
            if anthropic {
                assert_eq!(body["system"], "Music only");
            } else {
                assert_eq!(body["messages"][0]["role"], "system");
            }
        }
    }

    #[tokio::test]
    async fn models_and_responses_use_loopback_and_stateless_body() {
        let token = RedactedSecret("fake-secret".to_owned());
        let (url, handle) = server(
            "200 OK",
            "application/json",
            r#"{"models":[{"slug":"a","display_name":"A","visibility":"list"},{"slug":"hidden","display_name":"Hidden","visibility":"hide"}]}"#,
        );
        let models = RealAiProvider
            .list_models(
                &AiProviderKind::ChatgptPlan,
                &url,
                Some(&token),
                Duration::from_secs(5),
                true,
            )
            .await
            .unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "a");
        assert!(handle.join().unwrap().starts_with("GET /v1/models "));
        let (url, handle) = server(
            "200 OK",
            "text/event-stream",
            "data: {\"type\":\"response.completed\",\"response\":{\"output\":[{\"type\":\"message\",\"content\":[{\"text\":\"hello\"}]}]}}\n\n",
        );
        let response = RealAiProvider
            .chat(
                &AiProviderKind::ChatgptPlan,
                &url,
                "a",
                Some(&token),
                &[AiChatRole {
                    role: "user".into(),
                    content: "hi".into(),
                }],
                Some("rules"),
                None,
                None,
                Duration::from_secs(5),
                true,
            )
            .await
            .unwrap();
        assert_eq!(response.text, "hello");
        let request = handle.join().unwrap();
        let body: serde_json::Value =
            serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(body["instructions"], "rules");
        assert_eq!(body["store"], false);
        assert_eq!(body["stream"], true);
        for key in [
            "background",
            "conversation",
            "max_output_tokens",
            "max_tool_calls",
            "metadata",
            "moderation",
            "multi_agent",
            "prompt",
            "prompt_cache_retention",
            "safety_identifier",
            "temperature",
            "top_logprobs",
            "top_p",
            "truncation",
            "user",
            "previous_response_id",
        ] {
            assert!(body.get(key).is_none(), "{key}");
        }
    }

    #[tokio::test]
    async fn tool_turn_preserves_text_only_completion_for_the_harness() {
        let token = RedactedSecret("fixture-credential".to_owned());
        let (url, handle) = server(
            "200 OK",
            "text/event-stream",
            "data: {\"type\":\"response.completed\",\"response\":{\"output\":[{\"type\":\"message\",\"content\":[{\"text\":\"Finished\"}]}]}}\n\n",
        );
        let result = responses_tools(
            &build_client(Duration::from_secs(5)).unwrap(),
            &AiProviderKind::ChatgptPlan,
            &url,
            "fixture-model",
            Some(&token),
            crate::ai_tools::ToolChatRequest {
                image_limit: None,
                system: "rules",
                messages: &[],
                tools: &[],
                require_tool: true,
                on_stream: None,
                reasoning: false,
                effort: None,
            },
            true,
        )
        .await;
        handle.join().unwrap();
        let result = result.unwrap();
        assert_eq!(result.text, "Finished");
        assert!(result.tool_calls.is_empty());
    }

    #[tokio::test]
    async fn openai_api_tool_turn_sends_the_chosen_effort_and_no_output_cap() {
        let token = RedactedSecret("fixture-credential".to_owned());
        let (url, handle) = server(
            "200 OK",
            "text/event-stream",
            "data: {\"type\":\"response.completed\",\"response\":{\"output\":[{\"type\":\"message\",\"content\":[{\"text\":\"Done\"}]}]}}\n\n",
        );
        let result = responses_tools(
            &build_client(Duration::from_secs(5)).unwrap(),
            &AiProviderKind::OpenAi,
            &url,
            "gpt-6.3-astra",
            Some(&token),
            crate::ai_tools::ToolChatRequest {
                image_limit: None,
                system: "rules",
                messages: &[],
                tools: &[],
                require_tool: false,
                on_stream: None,
                reasoning: true,
                effort: Some(crate::ai_tools::PartnerEffort::Xhigh),
            },
            true,
        )
        .await
        .unwrap();
        assert_eq!(result.text, "Done");
        let request = handle.join().unwrap();
        let body: serde_json::Value =
            serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(body["reasoning"], json!({"effort": "xhigh"}));
        assert_eq!(body["include"], json!(["reasoning.encrypted_content"]));
        assert!(body.get("max_output_tokens").is_none());
    }

    #[test]
    fn tool_calls_are_validated_as_a_whole() {
        let output = json!({"output":[{"type":"function_call","name":"ok","call_id":"1","arguments":"{}"},{"type":"function_call","name":"bad","call_id":"2","arguments":"{}"}]});
        assert!(chatgpt_output(&output, &["ok".into()]).is_err());
    }

    #[tokio::test]
    async fn admission_detail_is_redacted_and_disconnect_is_error() {
        let token = RedactedSecret("fake-secret".to_owned());
        let (url, handle) = server(
            "401 Unauthorized",
            "application/json",
            r#"{"detail":"fake-secret denied"}"#,
        );
        let error = RealAiProvider
            .list_models(
                &AiProviderKind::ChatgptPlan,
                &url,
                Some(&token),
                Duration::from_secs(5),
                true,
            )
            .await
            .unwrap_err();
        assert!(error.contains("401"));
        assert!(!error.contains("fake-secret"));
        handle.join().unwrap();
        let (url, handle) = server(
            "200 OK",
            "text/event-stream",
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n",
        );
        let result = RealAiProvider
            .chat(
                &AiProviderKind::ChatgptPlan,
                &url,
                "a",
                Some(&token),
                &[],
                None,
                None,
                None,
                Duration::from_secs(5),
                true,
            )
            .await;
        assert!(result.unwrap_err().contains("before completion"));
        handle.join().unwrap();
    }
}
