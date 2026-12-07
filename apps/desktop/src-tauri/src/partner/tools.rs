//! Tool sets of the Partner loop (ADR-0110 "ツールの構成").
//!
//! Harness tools (finish, ask_user, plan, search, observations, measurement)
//! are handled by the loop itself. Every other tool is a shared operation
//! from the common Agent API, exposed natively with its own schema.

use crate::ai_tools::ToolSpec;
use serde_json::{Value, json};

/// Tools implemented by the loop.
pub(crate) const HARNESS_TOOLS: &[&str] = &[
    "finish",
    "ask_user",
    "update_plan",
    "find_tools",
    "read_skill",
    "read_observation",
    "measure_mix",
    "edit_commands",
    "remember_preference",
];

/// Shared music operations visible from the start of every run.
pub(crate) const INITIAL_SHARED_TOOLS: &[&str] = &[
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

/// Music operations that change the project. In Draft mode the loop compiles
/// them against the Draft project instead of committing.
pub(crate) const MUSIC_EDIT_TOOLS: &[&str] = &[
    "create_midi_part",
    "write_notes",
    "set_track_mix",
    "set_instrument",
    "add_effect",
    "set_effect_params",
];

/// Music operations that only read project state.
pub(crate) const MUSIC_READ_TOOLS: &[&str] = &[
    "project_summary",
    "inspect_track",
    "read_notes",
    "list_sounds",
];

/// Shared operations the Partner never sees.
///
/// - Superseded by harness tools, which keep the loop's bookkeeping.
/// - Approval and history moves: a destructive change needs the user's own
///   approval of the exact content, so the model may neither obtain nor
///   consume a confirmation receipt, nor adopt a Draft or move history.
const HIDDEN_SHARED_TOOLS: &[&str] = &[
    "get_agent_tools",
    "list_production_skills",
    "read_production_skill",
    "create_production_session",
    "propose_commands",
    "execute_commands",
    "request_draft_confirmation",
    "confirm_draft",
    "request_history_confirmation",
    "confirm_history",
    "adopt_draft",
    "reject_draft",
    "undo",
    "redo",
];

/// Shared operations that use app-level catalogs, schemas, or configured sound
/// libraries without reading or changing the current project, so they are
/// equally safe in Draft mode.
const DRAFT_SAFE_OPERATIONS: &[&str] = &[
    "get_command_schema",
    "get_agent_tool_schema",
    "get_capabilities",
    "get_factory_instrument_catalog",
    "get_plugin_catalog",
    "get_plugin_scan_status",
    "search_plugin_sounds",
    "get_plugin_sound",
    "get_plugin_sound_capture_status",
    // Refreshes only the derived, app-owned loop index; it never edits project
    // state or the user's source audio files.
    "refresh_loop_library_index",
    "reanalyze_loop_library",
    // Searches and inspects the configured library without changing the
    // current project or its source files.
    "search_loop_library",
    "get_loop_library_index_status",
    "inspect_loop_library_item",
];

/// Prefixes of shared operations that never change the project or files.
const READ_ONLY_PREFIXES: &[&str] = &[
    "get_",
    "list_",
    "read_",
    "analyze_",
    "render_",
    "compare_",
    "explain_",
    "query_",
    "semantic_",
    "estimate_",
    "select_",
    "recording_inputs",
    "output_devices",
];

/// Whether a shared operation may run while the run builds a Draft. Reads of
/// project state are excluded: they would see the committed project, not the
/// Draft. The music read tools and measure_mix read the Draft instead.
pub(crate) fn allowed_in_draft_mode(method: &str) -> bool {
    MUSIC_EDIT_TOOLS.contains(&method)
        || MUSIC_READ_TOOLS.contains(&method)
        || DRAFT_SAFE_OPERATIONS.contains(&method)
}

/// Whether a shared operation avoids project edits and user-source-file changes.
pub(crate) fn is_read_only(method: &str) -> bool {
    MUSIC_READ_TOOLS.contains(&method)
        || DRAFT_SAFE_OPERATIONS.contains(&method)
        || READ_ONLY_PREFIXES
            .iter()
            .any(|prefix| method.starts_with(prefix))
}

/// Specifications of the harness tools available in this run.
pub(crate) fn harness_tool_specs(include_memory: bool) -> Vec<ToolSpec> {
    let mut specs = vec![
        spec(
            "finish",
            "End the request. Call it when the work is done or cannot continue. The harness verifies edits before reporting, so describe what you did and anything you could not do.",
            json!({"type":"object","properties":{
                "message":{"type":"string","description":"Final reply to the user, in the user's language."},
                "sample_decision":{"type":"object","description":"Required only when the route requires registered-sample consideration. Cite actual search/inspection evidence; never invent an ID or a reason without considering candidates.","properties":{
                    "choice":{"type":"string","enum":["adopted","not_adopted","empty","unavailable"]},
                    "candidate_id":{"type":"string"},
                    "reason":{"type":"string"}
                },"required":["choice","reason"]},
                "outcome":{"type":"string","enum":["complete","no_change"],"description":"Use no_change only when the harness-verified conditional project-state guard is true. The harness supplies the explanation."}
            },"required":["message"]}),
        ),
        spec(
            "ask_user",
            "Stop and ask the user one question when information that blocks the work is missing. Do not use it for confirmations the user already gave.",
            json!({"type":"object","properties":{
                "question":{"type":"string","description":"One concise question in the user's language."}
            },"required":["question"]}),
        ),
        spec(
            "update_plan",
            "Record a concise 1-12 step plan in the user's language and the status of each step. Include an optional short user-facing summary in the user's language explaining the musical decision or next action; never include private reasoning or hidden thoughts. The plan is shown back to you every turn.",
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
    ];
    if include_memory {
        specs.push(spec(
            "remember_preference",
            "Propose remembering a lasting preference the user stated in this conversation (for example 'I always want drier drums'). The user approves it later; nothing is remembered without approval.",
            json!({"type":"object","properties":{
                "text":{"type":"string","description":"The preference as one short sentence."},
                "scope":{"type":"string","enum":["global","project"]},
                "evidence":{"type":"string","description":"An exact excerpt of the user's own message that states it."}
            },"required":["text","scope","evidence"]}),
        ));
    }
    specs
}

/// Specification of the raw-command tool, included in every run's initial schema.
/// It is a harness tool rather than a shared catalog operation, so catalog search
/// must not determine whether the model can call it.
pub(crate) fn edit_commands_spec() -> ToolSpec {
    spec(
        "edit_commands",
        "Apply raw Core Commands for edits the music tools do not cover. Fetch each kind's exact payload with get_command_schema first. All commands apply together or not at all.",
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
        description: tool.description.clone(),
        parameters: tool.parameters.clone(),
    }
}

/// Whether the Partner may see this shared operation at all.
pub(crate) fn visible_shared_tool(method: &str) -> bool {
    !HIDDEN_SHARED_TOOLS.contains(&method) && !HARNESS_TOOLS.contains(&method)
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
    if let Some(tool) = catalog
        .iter()
        .find(|tool| tool.method == query.trim() && visible_shared_tool(&tool.method))
    {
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
        .filter(|tool| visible_shared_tool(&tool.method))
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
    fn search_prefers_name_matches_and_hides_internal_operations() {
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
        assert_eq!(found, ["set_tempo_map"]);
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
    fn draft_mode_allows_reads_and_music_edits_only() {
        assert!(allowed_in_draft_mode("write_notes"));
        assert!(allowed_in_draft_mode("get_command_schema"));
        assert!(
            !allowed_in_draft_mode("get_track_detail"),
            "would read the committed project"
        );
        assert!(!allowed_in_draft_mode("compare_preview"));
        assert!(!allowed_in_draft_mode("start_recording"));
        assert!(!allowed_in_draft_mode("export_audio"));
        assert!(!allowed_in_draft_mode("export_midi"));
        assert!(!is_read_only("export_midi"));
        assert!(visible_shared_tool("export_midi"));
        assert!(!allowed_in_draft_mode("load_factory_instrument"));
        assert!(allowed_in_draft_mode("search_plugin_sounds"));
        assert!(allowed_in_draft_mode("get_plugin_sound"));
        assert!(allowed_in_draft_mode("get_plugin_sound_capture_status"));
        assert!(allowed_in_draft_mode("refresh_loop_library_index"));
        assert!(allowed_in_draft_mode("search_loop_library"));
        assert!(allowed_in_draft_mode("get_loop_library_index_status"));
        assert!(allowed_in_draft_mode("inspect_loop_library_item"));
        assert!(!allowed_in_draft_mode("index_plugin_sounds"));
        assert!(!allowed_in_draft_mode("load_plugin_sound"));
    }

    #[test]
    fn approval_and_history_moves_are_never_visible_to_the_model() {
        for method in [
            "confirm_history",
            "confirm_draft",
            "request_draft_confirmation",
            "adopt_draft",
            "reject_draft",
            "undo",
        ] {
            assert!(!visible_shared_tool(method), "{method}");
        }
        assert!(is_read_only("get_track_detail"));
        assert!(is_read_only("search_plugin_sounds"));
        assert!(is_read_only("get_plugin_sound"));
        assert!(is_read_only("get_plugin_sound_capture_status"));
        assert!(is_read_only("refresh_loop_library_index"));
        assert!(is_read_only("search_loop_library"));
        assert!(is_read_only("get_loop_library_index_status"));
        assert!(is_read_only("inspect_loop_library_item"));
        assert!(!is_read_only("load_plugin_sound"));
        assert!(!is_read_only("index_plugin_sounds"));
        assert!(!allowed_in_draft_mode("index_plugin_sounds"));
        assert!(!is_read_only("import_media_new_track"));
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
            assert!(visible_shared_tool(method), "{method}");
        }
    }

    #[test]
    fn loop_index_refresh_is_shared_and_uses_the_safe_cache_permission() {
        let method = "refresh_loop_library_index";
        assert!(INITIAL_SHARED_TOOLS.contains(&method));
        assert!(visible_shared_tool(method));
        assert!(is_read_only(method));
        assert!(allowed_in_draft_mode(method));
    }

    #[test]
    fn harness_tool_specs_use_the_weak_schema_subset() {
        for spec in harness_tool_specs(true)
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
