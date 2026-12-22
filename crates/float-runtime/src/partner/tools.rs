//! Partner's local tools and search over the complete shared catalog.

use crate::ai_tools::ToolSpec;
use serde_json::{Value, json};

/// Shared music operations visible from the start of every run.
pub(crate) const INITIAL_SHARED_TOOLS: &[&str] = &[
    "undo",
    "redo",
    "execute_commands",
    "propose_commands",
    "get_command_schema",
    "adopt_draft",
    "get_import_status",
    "get_agent_tool_schema",
    "project_summary",
    "inspect_track",
    "read_notes",
    "list_sounds",
    "create_midi_part",
    "write_notes",
    "set_track_mix",
    "set_instrument",
    "add_effect",
    "set_effect_params",
    "list_plugin_presets",
    "load_plugin_preset",
    "search_plugin_sounds",
    "get_plugin_sound",
    "get_plugin_sound_capture_status",
    "search_loop_library",
    "get_loop_library_index_status",
    "inspect_loop_library_item",
    "refresh_loop_library_index",
    "reanalyze_loop_library",
    "load_plugin_sound",
];

pub(crate) const MUSIC_EDIT_TOOLS: &[&str] = &[
    "create_midi_part",
    "write_notes",
    "set_track_mix",
    "set_instrument",
    "add_effect",
    "set_effect_params",
];

/// Specifications of the harness tools available in this run.
pub(crate) fn harness_tool_specs() -> Vec<ToolSpec> {
    vec![
        spec(
            "update_plan",
            "Record a concise 1-12 step plan in the user's language and the status of each step. Include an optional short user-facing summary in the user's language explaining the musical decision or next action; never include private reasoning or hidden thoughts.",
            json!({"type":"object","properties":{
                "summary":{"type":"string","minLength":1,"maxLength":300,"description":"Optional public-facing decision/action summary in the user's language. Never private reasoning."},
                "steps":{"type":"array","minItems":1,"maxItems":12,"items":{"type":"object","properties":{
                    "text":{"type":"string","minLength":1,"maxLength":200},
                    "status":{"type":"string","enum":["pending","in_progress","done","blocked"]}
                },"required":["text","status"]}}
            },"required":["steps"]}),
        ),
        spec(
            "find_tools",
            "Search more operations by purpose (for example 'automation', 'tempo', 'move clip', 'recording', 'export', 'raw command schema'). Matching operations become callable from the next turn.",
            json!({"type":"object","properties":{
                "query":{"type":"string","description":"What you want to do, in English keywords."}
            },"required":["query"]}),
        ),
        spec(
            "read_skill",
            "Read a production Skill (composition, arrangement, sound-selection, evaluation, mixing, delivery) for workflow guidance.",
            json!({"type":"object","properties":{
                "skill_id":{"type":"string"}
            },"required":["skill_id"]}),
        ),
        spec(
            "read_observation",
            "Read an earlier tool result again by its obs# id when it was elided to save context. Use offset to continue reading a long result.",
            json!({"type":"object","properties":{
                "id":{"type":"integer"},
                "offset":{"type":"integer","description":"Character offset to start from (default 0)."}
            },"required":["id"]}),
        ),
        spec(
            "measure_mix",
            "Render and measure the current full mix (or one track alone) over a bar range: loudness (LUFS), true peak, band energy, silence and clipping. Use it to check edits.",
            json!({"type":"object","properties":{
                "bars":{"type":"string","description":"Bar range such as '1-8'. Omit for the whole song (up to the render limit)."},
                "track":{"type":"string","description":"Optional track name or short id to render alone."}
            }}),
        ),
    ]
}

/// Specification of the raw-command tool, included in every run's initial schema.
/// It is a harness tool rather than a shared catalog operation, so catalog search
/// must not determine whether the model can call it.
pub(crate) fn edit_commands_spec() -> ToolSpec {
    spec(
        "edit_commands",
        "Apply raw Core Commands for edits the music tools do not cover. get_command_schema describes the payloads. All commands apply together or not at all.",
        json!({"type":"object","properties":{
            "label":{"type":"string","description":"Short description of the change."},
            "commands":{"type":"array","items":{"type":"object","properties":{
                "kind":{"type":"string"},
                "payload":{"type":"object"}
            },"required":["kind","payload"]}}
        },"required":["label","commands"]}),
    )
}

fn spec(name: &str, description: &str, parameters: Value) -> ToolSpec {
    ToolSpec {
        name: name.to_owned(),
        description: description.to_owned(),
        parameters,
    }
}

/// Converts a shared operation description into a tool specification.
pub(crate) fn shared_tool_spec(tool: &float_tools::AgentToolDescription) -> ToolSpec {
    ToolSpec {
        name: tool.method.clone(),
        description: match tool.method.as_str() {
            "adopt_draft" => {
                "Commit a validated candidate at its base revision, including irreversible edits."
                    .into()
            }
            _ => tool.description.clone(),
        },
        parameters: tool.parameters.clone(),
    }
}

/// Translates common Japanese production terms into English search keywords so
/// `find_tools` works even when a model writes a Japanese query.
fn expand_japanese_query_keywords(query: &str) -> Vec<&'static str> {
    const SYNONYMS: &[(&str, &[&str])] = &[
        ("テンポ", &["tempo", "bpm"]),
        ("拍子", &["meter", "signature"]),
        ("録音", &["record", "recording", "arm", "inject"]),
        ("書き出し", &["export", "render"]),
        ("エクスポート", &["export", "render"]),
        ("読み込み", &["import", "load"]),
        ("インポート", &["import", "media"]),
        ("履歴", &["history"]),
        ("オートメーション", &["automation"]),
        (
            "サンプラー",
            &["sampler", "sample", "factory", "instrument"],
        ),
        ("ドラム", &["drum", "kit"]),
        ("プリセット", &["preset", "plugin", "factory"]),
        ("スキーマ", &["schema", "command"]),
        ("マーカー", &["marker"]),
        ("セクション", &["marker", "section"]),
        ("ループ", &["loop", "transport"]),
        ("再生", &["play", "transport"]),
        ("停止", &["stop", "transport"]),
        ("分割", &["split", "clip"]),
        ("移動", &["move", "clip"]),
        ("削除", &["delete", "remove"]),
    ];
    let mut extras = Vec::new();
    for (ja, en_words) in SYNONYMS {
        if query.contains(ja) {
            extras.extend_from_slice(en_words);
        }
    }
    extras
}

/// Ranks catalog entries for a `find_tools` query by word overlap with their
/// name and description. Returns at most `limit` matches, best first.
pub(crate) fn search_tools<'a>(
    query: &str,
    catalog: &'a [float_tools::AgentToolDescription],
    limit: usize,
) -> Vec<&'a float_tools::AgentToolDescription> {
    if limit == 0 {
        return Vec::new();
    }
    // An exact operation request must not be crowded out by schema readers or
    // unrelated operations sharing words such as "track" and "load".
    if let Some(tool) = catalog.iter().find(|tool| tool.method == query.trim()) {
        return vec![tool];
    }
    let normalized_query = query.to_lowercase();
    let local_samples = [
        "registered sample",
        "local sample",
        "samples",
        "oneshot",
        "one-shot",
        "one shot",
        "サンプル",
        "ワンショット",
    ]
    .iter()
    .any(|keyword| normalized_query.contains(keyword));
    let mut words = query
        .to_lowercase()
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| word.len() >= 3)
        .map(|word| word.trim_end_matches('s').to_owned())
        .collect::<Vec<_>>();
    for extra in expand_japanese_query_keywords(query) {
        let normalized = extra.trim_end_matches('s').to_owned();
        if !words.contains(&normalized) {
            words.push(normalized);
        }
    }
    if words.is_empty() {
        return Vec::new();
    }
    let mut scored = catalog
        .iter()
        .filter_map(|tool| {
            let name = tool.method.to_lowercase();
            let description = tool.description.to_lowercase();
            let workflow_score = if local_samples {
                match tool.method.as_str() {
                    "search_loop_library" => 25,
                    "inspect_loop_library_item" => 24,
                    "load_loop_into_track" => 23,
                    "get_import_status" => 22,
                    "get_loop_library_index_status" => 21,
                    _ => 0,
                }
            } else {
                0
            };
            let score = workflow_score
                + words
                    .iter()
                    .map(|word| {
                        usize::from(name.contains(word.as_str())) * 3
                            + usize::from(description.contains(word.as_str()))
                    })
                    .sum::<usize>();
            (score > 0).then_some((score, tool))
        })
        .collect::<Vec<_>>();
    scored.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then(left.1.method.cmp(&right.1.method))
    });
    scored
        .into_iter()
        .take(limit)
        .map(|(_, tool)| tool)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(method: &str, description: &str) -> float_tools::AgentToolDescription {
        float_tools::AgentToolDescription {
            method: method.into(),
            description: description.into(),
            parameters: json!({"type":"object"}),
        }
    }

    #[test]
    fn retired_preference_tool_is_not_offered() {
        let names = harness_tool_specs()
            .into_iter()
            .map(|spec| spec.name)
            .collect::<Vec<_>>();
        assert!(!names.iter().any(|name| name == "remember_preference"));
        assert!(!INITIAL_SHARED_TOOLS.contains(&"remember_preference"));
    }

    #[test]
    fn search_prefers_name_matches_without_hiding_commands() {
        let catalog = vec![
            tool("set_tempo_map", "Change tempo"),
            tool("start_recording", "Record audio or MIDI from an input"),
            tool("execute_commands", "Commit a tempo command batch"),
            tool("export_audio", "Render the song to a file"),
        ];
        let found = search_tools("tempo", &catalog, 5)
            .into_iter()
            .map(|tool| tool.method.as_str())
            .collect::<Vec<_>>();
        assert_eq!(found, ["set_tempo_map", "execute_commands"]);
        assert_eq!(
            search_tools("recordings", &catalog, 5)[0].method,
            "start_recording"
        );
        assert_eq!(
            search_tools("テンポ", &catalog, 5)[0].method,
            "set_tempo_map"
        );
        assert_eq!(
            search_tools("録音", &catalog, 5)[0].method,
            "start_recording"
        );
        assert!(search_tools("a", &catalog, 5).is_empty());
    }

    #[test]
    fn captured_sound_operations_are_shared_from_the_start() {
        for method in [
            "search_plugin_sounds",
            "get_plugin_sound",
            "get_plugin_sound_capture_status",
            "load_plugin_sound",
        ] {
            assert!(INITIAL_SHARED_TOOLS.contains(&method), "{method}");
        }
    }

    #[test]
    fn loop_index_refresh_is_shared() {
        let method = "refresh_loop_library_index";
        assert!(INITIAL_SHARED_TOOLS.contains(&method));
    }

    #[test]
    fn harness_tool_specs_use_the_weak_schema_subset() {
        for spec in harness_tool_specs()
            .iter()
            .chain([edit_commands_spec()].iter())
        {
            let text = spec.parameters.to_string();
            for keyword in ["$ref", "oneOf", "anyOf", "const", "minimum", "maximum"] {
                assert!(!text.contains(keyword), "{} uses {keyword}", spec.name);
            }
        }
    }
}
