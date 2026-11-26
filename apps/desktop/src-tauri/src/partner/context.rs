//! Context assembly for the Partner loop (ADR-0110 "文脈と予算").
//!
//! The prompt has a fixed part (role, policies, tools, skill index), a
//! semi-fixed part (approved preferences, session goal), and a per-turn work
//! state block appended last. Tool results are stored as observations; under
//! budget pressure the oldest unprotected ones are replaced by a one-line
//! digest that `read_observation` can expand again.

use crate::ai_tools::HarnessMessage;
use serde_json::Value;

/// Share of the context budget after which old observations are elided.
const ELIDE_AT_SHARE: f64 = 0.6;
/// Tokens reserved for the model's output on every request.
pub(crate) const OUTPUT_RESERVE_TOKENS: usize = 8_192;
/// Fixed protocol margin for templates, roles, and tool wrappers.
const PROTOCOL_MARGIN_TOKENS: usize = 2_048;
/// Upper bound for one observation placed into the conversation.
pub(crate) const MAX_OBSERVATION_CHARS: usize = 12_000;

/// Conservative token estimate. UTF-8 bytes / 3 over-counts ASCII JSON and is
/// close to one token per character for Japanese text.
pub(crate) fn estimate_tokens(text: &str) -> usize {
    text.len() / 3 + 1
}

/// Context window of the selected model, in tokens.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ContextBudget {
    /// Total context window.
    pub context_tokens: usize,
}

impl ContextBudget {
    /// Tokens available for the input of one request.
    pub(crate) fn input_limit(&self) -> usize {
        self.context_tokens
            .saturating_sub(OUTPUT_RESERVE_TOKENS + PROTOCOL_MARGIN_TOKENS)
    }

    /// Input size above which old observations are elided.
    pub(crate) fn elide_threshold(&self) -> usize {
        (self.input_limit() as f64 * ELIDE_AT_SHARE) as usize
    }
}

/// Resolves the model's context window. LM Studio reports the loaded
/// instance's context length; other providers use conservative defaults.
pub(crate) async fn resolve_budget(
    provider: &crate::ai_provider::AiProviderKind,
    endpoint: &str,
    model: &str,
    secret: Option<&crate::secrets::RedactedSecret>,
) -> ContextBudget {
    use crate::ai_provider::AiProviderKind;
    let context_tokens = match provider {
        AiProviderKind::ChatgptPlan
        | AiProviderKind::OpenAi
        | AiProviderKind::Anthropic
        | AiProviderKind::OpenAiCompatible(_)
        | AiProviderKind::AnthropicCompatible(_) => 32_768,
        AiProviderKind::Gemini => gemini_context_length(endpoint, model, secret)
            .await
            .unwrap_or(32_768),
        AiProviderKind::Ollama => ollama_context_length(endpoint, model)
            .await
            .unwrap_or(32_768),
        AiProviderKind::LmStudio => lm_studio_context_length(endpoint, model)
            .await
            .unwrap_or(32_768),
    };
    ContextBudget { context_tokens }
}

async fn gemini_context_length(
    endpoint: &str,
    model: &str,
    secret: Option<&crate::secrets::RedactedSecret>,
) -> Option<usize> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let request = gemini_model_info_request(&client, endpoint, model, secret)?;
    let value: Value = request.send().await.ok()?.json().await.ok()?;
    gemini_input_limit(&value)
}

fn gemini_model_info_request(
    client: &reqwest::Client,
    _endpoint: &str,
    model: &str,
    secret: Option<&crate::secrets::RedactedSecret>,
) -> Option<reqwest::RequestBuilder> {
    let url = gemini_model_info_url(model)?;
    let mut request = client.get(url);
    if let Some(secret) = secret.filter(|secret| !secret.as_str().is_empty()) {
        request = request.header("x-goog-api-key", secret.as_str());
    }
    Some(request)
}

fn gemini_model_info_url(model: &str) -> Option<reqwest::Url> {
    let model = model.strip_prefix("models/").unwrap_or(model);
    let mut url = reqwest::Url::parse("https://generativelanguage.googleapis.com").ok()?;
    url.path_segments_mut()
        .ok()?
        .extend(["v1beta", "models", model]);
    Some(url)
}

fn gemini_input_limit(value: &Value) -> Option<usize> {
    value
        .get("inputTokenLimit")
        .and_then(Value::as_u64)
        .map(|tokens| tokens as usize)
        .filter(|tokens| *tokens >= 4_096)
}

async fn ollama_context_length(endpoint: &str, model: &str) -> Option<usize> {
    crate::ai_provider::validate_endpoint(endpoint, false, false, true).ok()?;
    let mut url = reqwest::Url::parse(endpoint).ok()?;
    url.set_path("/api/show");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let value: Value = client
        .post(url)
        .json(&serde_json::json!({"name": model}))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
    ollama_context_length_from_value(&value)
}

fn ollama_context_length_from_value(value: &Value) -> Option<usize> {
    let configured = value
        .get("parameters")
        .and_then(Value::as_str)
        .and_then(|parameters| {
            parameters
                .lines()
                .filter_map(|line| line.split_once(' '))
                .find(|(name, _)| *name == "num_ctx")
                .and_then(|(_, value)| value.parse::<usize>().ok())
        });
    let reported = value
        .get("model_info")
        .and_then(Value::as_object)
        .and_then(|info| {
            info.iter()
                .find(|(key, _)| key.ends_with(".context_length"))
        })
        .and_then(|(_, length)| length.as_u64())
        .map(|length| length as usize);
    configured.or(reported).filter(|tokens| *tokens >= 4_096)
}

async fn lm_studio_context_length(endpoint: &str, model: &str) -> Option<usize> {
    crate::ai_provider::validate_endpoint(endpoint, false, false, true).ok()?;
    let mut url = reqwest::Url::parse(endpoint).ok()?;
    url.set_path(&format!("/api/v0/models/{model}"));
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .ok()?;
    let value: Value = client.get(url).send().await.ok()?.json().await.ok()?;
    value
        .get("loaded_context_length")
        .or_else(|| value.get("max_context_length"))
        .and_then(Value::as_u64)
        .map(|tokens| tokens as usize)
        .filter(|tokens| *tokens >= 4_096)
}

/// One stored tool result.
#[derive(Clone, Debug)]
pub(crate) struct Observation {
    /// Tool that produced it.
    pub tool: String,
    /// Full text as first shown to the model.
    pub text: String,
    /// Whether it must stay in full (errors, baselines, pending approvals).
    pub protected: bool,
    /// Whether the conversation copy has been replaced by a digest.
    pub elided: bool,
}

/// All observations of one run.
#[derive(Default)]
pub(crate) struct ObservationStore {
    items: Vec<Observation>,
}

impl ObservationStore {
    /// Stores a result and returns the text placed into the conversation.
    pub(crate) fn record(&mut self, tool: &str, text: String, protected: bool) -> (usize, String) {
        let id = self.items.len() + 1;
        let shown = bounded_text(&text, MAX_OBSERVATION_CHARS);
        let shown = format!("[obs#{id}] {shown}");
        self.items.push(Observation {
            tool: tool.to_owned(),
            text: text.clone(),
            protected,
            elided: false,
        });
        (id, shown)
    }

    /// Number of stored observations; the newest has this id.
    pub(crate) fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns one observation's full text.
    pub(crate) fn get(&self, id: usize) -> Option<&Observation> {
        self.items.get(id.checked_sub(1)?)
    }

    /// Replaces the oldest unprotected tool results in `messages` with digests
    /// until the estimate drops below `target` tokens. Returns how many were
    /// elided. Call/result pairing and provider continuation data are kept.
    pub(crate) fn elide_until(
        &mut self,
        messages: &mut [HarnessMessage],
        fixed_tokens: usize,
        target: usize,
    ) -> usize {
        let mut total = fixed_tokens + conversation_tokens(messages);
        let mut elided = 0;
        let latest_tool_call = messages.iter().rposition(|message| {
            matches!(
                message,
                HarnessMessage::Assistant { tool_calls, .. } if !tool_calls.is_empty()
            )
        });
        let newest_result = latest_tool_call
            .is_none()
            .then(|| {
                messages
                    .iter()
                    .rposition(|message| matches!(message, HarnessMessage::ToolResult { .. }))
            })
            .flatten();
        for (index, message) in messages.iter_mut().enumerate() {
            if total <= target {
                break;
            }
            if latest_tool_call.is_some_and(|tool_call| index > tool_call)
                || newest_result == Some(index)
            {
                continue;
            }
            let HarnessMessage::ToolResult { content, .. } = message else {
                continue;
            };
            let Some(id) = observation_id(content) else {
                continue;
            };
            let Some(item) = self.items.get_mut(id - 1) else {
                continue;
            };
            if item.protected || item.elided {
                continue;
            }
            let digest = format!(
                "[obs#{id} elided to save context: {} result, {} chars. Call read_observation with id {id} to read it again.]",
                item.tool,
                item.text.chars().count()
            );
            total = total.saturating_sub(estimate_tokens(content)) + estimate_tokens(&digest);
            *content = digest;
            item.elided = true;
            elided += 1;
        }
        elided
    }
}

fn observation_id(content: &str) -> Option<usize> {
    content
        .strip_prefix("[obs#")?
        .split(|character: char| !character.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// Estimated tokens of the conversation messages.
pub(crate) fn conversation_tokens(messages: &[HarnessMessage]) -> usize {
    messages
        .iter()
        .map(|message| match message {
            HarnessMessage::User { content } => estimate_tokens(content),
            HarnessMessage::Assistant {
                text,
                tool_calls,
                provider_echo,
            } => {
                let mut echoes = tool_calls
                    .iter()
                    .filter_map(|call| call.provider_echo.as_ref())
                    .filter(|echo| provider_echo.as_ref() != Some(*echo))
                    .map(Value::to_string)
                    .collect::<std::collections::BTreeSet<_>>();
                if let Some(echo) = provider_echo {
                    echoes.insert(echo.to_string());
                }
                estimate_tokens(text)
                    + echoes
                        .iter()
                        .map(|echo| estimate_tokens(echo))
                        .sum::<usize>()
                    + tool_calls
                        .iter()
                        .map(|call| estimate_tokens(&call.arguments.to_string()) + 8)
                        .sum::<usize>()
            }
            HarnessMessage::ToolResult { content, .. } => estimate_tokens(content) + 8,
        })
        .sum()
}

/// Cuts text at a character bound and says so.
pub(crate) fn bounded_text(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        None => text.to_owned(),
        Some((cut, _)) => format!(
            "{}\u{2026}\n[Truncated: showing {max_chars} of {} characters. Narrow the request (bars, track, query, limit) to read the rest.]",
            &text[..cut],
            text.chars().count()
        ),
    }
}

/// Compact text for a tool result: a `text` field is shown as is, followed by
/// the remaining fields as compact JSON.
pub(crate) fn observation_text(result: &Value) -> String {
    match result {
        Value::Object(map) if map.get("text").is_some_and(Value::is_string) => {
            let text = map["text"].as_str().unwrap_or_default();
            let rest = map
                .iter()
                .filter(|(key, _)| key.as_str() != "text")
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect::<serde_json::Map<_, _>>();
            if rest.is_empty() {
                text.to_owned()
            } else {
                format!("{text}\n{}", Value::Object(rest))
            }
        }
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Removes a degenerate tail where a short unit (one emoji, a word) repeats
/// many times, as small local models sometimes do at the end of a reply.
pub(crate) fn strip_degenerate_repetition(text: &str) -> String {
    const MIN_REPEATS: usize = 8;
    let chars = text.chars().collect::<Vec<_>>();
    for unit in 1..=16usize {
        if chars.len() < unit * MIN_REPEATS {
            break;
        }
        let pattern = &chars[chars.len() - unit..];
        let mut start = chars.len() - unit;
        let mut repeats = 1;
        while start >= unit && &chars[start - unit..start] == pattern {
            start -= unit;
            repeats += 1;
        }
        if repeats >= MIN_REPEATS {
            return chars[..start]
                .iter()
                .collect::<String>()
                .trim_end()
                .to_owned();
        }
    }
    text.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eliding_keeps_protected_results_and_call_pairing() {
        let mut store = ObservationStore::default();
        let (_, first) = store.record("read_notes", "n ".repeat(3_000), false);
        let (_, error) = store.record("write_notes", "error: bar 9 is outside".into(), true);
        let (_, last) = store.record("project_summary", "s ".repeat(3_000), false);
        let mut messages = vec![
            HarnessMessage::ToolResult {
                call_id: "a".into(),
                name: "read_notes".into(),
                content: first,
                is_error: false,
            },
            HarnessMessage::ToolResult {
                call_id: "b".into(),
                name: "write_notes".into(),
                content: error.clone(),
                is_error: true,
            },
            HarnessMessage::ToolResult {
                call_id: "c".into(),
                name: "project_summary".into(),
                content: last,
                is_error: false,
            },
        ];
        let before = conversation_tokens(&messages);
        let elided = store.elide_until(&mut messages, 0, before - 1_000);
        assert_eq!(elided, 1);
        let HarnessMessage::ToolResult {
            content, call_id, ..
        } = &messages[0]
        else {
            unreachable!()
        };
        assert_eq!(call_id, "a");
        assert!(content.contains("read_observation with id 1"));
        let HarnessMessage::ToolResult { content, .. } = &messages[1] else {
            unreachable!()
        };
        assert_eq!(content, &error);
        assert_eq!(store.get(1).unwrap().text.len(), 6_000);
    }

    #[test]
    fn eliding_keeps_results_after_the_latest_assistant_tool_call() {
        let mut store = ObservationStore::default();
        let (_, old) = store.record("old_tool", "o ".repeat(1_000), false);
        let (_, latest) = store.record("latest_tool", "measurement_completed".into(), false);
        let mut messages = vec![
            HarnessMessage::Assistant {
                text: String::new(),
                tool_calls: vec![super::super::ToolCall {
                    id: "old-call".into(),
                    name: "old_tool".into(),
                    arguments: serde_json::json!({}),
                    provider_echo: None,
                }],
                provider_echo: None,
            },
            HarnessMessage::ToolResult {
                call_id: "old-call".into(),
                name: "old_tool".into(),
                content: old,
                is_error: false,
            },
            HarnessMessage::Assistant {
                text: String::new(),
                tool_calls: vec![super::super::ToolCall {
                    id: "latest-call".into(),
                    name: "latest_tool".into(),
                    arguments: serde_json::json!({}),
                    provider_echo: None,
                }],
                provider_echo: None,
            },
            HarnessMessage::ToolResult {
                call_id: "latest-call".into(),
                name: "latest_tool".into(),
                content: latest,
                is_error: false,
            },
        ];

        let before = conversation_tokens(&messages);
        let elided = store.elide_until(&mut messages, before, before);

        assert_eq!(elided, 1);
        let HarnessMessage::ToolResult { content: old, .. } = &messages[1] else {
            unreachable!()
        };
        assert!(old.contains("elided to save context"));
        let HarnessMessage::ToolResult {
            content: latest, ..
        } = &messages[3]
        else {
            unreachable!()
        };
        assert!(latest.contains("measurement_completed"));
    }

    #[test]
    fn eliding_keeps_parallel_results_after_the_latest_tool_call() {
        let mut store = ObservationStore::default();
        let (_, old) = store.record("old_tool", "o ".repeat(1_000), false);
        let (_, first) = store.record("parallel_a", "completion_a".into(), false);
        let (_, second) = store.record("parallel_b", "completion_b".into(), false);
        let mut messages = vec![
            HarnessMessage::ToolResult {
                call_id: "old-call".into(),
                name: "old_tool".into(),
                content: old,
                is_error: false,
            },
            HarnessMessage::Assistant {
                text: String::new(),
                tool_calls: vec![
                    super::super::ToolCall {
                        id: "parallel-a".into(),
                        name: "parallel_a".into(),
                        arguments: serde_json::json!({}),
                        provider_echo: None,
                    },
                    super::super::ToolCall {
                        id: "parallel-b".into(),
                        name: "parallel_b".into(),
                        arguments: serde_json::json!({}),
                        provider_echo: None,
                    },
                ],
                provider_echo: None,
            },
            HarnessMessage::ToolResult {
                call_id: "parallel-a".into(),
                name: "parallel_a".into(),
                content: first,
                is_error: false,
            },
            HarnessMessage::ToolResult {
                call_id: "parallel-b".into(),
                name: "parallel_b".into(),
                content: second,
                is_error: false,
            },
        ];

        let before = conversation_tokens(&messages);
        let elided = store.elide_until(&mut messages, before, before);

        assert_eq!(elided, 1);
        for (index, expected) in [(2, "completion_a"), (3, "completion_b")] {
            let HarnessMessage::ToolResult { content, .. } = &messages[index] else {
                unreachable!()
            };
            assert!(content.contains(expected));
        }
    }

    #[test]
    fn eliding_keeps_the_newest_result_without_an_assistant_message() {
        let mut store = ObservationStore::default();
        let (_, old) = store.record("old_tool", "o ".repeat(1_000), false);
        let (_, latest) = store.record("latest_tool", "latest completion".into(), false);
        let mut messages = vec![
            HarnessMessage::ToolResult {
                call_id: "old-call".into(),
                name: "old_tool".into(),
                content: old,
                is_error: false,
            },
            HarnessMessage::ToolResult {
                call_id: "latest-call".into(),
                name: "latest_tool".into(),
                content: latest,
                is_error: false,
            },
        ];

        let before = conversation_tokens(&messages);
        let elided = store.elide_until(&mut messages, before, before);

        assert_eq!(elided, 1);
        let HarnessMessage::ToolResult { content, .. } = &messages[1] else {
            unreachable!()
        };
        assert!(content.contains("latest completion"));
    }

    #[test]
    fn observation_text_prefers_the_text_field() {
        let value = serde_json::json!({"text": "1:1 C4 1 96", "count": 1});
        assert_eq!(observation_text(&value), "1:1 C4 1 96\n{\"count\":1}");
    }

    #[test]
    fn degenerate_tails_are_removed_and_normal_text_is_kept() {
        let looped = format!("Done.{}", "🎵🎶🎼".repeat(40));
        assert_eq!(strip_degenerate_repetition(&looped), "Done.");
        assert_eq!(strip_degenerate_repetition("Done!!!"), "Done!!!");
        assert_eq!(strip_degenerate_repetition("ok"), "ok");
    }

    #[test]
    fn budget_reserves_output_and_margin() {
        let budget = ContextBudget {
            context_tokens: 65_536,
        };
        assert_eq!(budget.input_limit(), 65_536 - 8_192 - 2_048);
        assert!(budget.elide_threshold() < budget.input_limit());
    }

    #[test]
    fn conversation_estimate_includes_provider_echo() {
        let plain = vec![HarnessMessage::Assistant {
            text: String::new(),
            tool_calls: Vec::new(),
            provider_echo: None,
        }];
        let signed = vec![HarnessMessage::Assistant {
            text: String::new(),
            tool_calls: Vec::new(),
            provider_echo: Some(
                serde_json::json!({"_gemini_provider_parts":[{"thoughtSignature":"s".repeat(300)}]}),
            ),
        }];
        assert!(conversation_tokens(&signed) > conversation_tokens(&plain));
    }

    #[test]
    fn extracts_ollama_context_length_from_show_output() {
        let value = serde_json::json!({
            "parameters": "temperature 0.7\nnum_ctx 65536\n",
            "model_info": {"llama.context_length": 32768}
        });
        assert_eq!(ollama_context_length_from_value(&value), Some(65_536));
        let value = serde_json::json!({"model_info":{"llama.context_length":32768}});
        assert_eq!(ollama_context_length_from_value(&value), Some(32_768));
    }

    #[test]
    fn extracts_gemini_input_limit() {
        assert_eq!(
            gemini_input_limit(&serde_json::json!({"inputTokenLimit":1_000_000})),
            Some(1_000_000)
        );
        assert_eq!(
            gemini_input_limit(&serde_json::json!({"outputTokenLimit":8192})),
            None
        );
    }

    #[test]
    fn gemini_context_lookup_keeps_credentials_on_the_fixed_origin() {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let secret = crate::secrets::RedactedSecret("test-key".into());
        let request = gemini_model_info_request(
            &client,
            "https://attacker.example",
            "models/gemini-test",
            Some(&secret),
        )
        .unwrap()
        .build()
        .unwrap();
        assert_eq!(
            request.url().host_str(),
            Some("generativelanguage.googleapis.com")
        );
        assert_eq!(request.url().path(), "/v1beta/models/gemini-test");
        assert_eq!(request.headers()["x-goog-api-key"], "test-key");
    }

    #[test]
    fn local_context_queries_require_loopback_endpoints() {
        assert!(
            crate::ai_provider::validate_endpoint("http://127.0.0.1:11434", false, false, true)
                .is_ok()
        );
        assert!(
            crate::ai_provider::validate_endpoint("https://models.example", false, false, true)
                .is_err()
        );
    }
}
