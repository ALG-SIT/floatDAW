//! Reasoning-strength levels each built-in provider and model accepts, and
//! the request fields that carry the chosen level.
//!
//! The UI slider shows exactly [`ReasoningLevels::levels`]; nothing is
//! duplicated in the frontend. Every table below is taken from the vendors'
//! documentation (checked 2026-12-19) and lists only documented values:
//!
//! - OpenAI Responses `reasoning.effort`:
//!   <https://platform.openai.com/docs/guides/reasoning> and the model pages
//!   under <https://platform.openai.com/docs/models>.
//! - ChatGPT sign-in: the model list the sign-in endpoint returns carries each
//!   model's `supported_reasoning_levels` (Codex `ModelInfo`), so the levels
//!   are read from it at run time rather than copied here.
//! - Anthropic `output_config.effort` and `thinking`:
//!   <https://platform.claude.com/docs/en/build-with-claude/effort> and
//!   <https://platform.claude.com/docs/en/build-with-claude/thinking>.
//! - Gemini `generationConfig.thinkingConfig.thinkingLevel`:
//!   <https://ai.google.dev/gemini-api/docs/thinking>.
//! - Ollama `think`: <https://docs.ollama.com/capabilities/thinking>; the
//!   accepted values come from the model's `/api/show` `thinking.values`.
//! - LM Studio Responses `reasoning.effort`:
//!   <https://lmstudio.ai/docs/developer/openai-compat/responses>.
//!
//! Models that are not listed get no slider and nothing is sent for them.

use crate::ai_provider::AiProviderKind;
use crate::ai_tools::PartnerEffort;
use serde_json::{Value, json};

/// Levels offered for one provider/model. An empty list means the model has
/// no reasoning control the app can send, so the UI hides the field.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReasoningLevels {
    /// Slider positions in ascending order: `off`, `on`, or graded levels.
    pub levels: Vec<String>,
    /// The position that applies when the user has not chosen one.
    pub default: Option<String>,
}

impl ReasoningLevels {
    fn new(levels: &[&str], default: Option<&str>) -> Self {
        Self {
            levels: levels.iter().map(|level| (*level).to_owned()).collect(),
            default: default.map(str::to_owned),
        }
    }

    fn has(&self, level: &str) -> bool {
        self.levels.iter().any(|candidate| candidate == level)
    }
}

/// What to send for a saved setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolved {
    /// Send no reasoning field; the model uses its own default.
    Default,
    /// Reasoning off.
    Off,
    /// Reasoning on without a level (Ollama booleans).
    On,
    /// A documented graded level.
    Level(PartnerEffort),
}

/// Providers whose saved `false` has always meant "off".
fn legacy_false_is_off(kind: &AiProviderKind) -> bool {
    matches!(kind, AiProviderKind::LmStudio | AiProviderKind::Ollama)
}

/// Maps the saved `partner_reasoning` / `partner_effort` pair to what is sent.
///
/// A legacy `true` means "enabled at the default level" and a legacy `false`
/// means off for local providers; neither is stored per model. `false` with a
/// level is the budget-recovery downgrade: off where possible, otherwise the
/// lowest accepted level.
pub fn resolve(
    kind: &AiProviderKind,
    levels: &ReasoningLevels,
    reasoning: bool,
    effort: Option<PartnerEffort>,
) -> Resolved {
    if levels.levels.is_empty() {
        return Resolved::Default;
    }
    match (reasoning, effort) {
        (_, Some(PartnerEffort::Off)) => {
            if levels.has("off") {
                Resolved::Off
            } else {
                Resolved::Default
            }
        }
        (false, Some(_)) => {
            if levels.has("off") {
                Resolved::Off
            } else {
                levels
                    .levels
                    .iter()
                    .find_map(|level| PartnerEffort::parse(level))
                    .map_or(Resolved::Default, Resolved::Level)
            }
        }
        (false, None) => {
            if legacy_false_is_off(kind) && levels.has("off") {
                Resolved::Off
            } else {
                Resolved::Default
            }
        }
        (true, Some(level)) => {
            if levels.has(level.as_str()) {
                Resolved::Level(level)
            } else {
                Resolved::Default
            }
        }
        (true, None) => {
            if levels.has("on") {
                Resolved::On
            } else {
                Resolved::Default
            }
        }
    }
}

/// [`resolve`] against the levels that need no network lookup.
pub fn resolve_static(
    kind: &AiProviderKind,
    model: &str,
    reasoning: bool,
    effort: Option<PartnerEffort>,
) -> Resolved {
    resolve(kind, &static_levels(kind, model), reasoning, effort)
}

/// Levels that need no network lookup. ChatGPT sign-in and Ollama are read
/// from the service itself ([`levels_from_chatgpt_model`],
/// [`levels_from_ollama_show`]).
pub fn static_levels(kind: &AiProviderKind, model: &str) -> ReasoningLevels {
    let id = model.trim().to_ascii_lowercase();
    let id = id.strip_prefix("models/").unwrap_or(&id);
    match kind {
        AiProviderKind::OpenAi => openai_levels(id),
        AiProviderKind::Anthropic => {
            anthropic_profile(id).map_or_else(Default::default, |p| p.levels())
        }
        AiProviderKind::Gemini => gemini_levels(id),
        AiProviderKind::LmStudio => lm_studio_levels(id),
        _ => ReasoningLevels::default(),
    }
}

/// OpenAI model pages: `gpt-6.3-astra` and `gpt-6.2-sol` accept low..max;
/// `gpt-6.1-terra` and `gpt-6-luna` add `none`; `gpt-5.5` accepts none..xhigh.
fn openai_levels(id: &str) -> ReasoningLevels {
    let graded = ["low", "medium", "high", "xhigh", "max"];
    if id.contains("gpt-6.3-astra") {
        // The model page documents no default effort.
        ReasoningLevels::new(&graded, None)
    } else if id.contains("gpt-6.2-sol") {
        ReasoningLevels::new(&graded, Some("medium"))
    } else if id.contains("gpt-6.1-terra") || id.contains("gpt-6-luna") {
        ReasoningLevels::new(
            &["off", "low", "medium", "high", "xhigh", "max"],
            Some("medium"),
        )
    } else if id.contains("gpt-5.5") {
        ReasoningLevels::new(&["off", "low", "medium", "high", "xhigh"], Some("medium"))
    } else {
        ReasoningLevels::default()
    }
}

/// The Gemini thinking table (`thinking_level` per model).
fn gemini_levels(id: &str) -> ReasoningLevels {
    let table: [(&str, &[&str], &str); 11] = [
        (
            "gemini-helium",
            &["minimal", "low", "medium", "high", "xhigh"],
            "high",
        ),
        ("gemini-4-neon", &["low", "medium", "high", "xhigh"], "high"),
        (
            "gemini-4-hydrogen",
            &["low", "medium", "high", "xhigh"],
            "high",
        ),
        ("gemini-4-carbon", &["low", "medium", "high"], "medium"),
        ("gemini-3.8-flash", &["low", "medium", "high"], "medium"),
        (
            "gemini-3.6-flash",
            &["minimal", "low", "medium", "high"],
            "medium",
        ),
        (
            "gemini-3.5-flash-lite",
            &["minimal", "low", "medium", "high"],
            "minimal",
        ),
        ("gemini-3.1-pro", &["low", "medium", "high"], "high"),
        (
            "gemini-3.1-flash-lite",
            &["minimal", "low", "medium", "high"],
            "minimal",
        ),
        (
            "gemini-3-flash",
            &["minimal", "low", "medium", "high"],
            "high",
        ),
        ("gemini-3-pro", &["low", "high"], "high"),
    ];
    if id.contains("image") {
        return ReasoningLevels::default();
    }
    table
        .iter()
        .find(|(prefix, _, _)| id.starts_with(prefix))
        .map_or_else(Default::default, |(_, levels, default)| {
            ReasoningLevels::new(levels, Some(default))
        })
}

/// LM Studio keeps its existing Responses `reasoning.effort` control for Qwen3
/// and gpt-oss (the model its documentation uses for `reasoning.effort`).
fn lm_studio_levels(id: &str) -> ReasoningLevels {
    let qwen3 = id
        .split(['/', '_', '-', ':'])
        .any(|part| part == "qwen3" || part.starts_with("qwen3."));
    if qwen3 {
        ReasoningLevels::new(&["off", "low", "medium", "high"], Some("off"))
    } else if id.contains("gpt-oss") {
        ReasoningLevels::new(&["low", "medium", "high"], Some("medium"))
    } else {
        ReasoningLevels::default()
    }
}

/// LM Studio Responses `reasoning.effort` for a saved setting. A listed model
/// gets the level its slider shows, so an untouched setting sends the model's
/// default. Other models keep the older on/off mapping.
pub fn lm_studio_effort(
    model: &str,
    reasoning: bool,
    effort: Option<PartnerEffort>,
) -> &'static str {
    let levels = lm_studio_levels(&model.to_ascii_lowercase());
    if levels.levels.is_empty() {
        return crate::ai_tools::response_effort(reasoning, effort);
    }
    let level = match resolve(&AiProviderKind::LmStudio, &levels, reasoning, effort) {
        Resolved::Off => PartnerEffort::Off,
        Resolved::Level(level) => level,
        Resolved::Default | Resolved::On => levels
            .default
            .as_deref()
            .and_then(PartnerEffort::parse)
            .unwrap_or(PartnerEffort::Medium),
    };
    match level {
        PartnerEffort::Off => "none",
        level => level.as_str(),
    }
}

#[test]
fn lm_studio_sends_the_level_the_slider_shows() {
    // gpt-oss has no off position: an untouched setting runs at its default.
    assert_eq!(
        lm_studio_effort("openai/gpt-oss-20b", false, None),
        "medium"
    );
    assert_eq!(lm_studio_effort("qwen/qwen3-30b", false, None), "none");
    assert_eq!(
        lm_studio_effort("qwen/qwen3-30b", true, Some(PartnerEffort::High)),
        "high"
    );
    assert_eq!(lm_studio_effort("some-model", false, None), "none");
}

/// Reads one entry of the ChatGPT sign-in model list (`supported_reasoning_levels`
/// and `default_reasoning_level`). Levels this app cannot send (such as
/// `ultra` or `persistent`) are left out.
pub fn levels_from_chatgpt_model(model: &Value) -> ReasoningLevels {
    let mut levels = Vec::new();
    for entry in model
        .get("supported_reasoning_levels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(effort) = entry
            .get("effort")
            .or(Some(entry))
            .and_then(Value::as_str)
            .and_then(PartnerEffort::parse)
        else {
            continue;
        };
        if !levels.iter().any(|level| level == effort.as_str()) {
            levels.push(effort.as_str().to_owned());
        }
    }
    levels.sort_by_key(|level| rank(level));
    let default = model
        .get("default_reasoning_level")
        .and_then(Value::as_str)
        .and_then(PartnerEffort::parse)
        .map(|effort| effort.as_str().to_owned())
        .filter(|default| levels.contains(default));
    ReasoningLevels { levels, default }
}

/// Reads Ollama's `/api/show` `thinking` object (`values`, `default`). Booleans
/// are on/off switches; strings are named levels the model accepts exactly.
/// Without it, a `thinking` capability means the plain on/off switch.
pub fn levels_from_ollama_show(show: &Value) -> ReasoningLevels {
    let Some(thinking) = show.get("thinking").filter(|value| value.is_object()) else {
        let capable = show
            .get("capabilities")
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(|item| item == "thinking"));
        return if capable {
            ReasoningLevels::new(&["off", "on"], Some("off"))
        } else {
            ReasoningLevels::default()
        };
    };
    let mut levels: Vec<String> = Vec::new();
    for value in thinking
        .get("values")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let level = match value {
            Value::Bool(false) => Some("off"),
            Value::Bool(true) => Some("on"),
            Value::String(name) => PartnerEffort::parse(name).map(PartnerEffort::as_str),
            _ => None,
        };
        if let Some(level) = level
            && !levels.iter().any(|existing| existing == level)
        {
            levels.push(level.to_owned());
        }
    }
    // One position is nothing to choose, and `[false]` means no thinking.
    if levels.len() < 2 {
        levels.clear();
    }
    levels.sort_by_key(|level| rank(level));
    ReasoningLevels {
        levels,
        // A saved `false` has always meant off for local models.
        default: Some("off".to_owned()),
    }
}

fn rank(level: &str) -> u8 {
    match level {
        "off" => 0,
        "on" => 1,
        "minimal" => 2,
        "low" => 3,
        "medium" => 4,
        "high" => 5,
        "xhigh" => 6,
        "max" => 7,
        _ => 8,
    }
}

/// `reasoning` object for an OpenAI Responses request (OpenAI API and ChatGPT
/// sign-in). `None` leaves the model's own default.
pub fn responses_reasoning(resolved: Resolved) -> Option<Value> {
    match resolved {
        Resolved::Off => Some(json!({"effort": "none"})),
        Resolved::Level(level) => Some(json!({"effort": level.as_str()})),
        Resolved::Default | Resolved::On => None,
    }
}

/// Gemini `generationConfig.thinkingConfig`. Thought summaries are requested
/// only while streaming; `thinkingLevel` is set when a level was chosen.
pub fn gemini_thinking_config(resolved: Resolved, streaming: bool) -> Option<Value> {
    let mut config = serde_json::Map::new();
    if streaming {
        config.insert("includeThoughts".to_owned(), json!(true));
    }
    if let Resolved::Level(level) = resolved {
        config.insert("thinkingLevel".to_owned(), json!(level.as_str()));
    }
    (!config.is_empty()).then_some(Value::Object(config))
}

/// Ollama `think`: boolean for on/off models, the exact level name otherwise.
pub fn ollama_think(resolved: Resolved) -> Option<Value> {
    match resolved {
        Resolved::Off => Some(json!(false)),
        Resolved::On => Some(json!(true)),
        Resolved::Level(level) => Some(json!(level.as_str())),
        Resolved::Default => None,
    }
}

/// How a Claude model is switched off, if it can be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AnthropicOff {
    /// `thinking: {"type":"disabled"}`.
    Disabled,
    /// `thinking: {"type":"between_tools"}` (Sonnet 5.5): no up-front thinking.
    BetweenTools,
    /// Thinking cannot be turned off.
    Never,
}

/// Documented thinking behaviour of the Claude models the app can drive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AnthropicProfile {
    levels: &'static [&'static str],
    default_level: &'static str,
    off: AnthropicOff,
    /// Thinking is off unless the request asks for it (Claude 4.6 to 4.8).
    off_by_default: bool,
}

impl AnthropicProfile {
    fn levels(self) -> ReasoningLevels {
        let mut levels = Vec::new();
        if self.off != AnthropicOff::Never {
            levels.push("off");
        }
        levels.extend_from_slice(self.levels);
        let default = if self.off_by_default {
            "off"
        } else {
            self.default_level
        };
        ReasoningLevels::new(&levels, Some(default))
    }
}

/// Parses `claude-<family>-<major>[-<minor>][-<date>]`. Claude 4.5 and older
/// (budgeted extended thinking only) are deliberately not covered.
fn anthropic_profile(id: &str) -> Option<AnthropicProfile> {
    const FIVE: &[&str] = &["low", "medium", "high", "xhigh", "max"];
    const SIX: &[&str] = &["low", "medium", "high", "max"];
    let mut parts = id.strip_prefix("claude-")?.split('-');
    let family = parts.next()?;
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts
        .next()
        .and_then(|part| (part.len() <= 2).then(|| part.parse().ok()).flatten())
        .unwrap_or(0);
    match (family, major, minor) {
        ("opus", 5, 0) => Some(AnthropicProfile {
            levels: FIVE,
            default_level: "high",
            off: AnthropicOff::Disabled,
            off_by_default: false,
        }),
        ("opus", 5, _) => Some(AnthropicProfile {
            levels: FIVE,
            default_level: "medium",
            off: AnthropicOff::Never,
            off_by_default: false,
        }),
        ("sonnet", 5, 0) => Some(AnthropicProfile {
            levels: FIVE,
            default_level: "high",
            off: AnthropicOff::Disabled,
            off_by_default: false,
        }),
        ("sonnet", 5, _) => Some(AnthropicProfile {
            levels: FIVE,
            default_level: "high",
            off: AnthropicOff::BetweenTools,
            off_by_default: false,
        }),
        ("haiku", 5, _) => Some(AnthropicProfile {
            levels: FIVE,
            default_level: "medium",
            off: AnthropicOff::Disabled,
            off_by_default: false,
        }),
        ("fable" | "mythos", 5, _) => Some(AnthropicProfile {
            levels: FIVE,
            default_level: "high",
            off: AnthropicOff::Never,
            off_by_default: false,
        }),
        ("opus", 4, 7 | 8) => Some(AnthropicProfile {
            levels: FIVE,
            default_level: "high",
            off: AnthropicOff::Disabled,
            off_by_default: true,
        }),
        ("opus" | "sonnet", 4, 6) => Some(AnthropicProfile {
            levels: SIX,
            default_level: "high",
            off: AnthropicOff::Disabled,
            off_by_default: true,
        }),
        _ => None,
    }
}

/// Fields an Anthropic Messages request needs for the chosen level.
#[derive(Clone, Debug, PartialEq)]
pub struct AnthropicControl {
    /// `thinking` request field, if one is sent.
    pub thinking: Option<Value>,
    /// `output_config.effort`, if one is sent.
    pub effort: Option<&'static str>,
}

/// Request fields for `model` and a resolved level. `None` means this model
/// has no documented control, so nothing is added.
pub fn anthropic_control(model: &str, resolved: Resolved) -> Option<AnthropicControl> {
    let id = model.trim().to_ascii_lowercase();
    let profile = anthropic_profile(&id)?;
    match resolved {
        Resolved::Default | Resolved::On => None,
        Resolved::Off => Some(AnthropicControl {
            thinking: match profile.off {
                AnthropicOff::Disabled => Some(json!({"type": "disabled"})),
                AnthropicOff::BetweenTools => Some(json!({"type": "between_tools"})),
                AnthropicOff::Never => None,
            },
            effort: None,
        }),
        Resolved::Level(level) => Some(AnthropicControl {
            // Adaptive thinking is explicit only where it is off by default;
            // `summarized` lets the panel show the thought summary.
            thinking: Some(json!({"type": "adaptive", "display": "summarized"})),
            effort: Some(level.as_str()),
        }),
    }
}

/// Output cap for a Messages request. The API requires `max_tokens`, and
/// thinking counts toward it, so it is set to the model's documented maximum
/// (128K for every Claude 4.6 and newer model above). Models without a profile
/// keep the 8192 that older builds sent: Claude Opus 4 and 4.1 reject more than 32K.
pub fn anthropic_max_tokens(model: &str) -> u32 {
    if anthropic_profile(&model.trim().to_ascii_lowercase()).is_some() {
        128_000
    } else {
        8192
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind() -> AiProviderKind {
        AiProviderKind::OpenAi
    }

    #[test]
    fn openai_levels_follow_the_model_pages() {
        let astra = static_levels(&kind(), "gpt-6.3-astra");
        assert_eq!(astra.levels, ["low", "medium", "high", "xhigh", "max"]);
        let luna = static_levels(&kind(), "gpt-6-luna");
        assert_eq!(luna.levels.first().map(String::as_str), Some("off"));
        assert_eq!(luna.default.as_deref(), Some("medium"));
        assert!(static_levels(&kind(), "gpt-4o").levels.is_empty());
    }

    #[test]
    fn resolved_levels_become_responses_effort() {
        let levels = static_levels(&kind(), "gpt-6-luna");
        let high = resolve(&kind(), &levels, true, Some(PartnerEffort::High));
        assert_eq!(responses_reasoning(high), Some(json!({"effort": "high"})));
        let off = resolve(&kind(), &levels, true, Some(PartnerEffort::Off));
        assert_eq!(responses_reasoning(off), Some(json!({"effort": "none"})));
        // A model that cannot switch off never receives `none`.
        let astra = static_levels(&kind(), "gpt-6.3-astra");
        let off = resolve(&kind(), &astra, true, Some(PartnerEffort::Off));
        assert_eq!(responses_reasoning(off), None);
        // The legacy `true` means the model's default.
        assert_eq!(resolve(&kind(), &levels, true, None), Resolved::Default);
        // Budget recovery drops to the lowest accepted level.
        let lowest = resolve(&kind(), &astra, false, Some(PartnerEffort::High));
        assert_eq!(lowest, Resolved::Level(PartnerEffort::Low));
    }

    #[test]
    fn legacy_false_is_off_only_for_local_providers() {
        let local = static_levels(&AiProviderKind::LmStudio, "qwen3-4b");
        assert_eq!(
            resolve(&AiProviderKind::LmStudio, &local, false, None),
            Resolved::Off
        );
        let cloud = static_levels(&kind(), "gpt-6-luna");
        assert_eq!(resolve(&kind(), &cloud, false, None), Resolved::Default);
    }

    #[test]
    fn anthropic_effort_and_thinking_follow_the_effort_page() {
        let sonnet = "claude-sonnet-5-5";
        let levels = static_levels(&AiProviderKind::Anthropic, sonnet);
        assert_eq!(levels.levels[0], "off");
        assert_eq!(levels.levels.last().map(String::as_str), Some("max"));
        let high = anthropic_control(sonnet, Resolved::Level(PartnerEffort::Xhigh)).unwrap();
        assert_eq!(high.effort, Some("xhigh"));
        assert_eq!(high.thinking.as_ref().unwrap()["type"], "adaptive");
        // Sonnet 5.5 is switched off with `between_tools`; `disabled` is a 400.
        let off = anthropic_control(sonnet, Resolved::Off).unwrap();
        assert_eq!(off.thinking, Some(json!({"type": "between_tools"})));
        let haiku = anthropic_control("claude-haiku-5-5", Resolved::Off).unwrap();
        assert_eq!(haiku.thinking, Some(json!({"type": "disabled"})));
        // Opus 5.5 cannot switch thinking off, so no `off` position exists.
        assert!(!static_levels(&AiProviderKind::Anthropic, "claude-opus-5-5").has("off"));
        // Older models without a documented effort control get nothing.
        assert!(
            static_levels(&AiProviderKind::Anthropic, "claude-haiku-4-5-20251001")
                .levels
                .is_empty()
        );
        assert_eq!(anthropic_max_tokens(sonnet), 128_000);
    }

    #[test]
    fn gemini_levels_and_config_follow_the_thinking_table() {
        let kind = AiProviderKind::Gemini;
        let levels = static_levels(&kind, "gemini-3-pro-preview");
        assert_eq!(levels.levels, ["low", "high"]);
        let resolved = resolve(&kind, &levels, true, Some(PartnerEffort::Low));
        assert_eq!(
            gemini_thinking_config(resolved, true),
            Some(json!({"includeThoughts": true, "thinkingLevel": "low"}))
        );
        assert_eq!(gemini_thinking_config(Resolved::Default, false), None);
        assert!(static_levels(&kind, "gemini-2.5-flash").levels.is_empty());
    }

    #[test]
    fn ollama_reads_exact_values_from_show() {
        let named = levels_from_ollama_show(
            &json!({"thinking": {"values": ["low", "medium", "high"], "default": "medium"}}),
        );
        assert_eq!(named.levels, ["low", "medium", "high"]);
        let switch = levels_from_ollama_show(&json!({"thinking": {"values": [true, false]}}));
        assert_eq!(switch.levels, ["off", "on"]);
        assert!(
            levels_from_ollama_show(&json!({"thinking": {"values": [false]}}))
                .levels
                .is_empty()
        );
        let legacy = levels_from_ollama_show(&json!({"capabilities": ["completion", "thinking"]}));
        assert_eq!(legacy.levels, ["off", "on"]);
        let kind = AiProviderKind::Ollama;
        assert_eq!(
            ollama_think(resolve(&kind, &switch, true, None)),
            Some(json!(true))
        );
        assert_eq!(
            ollama_think(resolve(&kind, &switch, false, None)),
            Some(json!(false))
        );
        assert_eq!(
            ollama_think(resolve(&kind, &named, true, Some(PartnerEffort::High))),
            Some(json!("high"))
        );
    }

    #[test]
    fn chatgpt_model_list_supplies_levels() {
        let levels = levels_from_chatgpt_model(&json!({
            "slug": "m",
            "default_reasoning_level": "medium",
            "supported_reasoning_levels": [
                {"effort": "high", "description": ""},
                {"effort": "low", "description": ""},
                {"effort": "medium", "description": ""},
                {"effort": "ultra", "description": ""}
            ]
        }));
        assert_eq!(levels.levels, ["low", "medium", "high"]);
        assert_eq!(levels.default.as_deref(), Some("medium"));
    }
}
