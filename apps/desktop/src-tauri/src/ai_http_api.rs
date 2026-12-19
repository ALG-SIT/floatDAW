//! OpenAI Chat Completions and Anthropic Messages transports.
use super::*;
use crate::ai_tools::{
    HarnessMessage, ToolCall, ToolChatRequest, ToolChatResponse, ToolSpec, ToolStreamDelta,
    normalized_tool, parse_arguments,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::net::{IpAddr, SocketAddr};

fn connection<'a>(
    kind: &'a AiProviderKind,
    test_endpoint: &'a str,
    test_override: bool,
) -> Result<(&'a str, bool, bool), String> {
    use AiProviderKind::*;
    let (base, anthropic, official) = match kind {
        OpenAi => ("https://api.openai.com", false, true),
        Anthropic => ("https://api.anthropic.com", true, true),
        OpenAiCompatible(c) => (c.endpoint.as_str(), false, false),
        AnthropicCompatible(c) => (c.endpoint.as_str(), true, false),
        _ => unreachable!("only HTTP API providers enter this adapter"),
    };
    if official && cfg!(test) && test_override {
        validate_endpoint(test_endpoint, false, false, true)?;
        return Ok((test_endpoint, anthropic, official));
    }
    if !official {
        validate_compatible(base)?;
    }
    Ok((base, anthropic, official))
}

fn validate_compatible(base: &str) -> Result<(), String> {
    let url = reqwest::Url::parse(base).map_err(|_| "Invalid base URL".to_owned())?;
    if url.query().is_some()
        || url.fragment().is_some()
        || url.password().is_some()
        || !url.username().is_empty()
    {
        return Err("Base URL cannot contain credentials, a query or a fragment".into());
    }
    if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
        return Err("Base URL must use HTTP or HTTPS and include a host".into());
    }
    Ok(())
}

fn local_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.to_ipv4_mapped().map_or_else(
            || ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
            |ip| local_ip(IpAddr::V4(ip)),
        ),
    }
}

fn plain_http_error() -> String {
    "Plain HTTP requires a local network address".into()
}

async fn compatible_http_client<F, Fut>(
    base: &str,
    timeout: Duration,
    resolve: F,
) -> Result<Option<reqwest::Client>, String>
where
    F: FnOnce(String, u16) -> Fut,
    Fut: std::future::Future<Output = std::io::Result<Vec<SocketAddr>>>,
{
    let url = reqwest::Url::parse(base).map_err(|_| "Invalid base URL".to_owned())?;
    if url.scheme() != "http" {
        return Ok(None);
    }
    // A proxy could resolve a different address or receive credentials/body itself.
    let builder = client_builder(timeout).no_proxy();
    let host = url.host_str().ok_or_else(plain_http_error)?;
    let builder = if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        if !local_ip(ip) {
            return Err(plain_http_error());
        }
        builder
    } else {
        let addrs = tokio::time::timeout(
            timeout.min(CONNECT_TIMEOUT),
            resolve(host.to_owned(), url.port().unwrap_or(80)),
        )
        .await
        .map_err(|_| "Local endpoint DNS resolution timed out".to_owned())?
        .map_err(|_| "Could not resolve local endpoint".to_owned())?;
        if addrs.is_empty() || addrs.iter().any(|addr| !local_ip(addr.ip())) {
            return Err(plain_http_error());
        }
        builder.resolve_to_addrs(host, &addrs)
    };
    builder
        .build()
        .map(Some)
        .map_err(|_| "Failed to build HTTP client".into())
}

async fn pinned_client(
    base: &str,
    official: bool,
    timeout: Duration,
) -> Result<Option<reqwest::Client>, String> {
    if official {
        return Ok(None);
    }
    compatible_http_client(base, timeout, |host, port| async move {
        Ok(tokio::net::lookup_host((host, port)).await?.collect())
    })
    .await
}

fn authorize(
    builder: reqwest::RequestBuilder,
    secret: Option<&RedactedSecret>,
    anthropic: bool,
    official: bool,
) -> Result<reqwest::RequestBuilder, String> {
    let secret = secret.filter(|s| !s.as_str().is_empty());
    if official && secret.is_none() {
        return Err("API key is not configured".into());
    }
    let builder = if anthropic {
        builder.header("anthropic-version", "2023-06-01")
    } else {
        builder
    };
    Ok(match secret {
        Some(secret) if anthropic => builder.header("x-api-key", secret.as_str()),
        Some(secret) => builder.bearer_auth(secret.as_str()),
        None => builder,
    })
}

async fn send(
    builder: reqwest::RequestBuilder,
    secret: Option<&RedactedSecret>,
) -> Result<reqwest::Response, String> {
    let response = builder
        .send()
        .await
        .map_err(|e| describe_transport_error(&e, secret))?;
    if !response.status().is_success() {
        return Err(format!(
            "AI API request failed (HTTP {})",
            response.status().as_u16()
        ));
    }
    Ok(response)
}

fn anthropic_image_input(capabilities: &Value) -> bool {
    capabilities
        .pointer("/image_input/supported")
        .and_then(Value::as_bool)
        == Some(true)
}

pub(super) async fn anthropic_model_vision(
    client: &reqwest::Client,
    endpoint: &str,
    model: &str,
    secret: Option<&RedactedSecret>,
    test_override: bool,
) -> bool {
    let result = async {
        let (base, anthropic, official) =
            connection(&AiProviderKind::Anthropic, endpoint, test_override)?;
        let mut url = reqwest::Url::parse(&join_openai_path(base, "models")?)
            .map_err(|_| "Invalid model metadata URL".to_owned())?;
        url.path_segments_mut()
            .map_err(|_| "Invalid model metadata path".to_owned())?
            .push(model);
        let value: Value = read_response_json(
            send(
                authorize(client.get(url), secret, anthropic, official)?,
                secret,
            )
            .await?,
            secret,
        )
        .await?;
        Ok::<_, String>(value.get("capabilities").is_some_and(anthropic_image_input))
    }
    .await;
    result.unwrap_or(false)
}

pub(super) async fn models(
    client: &reqwest::Client,
    timeout: Duration,
    kind: &AiProviderKind,
    endpoint: &str,
    secret: Option<&RedactedSecret>,
    test_override: bool,
) -> Result<Vec<AiModelInfo>, String> {
    #[derive(Deserialize)]
    struct Page {
        data: Vec<Model>,
        #[serde(default)]
        has_more: bool,
        last_id: Option<String>,
    }
    #[derive(Deserialize)]
    struct Model {
        id: String,
        display_name: Option<String>,
        architecture: Option<Value>,
        capabilities: Option<Value>,
    }
    let (base, anthropic, official) = connection(kind, endpoint, test_override)?;
    let pinned = pinned_client(base, official, timeout).await?;
    let client = pinned.as_ref().unwrap_or(client);
    let url = reqwest::Url::parse(&join_openai_path(base, "models")?)
        .map_err(|_| "Invalid model catalog URL".to_owned())?;
    let mut cursor: Option<String> = None;
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for _ in 0..32 {
        let mut page_url = url.clone();
        if let Some(cursor) = &cursor {
            page_url.query_pairs_mut().append_pair("after_id", cursor);
        }
        let page: Page = read_response_json(
            send(
                authorize(client.get(page_url), secret, anthropic, official)?,
                secret,
            )
            .await?,
            secret,
        )
        .await?;
        result.extend(
            page.data
                .into_iter()
                .filter(|m| {
                    !m.id.is_empty()
                        && (!matches!(kind, AiProviderKind::OpenAi) || is_openai_chat_model(&m.id))
                        && seen.insert(m.id.clone())
                })
                .map(|m| AiModelInfo {
                    supports_vision: (matches!(kind, AiProviderKind::Anthropic)
                        && m.capabilities.as_ref().is_some_and(anthropic_image_input))
                        || vision::documented_model(kind, &m.id)
                        || (vision::is_openrouter(kind)
                            && m.architecture.is_some_and(|metadata| {
                                metadata["input_modalities"]
                                    .as_array()
                                    .is_some_and(|modalities| {
                                        modalities.iter().any(|modality| modality == "image")
                                    })
                            })),
                    name: m.display_name.unwrap_or_else(|| m.id.clone()),
                    reasoning: crate::ai_reasoning::static_levels(kind, &m.id),
                    id: m.id,
                }),
        );
        if !anthropic || !page.has_more {
            return Ok(result);
        }
        if page.last_id.is_none() || page.last_id == cursor {
            break;
        }
        cursor = page.last_id;
    }
    Err("Invalid or oversized model catalog pagination".into())
}

// The official catalog includes dedicated models that cannot serve Chat Completions.
// Compatible providers choose their own IDs, so this heuristic applies only to OpenAI.
fn is_openai_chat_model(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    is_generation_model_candidate(&id)
        && ![
            "whisper",
            "tts",
            "dall-e",
            "moderation",
            "image",
            "audio",
            "realtime",
            "transcribe",
        ]
        .iter()
        .any(|marker| id.contains(marker))
}

fn message_payload(messages: &[HarnessMessage], system: &str, anthropic: bool) -> Vec<Value> {
    let mut out = Vec::<Value>::new();
    if !anthropic && !system.is_empty() {
        out.push(json!({"role":"system","content":system}));
    }
    let mut pending_images = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        let value = match message {
            HarnessMessage::User { content } => {
                if anthropic {
                    json!({"role":"user","content":[{"type":"text","text":content}]})
                } else {
                    json!({"role":"user","content":content})
                }
            }
            HarnessMessage::Assistant {
                text,
                tool_calls,
                provider_echo,
            } => {
                if anthropic {
                    // Thinking blocks go back unmodified and first, ahead of the
                    // tool_use they accompanied.
                    let mut content = anthropic_thinking_echo(provider_echo.as_ref());
                    if !text.is_empty() {
                        content.push(json!({"type":"text","text":text}));
                    }
                    content.extend(tool_calls.iter().map(
                        |c| json!({"type":"tool_use","id":c.id,"name":c.name,"input":c.arguments}),
                    ));
                    if content.is_empty() {
                        continue;
                    }
                    json!({"role":"assistant","content":content})
                } else if tool_calls.is_empty() {
                    json!({"role":"assistant","content":text})
                } else {
                    json!({"role":"assistant","content":text,"tool_calls":tool_calls.iter().map(|c| json!({"id":c.id,"type":"function","function":{"name":c.name,"arguments":c.arguments.to_string()}})).collect::<Vec<_>>()})
                }
            }
            HarnessMessage::ToolResult {
                call_id,
                content,
                is_error,
                image,
                ..
            } => {
                if anthropic {
                    let result = if let Some(image) = image {
                        json!([{"type":"text","text":content}, vision::Wire::Anthropic.block(image)])
                    } else {
                        json!(content)
                    };
                    json!({"role":"user","content":[{"type":"tool_result","tool_use_id":call_id,"content":result,"is_error":is_error}]})
                } else {
                    if let Some(image) = image {
                        pending_images.push(json!({"type":"text","text":format!("Float DAW tool image for call {call_id}:")}));
                        pending_images.push(vision::Wire::ChatCompletions.block(image));
                    }
                    json!({"role":"tool","tool_call_id":call_id,"content":content})
                }
            }
        };
        // Anthropic requires all results in one user turn immediately after the calls.
        if anthropic
            && let Some(last) = out.last_mut()
            && last["role"] == value["role"]
        {
            if let (Some(target), Some(blocks)) =
                (last["content"].as_array_mut(), value["content"].as_array())
            {
                target.extend(blocks.iter().cloned());
            }
        } else {
            out.push(value);
        }
        if !pending_images.is_empty() && vision::ends_tool_group(messages, index) {
            out.push(json!({"role":"user","content":std::mem::take(&mut pending_images)}));
        }
    }
    out
}

/// The thinking blocks a previous Claude turn returned, if `echo` holds them.
fn anthropic_thinking_echo(echo: Option<&Value>) -> Vec<Value> {
    echo.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|block| {
            matches!(
                block["type"].as_str(),
                Some("thinking" | "redacted_thinking")
            )
        })
        .cloned()
        .collect()
}

#[derive(Default)]
struct Output {
    /// Claude thinking and redacted_thinking blocks by content index.
    thinking: BTreeMap<u64, Value>,
    text: String,
    calls: BTreeMap<u64, (String, String, String)>,
    initial_inputs: BTreeMap<u64, Value>,
    input_deltas: HashSet<u64>,
    stop: Option<String>,
    ended: bool,
}

fn invalid() -> String {
    "AI API returned invalid or incomplete output".into()
}

impl Output {
    fn text(&mut self, text: Option<&str>, request: &ToolChatRequest<'_>) {
        if let Some(text) = text {
            self.text.push_str(text);
            if let Some(cb) = &request.on_stream {
                emit_stream(cb, ToolStreamDelta::Text(text.to_owned()));
            }
        }
    }
    fn event(
        &mut self,
        value: &Value,
        anthropic: bool,
        request: &ToolChatRequest<'_>,
    ) -> Result<(), String> {
        if self.ended || !value["error"].is_null() {
            return Err(invalid());
        }
        if anthropic {
            match value["type"].as_str() {
                Some("content_block_start") => {
                    let block = &value["content_block"];
                    if block["type"] == "tool_use" {
                        let index = value["index"].as_u64().ok_or_else(invalid)?;
                        self.initial_inputs.insert(index, block["input"].clone());
                        if self
                            .calls
                            .insert(
                                index,
                                (
                                    block["id"].as_str().ok_or_else(invalid)?.into(),
                                    block["name"].as_str().ok_or_else(invalid)?.into(),
                                    String::new(),
                                ),
                            )
                            .is_some()
                        {
                            return Err(invalid());
                        }
                    } else if block["type"] == "text" {
                        self.text(block["text"].as_str(), request);
                    } else if matches!(
                        block["type"].as_str(),
                        Some("thinking" | "redacted_thinking")
                    ) {
                        let index = value["index"].as_u64().ok_or_else(invalid)?;
                        self.thinking.insert(index, block.clone());
                    }
                }
                Some("content_block_delta") => match value["delta"]["type"].as_str() {
                    Some("text_delta") => self.text(value["delta"]["text"].as_str(), request),
                    Some("thinking_delta") => {
                        let index = value["index"].as_u64().ok_or_else(invalid)?;
                        let text = value["delta"]["thinking"].as_str().unwrap_or_default();
                        if let Some(block) = self.thinking.get_mut(&index) {
                            let joined =
                                format!("{}{text}", block["thinking"].as_str().unwrap_or_default());
                            block["thinking"] = Value::String(joined);
                        }
                        if let Some(cb) = &request.on_stream {
                            emit_stream(cb, ToolStreamDelta::Thinking(text.to_owned()));
                        }
                    }
                    Some("signature_delta") => {
                        let index = value["index"].as_u64().ok_or_else(invalid)?;
                        if let Some(block) = self.thinking.get_mut(&index) {
                            let joined = format!(
                                "{}{}",
                                block["signature"].as_str().unwrap_or_default(),
                                value["delta"]["signature"].as_str().unwrap_or_default()
                            );
                            block["signature"] = Value::String(joined);
                        }
                    }
                    Some("input_json_delta") => {
                        let index = value["index"].as_u64().ok_or_else(invalid)?;
                        self.calls.get_mut(&index).ok_or_else(invalid)?.2.push_str(
                            value["delta"]["partial_json"]
                                .as_str()
                                .ok_or_else(invalid)?,
                        );
                        self.input_deltas.insert(index);
                    }
                    _ => {}
                },
                Some("message_delta") => {
                    self.stop = value["delta"]["stop_reason"].as_str().map(str::to_owned)
                }
                Some("message_stop") => self.ended = true,
                _ => {}
            }
        } else if let Some(choice) = value["choices"].get(0) {
            let delta = &choice["delta"];
            self.text(delta["content"].as_str(), request);
            if let Some(reasoning) = delta["reasoning_content"].as_str()
                && let Some(cb) = &request.on_stream
            {
                emit_stream(cb, ToolStreamDelta::Thinking(reasoning.to_owned()));
            }
            if let Some(calls) = delta["tool_calls"].as_array() {
                for item in calls {
                    let call = self
                        .calls
                        .entry(item["index"].as_u64().ok_or_else(invalid)?)
                        .or_default();
                    if let Some(id) = item["id"].as_str() {
                        call.0.push_str(id);
                    }
                    if let Some(name) = item["function"]["name"].as_str() {
                        call.1.push_str(name);
                    }
                    if let Some(arguments) = item["function"]["arguments"].as_str() {
                        call.2.push_str(arguments);
                    }
                }
            }
            if let Some(stop) = choice["finish_reason"].as_str() {
                self.stop = Some(stop.into());
            }
        }
        Ok(())
    }

    fn complete(value: &Value, anthropic: bool) -> Result<Self, String> {
        let mut output = Self {
            ended: true,
            ..Self::default()
        };
        if anthropic {
            output.stop = value["stop_reason"].as_str().map(str::to_owned);
            for (i, item) in value["content"]
                .as_array()
                .ok_or_else(invalid)?
                .iter()
                .enumerate()
            {
                match item["type"].as_str() {
                    Some("text") => output
                        .text
                        .push_str(item["text"].as_str().ok_or_else(invalid)?),
                    Some("thinking" | "redacted_thinking") => {
                        output.thinking.insert(i as u64, item.clone());
                    }
                    Some("tool_use") => {
                        output.calls.insert(
                            i as u64,
                            (
                                item["id"].as_str().ok_or_else(invalid)?.into(),
                                item["name"].as_str().ok_or_else(invalid)?.into(),
                                item["input"].to_string(),
                            ),
                        );
                    }
                    _ => {}
                }
            }
        } else {
            let choice = &value["choices"][0];
            output.stop = choice["finish_reason"].as_str().map(str::to_owned);
            let message = choice["message"].as_object().ok_or_else(invalid)?;
            if let Some(text) = message.get("content").and_then(Value::as_str) {
                output.text.push_str(text);
            }
            if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
                for (i, item) in calls.iter().enumerate() {
                    output.calls.insert(
                        i as u64,
                        (
                            item["id"].as_str().ok_or_else(invalid)?.into(),
                            item["function"]["name"]
                                .as_str()
                                .ok_or_else(invalid)?
                                .into(),
                            item["function"]["arguments"]
                                .as_str()
                                .ok_or_else(invalid)?
                                .into(),
                        ),
                    );
                }
            }
        }
        Ok(output)
    }

    fn finish(self, anthropic: bool, tools: &[ToolSpec]) -> Result<ToolChatResponse, String> {
        let reason = self.stop.as_deref().ok_or_else(invalid)?;
        if !self.ended {
            return Err(invalid());
        }
        let complete = if anthropic {
            matches!(reason, "end_turn" | "tool_use" | "stop_sequence")
        } else {
            matches!(reason, "stop" | "tool_calls")
        };
        let mut ids = HashSet::new();
        let calls = if complete && matches!(reason, "tool_use" | "tool_calls") {
            if self.calls.is_empty() {
                return Err(invalid());
            }
            self.calls
                .into_iter()
                .map(|(index, (id, name, args))| {
                    if id.is_empty()
                        || !ids.insert(id.clone())
                        || !tools.iter().any(|t| t.name == name)
                    {
                        return Err(invalid());
                    }
                    let input = match self.initial_inputs.get(&index) {
                        Some(input) if !self.input_deltas.contains(&index) => {
                            if !input.is_object() {
                                return Err(invalid());
                            }
                            input.clone()
                        }
                        _ => Value::String(args),
                    };
                    let arguments = parse_arguments(&input).map_err(|_| invalid())?;
                    Ok(ToolCall {
                        id,
                        name,
                        arguments,
                        provider_echo: None,
                    })
                })
                .collect::<Result<Vec<_>, String>>()?
        } else {
            if complete && !self.calls.is_empty() {
                return Err(invalid());
            }
            Vec::new()
        };
        let echo = self.thinking.into_values().collect::<Vec<_>>();
        Ok(ToolChatResponse {
            text: self.text,
            tool_calls: calls,
            provider_echo: (!echo.is_empty()).then_some(Value::Array(echo)),
            telemetry: None,
            recovered_from_text: false,
            incomplete_reason: (!complete)
                .then(|| "AI API stopped without completing the response".into()),
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn tools(
    client: &reqwest::Client,
    timeout: Duration,
    kind: &AiProviderKind,
    endpoint: &str,
    model: &str,
    secret: Option<&RedactedSecret>,
    request: ToolChatRequest<'_>,
    test_override: bool,
) -> Result<ToolChatResponse, String> {
    let (base, anthropic, official) = connection(kind, endpoint, test_override)?;
    let pinned = pinned_client(base, official, timeout).await?;
    let client = pinned.as_ref().unwrap_or(client);
    let path = if anthropic {
        "messages"
    } else {
        "chat/completions"
    };
    let stream = request.on_stream.is_some();
    let mut body = json!({"model":model,"messages":message_payload(request.messages, request.system, anthropic),"stream":stream});
    let mut thinking_requested = false;
    if anthropic {
        // `max_tokens` is required and thinking counts toward it, so it is the
        // model's documented maximum rather than a small fixed value.
        body["max_tokens"] = json!(if matches!(kind, AiProviderKind::Anthropic) {
            crate::ai_reasoning::anthropic_max_tokens(model)
        } else {
            64_000
        });
        if !request.system.is_empty() {
            body["system"] = json!(request.system);
        }
        if matches!(kind, AiProviderKind::Anthropic) {
            let resolved =
                crate::ai_reasoning::resolve_static(kind, model, request.reasoning, request.effort);
            if let Some(control) = crate::ai_reasoning::anthropic_control(model, resolved) {
                thinking_requested = control.effort.is_some();
                if let Some(thinking) = control.thinking {
                    body["thinking"] = thinking;
                }
                if let Some(effort) = control.effort {
                    body["output_config"] = json!({"effort": effort});
                }
            }
        }
    }
    if !request.tools.is_empty() {
        body["tools"] = json!(request.tools.iter().map(|t| if anthropic { json!({"name":t.name,"description":t.description,"input_schema":normalized_tool(t)}) } else { json!({"type":"function","function":{"name":t.name,"description":t.description,"parameters":normalized_tool(t)}}) }).collect::<Vec<_>>());
        if request.require_tool {
            body["tool_choice"] = if anthropic && thinking_requested {
                // Forcing a tool is documented to error or skip thinking.
                json!({"type":"auto"})
            } else if anthropic {
                json!({"type":"any"})
            } else {
                json!("required")
            };
        }
    }
    let url = join_openai_path(base, path)?;
    let response = send(
        authorize(client.post(url).json(&body), secret, anthropic, official)?,
        secret,
    )
    .await?;
    let output = if stream {
        let mut output = Output::default();
        read_stream_frames(response, secret, "AI API", true, |data| {
            let event = serde_json::from_str(data).map_err(|_| invalid())?;
            output.event(&event, anthropic, &request)
        })
        .await?;
        // Chat Completions' finish_reason marks the completion; the shared SSE reader strips [DONE].
        if !anthropic {
            output.ended = output.stop.is_some();
        }
        output
    } else {
        Output::complete(&read_response_json(response, secret).await?, anthropic)?
    };
    output.finish(anthropic, request.tools)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn chat(
    client: &reqwest::Client,
    timeout: Duration,
    kind: &AiProviderKind,
    endpoint: &str,
    model: &str,
    secret: Option<&RedactedSecret>,
    messages: &[AiChatRole],
    system: Option<&str>,
    schema: Option<Value>,
    callback: Option<TextDeltaCallback>,
    test_override: bool,
) -> Result<AiResponse, String> {
    let messages = messages
        .iter()
        .map(|m| {
            if m.role == "model" || m.role == "assistant" {
                HarnessMessage::Assistant {
                    text: m.content.clone(),
                    tool_calls: Vec::new(),
                    provider_echo: None,
                }
            } else {
                HarnessMessage::User {
                    content: m.content.clone(),
                }
            }
        })
        .collect::<Vec<_>>();
    let specs = schema
        .map(|parameters| {
            vec![ToolSpec {
                name: "propose_commands".into(),
                description: "Propose editing commands".into(),
                parameters,
            }]
        })
        .unwrap_or_default();
    let response = tools(
        client,
        timeout,
        kind,
        endpoint,
        model,
        secret,
        ToolChatRequest {
            image_limit: None,
            system: system.unwrap_or_default(),
            messages: &messages,
            tools: &specs,
            require_tool: !specs.is_empty(),
            reasoning: false,
            effort: None,
            on_stream: callback.map(|cb| {
                Arc::new(move |delta| {
                    if let ToolStreamDelta::Text(text) = delta {
                        cb(text)
                    }
                }) as crate::ai_tools::ToolStreamCallback
            }),
        },
        test_override,
    )
    .await?;
    if let Some(reason) = response.incomplete_reason {
        return Err(reason);
    }
    if response.tool_calls.len() > 1 {
        return Err("AI API returned multiple proposals".into());
    }
    Ok(AiResponse {
        text: response.text,
        proposed_batch: response
            .tool_calls
            .into_iter()
            .next()
            .map(|call| call.arguments),
        telemetry: response.telemetry,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anthropic_thinking_blocks_are_collected_and_echoed_first() {
        let request = ToolChatRequest {
            image_limit: None,
            system: "",
            messages: &[],
            tools: &[],
            require_tool: false,
            on_stream: None,
            reasoning: true,
            effort: None,
        };
        let mut output = Output::default();
        for event in [
            json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking","thinking":"","signature":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"Plan"}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"signature_delta","signature":"sig"}}),
        ] {
            output.event(&event, true, &request).unwrap();
        }
        let echo = output.thinking.values().cloned().collect::<Vec<_>>();
        assert_eq!(
            echo,
            [json!({"type":"thinking","thinking":"Plan","signature":"sig"})]
        );
        let messages = [HarnessMessage::Assistant {
            text: "ok".into(),
            tool_calls: vec![],
            provider_echo: Some(Value::Array(echo)),
        }];
        let payload = message_payload(&messages, "", true);
        assert_eq!(payload[0]["content"][0]["type"], "thinking");
        assert_eq!(payload[0]["content"][0]["signature"], "sig");
        assert_eq!(payload[0]["content"][1]["type"], "text");
    }

    #[tokio::test]
    async fn api_compatible_http_accepts_local_ip_literals() {
        for base in [
            "http://169.254.1.2/v1",
            "http://[fe80::1]/v1",
            "http://[::ffff:192.168.1.2]/v1",
        ] {
            assert!(
                compatible_http_client(base, Duration::from_secs(1), |_, _| async {
                    panic!("IP literal must not resolve")
                })
                .await
                .unwrap()
                .is_some()
            );
        }
    }

    #[tokio::test]
    async fn api_compatible_http_requires_all_resolved_addresses_to_be_local() {
        for addresses in [
            vec!["203.0.113.8:80"],
            vec!["127.0.0.1:80", "[::ffff:203.0.113.8]:80"],
            vec![],
        ] {
            let result = compatible_http_client(
                "http://studio.local/v1",
                Duration::from_secs(1),
                |_, _| async move {
                    Ok(addresses
                        .into_iter()
                        .map(|addr| addr.parse().unwrap())
                        .collect())
                },
            )
            .await;
            assert_eq!(result.unwrap_err(), plain_http_error());
        }
    }
}
