//! Loop tests with a scripted provider. Passing here does not mean a live
//! model succeeds; live checks run through `scripts/ai_partner_accept.py`.

use super::*;

#[test]
fn n01_new_material_rejects_existing_eight_to_twelve_notes_before_first_mutation() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    booted.facade.agent_call("create_midi_part".into(), json!({
        "name":"Lead", "instrument":"Float Synth", "bars":"1-4",
        "notes":"1:1 A4 1/2 70\n1:3 C5 1/2 70\n2:1 E5 1/2 70\n2:3 C5 1/2 70\n3:1 A4 1/2 70\n3:3 C5 1/2 70\n4:1 E5 1/2 70\n4:3 C5 1/2 70"
    })).unwrap();
    let before = booted.facade.query_state().unwrap();
    let before_json = serde_json::to_value(&before).unwrap();
    let facade = booted.facade.clone();
    let provider = ScriptedProvider::new(vec![
        call("write_notes", json!({"track":"Lead", "bars":"1-4", "mode":"replace_range",
            "notes":"1:1 C5 1/2 100\n1:2 E5 1/2 90\n1:3 G5 1 85\n2:1 F5 1/2 95\n2:2 D5 1/2 80\n2:3 B4 1 75\n3:1 C5 1/2 85\n3:2 E5 1/2 90\n3:3 G5 1 80\n4:1 A5 1/2 95\n4:2 G5 1/2 85\n4:3 E5 1 70"})),
        call("create_midi_part", json!({"name":"New Lead", "instrument":"Float Synth", "bars":"1-4", "notes":"1:1 C5 4 80\n2:1 E5 4 80\n3:1 G5 4 80\n4:1 E5 4 80"})),
        finish("Done"),
    ]).before_request(1, move || {
        let current = serde_json::to_value(facade.query_state().unwrap()).unwrap();
        assert_eq!(current["revision"], before_json["revision"], "denial must happen BEFORE the first mutation, not at run_end");
        assert_eq!(current["tracks"], before_json["tracks"]);
        assert_eq!(current["history"], before_json["history"]);
    });
    let mut route = serde_json::to_value(edit_route()).unwrap();
    route["existing_clip_edits_requested"] = json!(false);
    route["requires_new_track"] = json!(true);
    run_scripted_with_route(
        &booted.facade,
        &provider,
        "Float Synthだけで4小節の短いリードを作り、直接反映してください。サンプルやループの検索・追加は禁止です。",
        serde_json::from_value(route).unwrap(),
    );
    let requests = provider.requests.lock().unwrap();
    let feedback = format!("{:?}", requests[1].1);
    assert!(
        feedback.contains("preserve_existing_clips"),
        "specific executable intent denial required: {feedback}"
    );
    let after = serde_json::to_value(booted.facade.query_state().unwrap()).unwrap();
    let before = serde_json::to_value(before).unwrap();
    for track in before["tracks"].as_array().unwrap() {
        assert_eq!(
            after["tracks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["track_id"] == track["track_id"]),
            Some(track)
        );
    }
    assert_eq!(
        after["tracks"].as_array().unwrap().len(),
        before["tracks"].as_array().unwrap().len() + 1
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn new_material_rejects_ambiguous_existing_track_name_before_creation() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    booted
        .facade
        .agent_call(
            "create_midi_part".into(),
            json!({"name":"Lead","instrument":"Float Synth","bars":"1-4","notes":"1:1 A4 4 70"}),
        )
        .unwrap();
    let before = booted.facade.revision().unwrap();
    let facade = booted.facade.clone();
    let provider = ScriptedProvider::new(vec![
        call(
            "create_midi_part",
            json!({"name":"Lead","instrument":"Float Synth","bars":"1-4","notes":"1:1 C5 4 80"}),
        ),
        call("ask_user", json!({"question":"Stopped"})),
    ])
    .before_request(1, move || {
        assert_eq!(
            facade.revision().unwrap(),
            before,
            "same-name creation must be rejected before it can misdirect subsequent note tools"
        );
    });
    run_scripted_with_route(
        &booted.facade,
        &provider,
        "Create a new lead",
        RoutePlan {
            existing_clip_edits_requested: false,
            ..edit_route()
        },
    );
    let requests = provider.requests.lock().unwrap();
    assert!(format!("{:?}", requests[1].1).contains("distinct new name"));
    booted.runtime.close_session().unwrap();
}

#[test]
fn unmet_new_track_obligation_replans_before_terminal_instead_of_run_end_partial() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    booted
        .facade
        .agent_call(
            "create_midi_part".into(),
            json!({"name":"Bass","instrument":"Float Synth","bars":"1-4","notes":"1:1 C2 4 70"}),
        )
        .unwrap();
    let provider = ScriptedProvider::new(vec![
        call("set_track_mix", json!({"track":"Bass","gain_db":-2})),
        finish("All done"),
        call(
            "create_midi_part",
            json!({"name":"New Lead","instrument":"Float Synth","bars":"1-4","notes":"1:1 C5 4 70"}),
        ),
        finish("All done"),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Lower Bass and add a new Lead track",
        RoutePlan {
            requires_new_track: true,
            ..edit_route()
        },
    );
    assert_eq!(
        run_artifact(&result).status,
        "completed",
        "missing structural obligations must be offered for repair before terminal"
    );
    assert!(
        project_snapshot(&booted.facade)
            .tracks()
            .iter()
            .any(|t| t.name() == "New Lead")
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn prose_cannot_bypass_unmet_new_track_replanning() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    booted
        .facade
        .agent_call(
            "create_midi_part".into(),
            json!({"name":"Bass","instrument":"Float Synth","bars":"1-4","notes":"1:1 C2 4 70"}),
        )
        .unwrap();
    let provider = ScriptedProvider::new(vec![
        call("set_track_mix", json!({"track":"Bass","gain_db":-2})),
        prose("All done", None),
        call(
            "create_midi_part",
            json!({"name":"New Lead","instrument":"Float Synth","bars":"1-4","notes":"1:1 C5 4 70"}),
        ),
        finish("All done"),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Lower Bass and add a new Lead track",
        RoutePlan {
            requires_new_track: true,
            ..edit_route()
        },
    );
    assert_eq!(
        run_artifact(&result).status,
        "completed",
        "missing structural obligations must be offered for repair before terminal"
    );
    assert!(
        project_snapshot(&booted.facade)
            .tracks()
            .iter()
            .any(|t| t.name() == "New Lead")
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn moving_new_audio_off_unchanged_empty_source_verifies_only_retained_changes() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let wav = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../crates/float-engine/tests/golden/dry_fader_pan.wav");
    booted.facade.import_media_path(&wav).unwrap();
    let project = project_snapshot(&booted.facade);
    let source = project
        .tracks()
        .iter()
        .find(|t| t.kind() == float_core::TrackKind::Audio)
        .unwrap();
    let original_clip = &source.clips()[0];
    let source_id = float_core::TrackId::from_uuid(uuid::Uuid::new_v4());
    booted
        .facade
        .apply_batch(float_core::Batch::new(
            "Empty baseline source",
            vec![float_core::Command::AddTrack(float_core::AddTrack {
                id: source_id,
                kind: float_core::TrackKind::Audio,
                name: "Transit".into(),
            })],
        ))
        .unwrap();
    let new_clip = float_core::ClipId::from_uuid(uuid::Uuid::new_v4());
    let new_track = float_core::TrackId::from_uuid(uuid::Uuid::new_v4());
    let add = float_core::Command::AddClip(float_core::AddClip {
        track: source_id,
        clip: new_clip,
        placement: original_clip.placement,
        extent: original_clip.extent,
        content: original_clip.content.clone(),
    });
    let provider = ScriptedProvider::new(vec![
        call(
            "edit_commands",
            json!({"label":"Add audio", "commands":[add]}),
        ),
        call(
            "edit_commands",
            json!({"label":"Move new audio onto its own track","commands":[
                float_core::Command::AddTrack(float_core::AddTrack {id:new_track,kind:float_core::TrackKind::Audio,name:"New Audio".into()}),
                float_core::Command::MoveClip(float_core::MoveClip {clip:new_clip,to:original_clip.placement,track:Some(new_track)})
            ]}),
        ),
        finish("Done"),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Add new audio on a new track",
        RoutePlan {
            existing_clip_edits_requested: false,
            requires_new_track: true,
            ..edit_route()
        },
    );
    assert_eq!(
        run_artifact(&result).status,
        "completed",
        "{}",
        run_artifact(&result).content
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn clip_intent_allows_explicit_existing_and_mixed_edits_with_one_undo() {
    for mixed in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let booted = boot_for_test(directory.path());
        booted.facade.agent_call("create_midi_part".into(), json!({"name":"Lead", "instrument":"Float Synth", "bars":"1-4", "notes":"1:1 A4 4 70"})).unwrap();
        let before = serde_json::to_value(booted.facade.query_state().unwrap()).unwrap();
        let mut steps = vec![call(
            "write_notes",
            json!({"track":"Lead", "bars":"1-4", "mode":"replace_range", "notes":"1:1 C5 4 90\n2:1 E5 4 90"}),
        )];
        if mixed {
            steps.push(call("create_midi_part", json!({"name":"New Bass", "instrument":"Float Synth", "bars":"1-4", "notes":"1:1 C2 4 80"})));
        }
        steps.push(finish("Done"));
        let provider = ScriptedProvider::new(steps);
        let result = run_scripted_with_route(
            &booted.facade,
            &provider,
            if mixed {
                "Replace existing Lead notes and add a new Bass track"
            } else {
                "Replace the existing Lead notes"
            },
            RoutePlan {
                requires_new_track: mixed,
                existing_clip_edits_requested: true,
                ..edit_route()
            },
        );
        let after = serde_json::to_value(booted.facade.query_state().unwrap()).unwrap();
        assert_ne!(after["tracks"], before["tracks"]);
        assert_eq!(run_artifact(&result).status, "completed");
        booted.facade.undo(true).unwrap();
        let undone = serde_json::to_value(booted.facade.query_state().unwrap()).unwrap();
        assert_eq!(undone["tracks"], before["tracks"]);
        booted.runtime.close_session().unwrap();
    }
}

#[test]
fn clip_intent_raw_batch_cannot_partially_commit_tempo_before_clip_deletion_or_stage_it() {
    for draft in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let booted = boot_for_test(directory.path());
        booted.facade.agent_call("create_midi_part".into(), json!({"name":"Lead", "instrument":"Float Synth", "bars":"1-4", "notes":"1:1 A4 4 70"})).unwrap();
        let project = project_snapshot(&booted.facade);
        let track = project
            .tracks()
            .iter()
            .find(|t| t.name() == "Lead")
            .unwrap();
        let before = serde_json::to_value(booted.facade.query_state().unwrap()).unwrap();
        let facade = booted.facade.clone();
        let expected = before.clone();
        let provider = ScriptedProvider::new(vec![
            call("find_tools", json!({"query":"raw command schema"})),
            call(
                "edit_commands",
                json!({"label":"unauthorized arrangement", "commands":[
                    {"kind":"set_tempo", "payload":{"bpm":128.0}},
                    {"kind":"delete_clip", "payload":{"clip":track.clips()[0].id}}
                ]}),
            ),
            call("ask_user", json!({"question":"Stopped"})),
        ])
        .before_request(2, move || {
            let current = serde_json::to_value(facade.query_state().unwrap()).unwrap();
            assert_eq!(current["revision"], expected["revision"]);
            assert_eq!(current["tracks"], expected["tracks"]);
            assert_eq!(current["history"], expected["history"]);
        });
        run_scripted_with_route(
            &booted.facade,
            &provider,
            "Add a new melody",
            RoutePlan {
                existing_clip_edits_requested: false,
                draft_only: draft,
                ..edit_route()
            },
        );
        let requests = provider.requests.lock().unwrap();
        let feedback = format!("{:?}", requests[2].1);
        assert!(
            feedback.contains("preserve_existing_clips"),
            "must reach intent guard, not fail schema: {feedback}"
        );
        booted.runtime.close_session().unwrap();
    }
}

#[test]
fn sample_consideration_g01_n01_i01_do_not_require_unrelated_search() {
    for (prompt, instrument) in [
        ("Bass gain only minus 2 dB", None),
        (
            "Float Synth only; no sample search or additions",
            Some("Float Synth"),
        ),
        ("Create a soft bass using Float Synth", Some("Float Synth")),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let booted = boot_for_test(directory.path());
        booted.facade.agent_call("create_midi_part".into(), json!({"name":"Bass","instrument":"Float Synth","bars":"1-1","notes":"1:1 C2 1 60"})).unwrap();
        let edit = if let Some(instrument) = instrument {
            call(
                "create_midi_part",
                json!({"name":"New part","instrument":instrument,"bars":"1-1","notes":"1:1 C3 1 80"}),
            )
        } else {
            call("set_track_mix", json!({"track":"Bass","gain_change_db":-2}))
        };
        let provider = ScriptedProvider::new(vec![edit, finish("Done")]);
        let result = run_scripted_with_route(&booted.facade, &provider, prompt, edit_route());
        assert_eq!(provider.requests.lock().unwrap().len(), 2);
        assert!(result.response.text.contains("Done"));
        booted.runtime.close_session().unwrap();
    }
}

#[test]
fn filtered_sample_search_exposes_exact_unfiltered_continuation_before_edit_retry() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call(
            "search_loop_library",
            json!({"query":"dry lo-fi drums","limit":3,"filters":{"mood":"calm"}}),
        ),
        call("ask_user", json!({"question":"Stopped"})),
    ]);
    run_scripted_with_route(
        &booted.facade,
        &provider,
        "Create drums",
        RoutePlan {
            sample_consideration: true,
            ..edit_route()
        },
    );
    let requests = provider.requests.lock().unwrap();
    assert!(requests[1].1.iter().any(|m| matches!(m, HarnessMessage::ToolResult {name,content,is_error:false,..} if name == "search_loop_library" && content.contains("next_action") && content.contains("omit filters"))));
    booted.runtime.close_session().unwrap();
}

#[test]
fn sample_consideration_empty_library_is_grounded_and_prose_cannot_bypass() {
    for end in [finish("Skipped samples"), prose("Skipped samples", None)] {
        let directory = tempfile::tempdir().unwrap();
        let booted = boot_for_test(directory.path());
        let provider = ScriptedProvider::new(vec![
            call(
                "search_loop_library",
                json!({"query":"dry lo-fi drums","limit":3}),
            ),
            call(
                "create_midi_part",
                json!({"name":"Drums","instrument":"Float Drums","bars":"1-1","notes":"1:1 C2 1 80"}),
            ),
            end,
            call(
                "finish",
                json!({"message":"No registered candidates; used MIDI", "sample_decision":{"choice":"empty","reason":"The registered library search returned no candidates"}}),
            ),
        ]);
        let result = run_scripted_with_route(
            &booted.facade,
            &provider,
            "Create dry drums",
            RoutePlan {
                sample_consideration: true,
                ..edit_route()
            },
        );
        assert_eq!(provider.requests.lock().unwrap().len(), 4);
        assert!(result.response.text.contains("No registered candidates"));
        booted.runtime.close_session().unwrap();
    }
}

// Contract regressions use the typed route chosen by the intent classifier;
// these scripted calls are not live-model evaluation.
#[test]
fn sample_consideration_c01_a01_cannot_finish_with_midi_only_or_bare_excuse() {
    for prompt in [
        "Create a dry lo-fi drum groove and soft bass",
        "Add light shaker to the chorus",
    ] {
        let directory = tempfile::tempdir().unwrap();
        let booted = boot_for_test(directory.path());
        let mut value = serde_json::to_value(edit_route()).unwrap();
        value["sample_consideration"] = json!(true);
        let route: RoutePlan = serde_json::from_value(value).unwrap();
        let provider = ScriptedProvider::new(vec![
            call(
                "create_midi_part",
                json!({"name":"Groove","instrument":"Float Drums","bars":"1-1","notes":"1:1 C2 1 90"}),
            ),
            finish("Samples would not fit; done."),
            call(
                "ask_user",
                json!({"question":"Cannot inspect the library."}),
            ),
        ]);
        let result = run_scripted_with_route(&booted.facade, &provider, prompt, route);
        assert!(
            provider.requests.lock().unwrap().len() >= 3,
            "must reject an ungrounded completion"
        );
        assert_ne!(result.response.text, "Samples would not fit; done.");
        let requests = provider.requests.lock().unwrap();
        assert!(
            !requests[1].0.iter().any(|name| name == "create_midi_part"),
            "after a prerequisite rejection expose its missing operations, not the blocked edit"
        );
        assert!(
            requests[1]
                .0
                .iter()
                .any(|name| name == "search_loop_library")
        );
        assert!(
            requests[1]
                .0
                .iter()
                .any(|name| name == "inspect_loop_library_item")
        );
        booted.runtime.close_session().unwrap();
    }
}

use crate::ai_provider::{AiModelInfo, BoxFuture};
use crate::ai_tools::ToolChatResponse;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

#[test]
fn response_language_uses_the_bcp47_primary_subtag_case_insensitively() {
    assert!(response_language_is_japanese("ja"));
    assert!(response_language_is_japanese("JA-jp"));
    assert!(response_language_is_japanese("ja-JP"));
    assert!(!response_language_is_japanese("en"));
    assert!(!response_language_is_japanese("jafoo"));
}

/// Returns scripted responses in order and records every request.
/// Something done to the project before a given request, standing in for the
/// user editing while the Partner works.
type SideEffect = (usize, Box<dyn FnOnce() + Send>);

struct ScriptedProvider {
    responses: Mutex<VecDeque<Result<ToolChatResponse, String>>>,
    requests: Mutex<Vec<(Vec<String>, Vec<HarnessMessage>)>>,
    system_instructions: Mutex<Vec<String>>,
    reasoning_requests: Mutex<Vec<bool>>,
    summary_requests: Mutex<Vec<String>>,
    summary_error: bool,
    image_limit: usize,
    summary_incomplete_reason: Option<String>,
    side_effects: Mutex<Vec<SideEffect>>,
}

impl ScriptedProvider {
    fn new(responses: Vec<Result<ToolChatResponse, String>>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
            system_instructions: Mutex::new(Vec::new()),
            reasoning_requests: Mutex::new(Vec::new()),
            summary_requests: Mutex::new(Vec::new()),
            summary_error: false,
            image_limit: 0,
            summary_incomplete_reason: None,
            side_effects: Mutex::new(Vec::new()),
        }
    }

    fn before_request(self, index: usize, effect: impl FnOnce() + Send + 'static) -> Self {
        self.side_effects
            .lock()
            .unwrap()
            .push((index, Box::new(effect)));
        self
    }
}

impl AiProvider for ScriptedProvider {
    fn tool_image_limit<'a>(
        &'a self,
        _kind: &'a AiProviderKind,
        _endpoint: &'a str,
        _model: &'a str,
        _secret: Option<&'a RedactedSecret>,
        _timeout: Duration,
        _test_override: bool,
    ) -> BoxFuture<'a, usize> {
        Box::pin(async { self.image_limit })
    }

    fn list_models<'a>(
        &'a self,
        _kind: &'a AiProviderKind,
        _endpoint: &'a str,
        _secret: Option<&'a RedactedSecret>,
        _timeout: Duration,
        _allow_loopback_http_for_https: bool,
    ) -> BoxFuture<'a, Result<Vec<AiModelInfo>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn chat<'a>(
        &'a self,
        _kind: &'a AiProviderKind,
        _endpoint: &'a str,
        _model: &'a str,
        _secret: Option<&'a RedactedSecret>,
        _messages: &'a [AiChatRole],
        _system_instruction: Option<&'a str>,
        _schema: Option<Value>,
        _on_text_delta: Option<crate::ai_provider::TextDeltaCallback>,
        _timeout: Duration,
        _allow_loopback_http_for_https: bool,
    ) -> BoxFuture<'a, Result<crate::ai_provider::AiResponse, String>> {
        Box::pin(async { Err("plain chat is not used by the Partner harness".into()) })
    }

    fn chat_tools<'a>(
        &'a self,
        _kind: &'a AiProviderKind,
        _endpoint: &'a str,
        _model: &'a str,
        _secret: Option<&'a RedactedSecret>,
        request: ToolChatRequest<'a>,
        _timeout: Duration,
        allow_loopback_http_for_https: bool,
    ) -> BoxFuture<'a, Result<ToolChatResponse, String>> {
        assert!(
            !allow_loopback_http_for_https,
            "production must not enable mock endpoints"
        );
        if request.tools.is_empty() {
            assert!(!request.require_tool && request.on_stream.is_none());
            assert_eq!(request.system, context::SUMMARY_SYSTEM);
            let [HarnessMessage::User { content }] = request.messages else {
                panic!("Expected a single summary prompt");
            };
            self.summary_requests.lock().unwrap().push(content.clone());
            return Box::pin(async {
                if self.summary_error {
                    return Err("summary failed".into());
                }
                Ok(ToolChatResponse {
                    text: "Keep the drums dry".into(),
                    tool_calls: Vec::new(),
                    provider_echo: None,
                    telemetry: None,
                    recovered_from_text: false,
                    incomplete_reason: self.summary_incomplete_reason.clone(),
                })
            });
        }
        self.system_instructions
            .lock()
            .unwrap()
            .push(request.system.to_owned());
        self.reasoning_requests
            .lock()
            .unwrap()
            .push(request.reasoning);
        let index = {
            let mut requests = self.requests.lock().unwrap();
            requests.push((
                request.tools.iter().map(|tool| tool.name.clone()).collect(),
                request.messages.to_vec(),
            ));
            requests.len() - 1
        };
        let effect = {
            let mut effects = self.side_effects.lock().unwrap();
            effects
                .iter()
                .position(|(at, _)| *at == index)
                .map(|position| effects.remove(position).1)
        };
        if let Some(effect) = effect {
            effect();
        }
        let next = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| Err("scripted responses exhausted".into()));
        // Stream like a real provider: reasoning first, then the visible text.
        if let (Some(stream), Ok(response)) = (&request.on_stream, &next) {
            stream(crate::ai_tools::ToolStreamDelta::Thinking(format!(
                "thinking {index}"
            )));
            if !response.text.is_empty() {
                stream(crate::ai_tools::ToolStreamDelta::Text(
                    response.text.clone(),
                ));
            }
        }
        Box::pin(async move { next })
    }
}

fn call(name: &str, arguments: Value) -> Result<ToolChatResponse, String> {
    Ok(ToolChatResponse {
        text: String::new(),
        tool_calls: vec![ToolCall {
            id: format!("call-{name}-{}", uuid::Uuid::new_v4()),
            name: name.into(),
            arguments,
            provider_echo: None,
        }],
        provider_echo: None,
        telemetry: None,
        recovered_from_text: false,
        incomplete_reason: None,
    })
}

fn calls(calls: Vec<(&str, Value)>) -> Result<ToolChatResponse, String> {
    Ok(ToolChatResponse {
        text: String::new(),
        tool_calls: calls
            .into_iter()
            .map(|(name, arguments)| ToolCall {
                id: format!("call-{name}-{}", uuid::Uuid::new_v4()),
                name: name.into(),
                arguments,
                provider_echo: None,
            })
            .collect(),
        provider_echo: None,
        telemetry: None,
        recovered_from_text: false,
        incomplete_reason: None,
    })
}

fn finish(message: &str) -> Result<ToolChatResponse, String> {
    call("finish", json!({"message": message}))
}

fn prose(message: &str, provider_echo: Option<Value>) -> Result<ToolChatResponse, String> {
    Ok(ToolChatResponse {
        text: message.into(),
        tool_calls: Vec::new(),
        provider_echo,
        telemetry: None,
        recovered_from_text: false,
        incomplete_reason: None,
    })
}

fn boot_for_test(directory: &std::path::Path) -> crate::boot::BootedRuntime {
    boot_for_test_with_catalog(directory, None)
}

fn boot_for_test_with_catalog(
    directory: &std::path::Path,
    plugin_catalog: Option<crate::plugin_catalog::PluginCatalogManager>,
) -> crate::boot::BootedRuntime {
    crate::boot::boot_runtime(
        &crate::boot::BootOptions {
            project_dir: directory.join("partner-test.floatproj"),
            force_new: true,
            app_version: "partner-harness-test".into(),
            config_dir: directory.to_path_buf(),
            work_root: directory.join("work"),
            audio: crate::AudioMode::Null,
            plugin_catalog,
        },
        &crate::boot::NonInteractivePrompter {
            on_unclean: crate::boot::UncleanShutdownPolicy::Discard,
            on_backup: crate::boot::BackupPolicy::Abort,
        },
    )
    .unwrap()
}

fn edit_route() -> RoutePlan {
    RoutePlan {
        mode: crate::jev_router::ResponseMode::ProposeProjectEdit,
        project_summary: true,
        selection_detail: false,
        timeline_structure: true,
        plugin_catalog: false,
        action_catalog: true,
        command_schema: true,
        source: crate::jev_router::RouteSource::Llm,
        reason: "test_edit".into(),
        confidence: None,
        plan_required: false,
        audio_analysis: false,
        draft_only: false,
        remember_preference: false,
        requires_new_track: false,
        requires_new_clip: false,
        sample_consideration: false,
        existing_clip_edits_requested: true,
        no_change_guard: crate::jev_router::NoChangeGuard::Unconditional,
        response_language: "en".into(),
        plan_kind: crate::jev_router::RoutePlanKind::Mix,
    }
}

fn track_exists_guard(name: &str, expected: bool) -> crate::jev_router::NoChangeGuard {
    use crate::jev_router::{GuardExpr, GuardOperator, GuardValue, NoChangeGuard, ProjectFact};
    NoChangeGuard::Conditional {
        condition: GuardExpr::Compare {
            fact: ProjectFact::TrackExists { name: name.into() },
            operator: GuardOperator::Eq,
            value: GuardValue::Bool(expected),
        },
    }
}

#[test]
fn vision_partner_attaches_image_once_and_traces_only_numeric_summary() {
    let dir = tempfile::tempdir().unwrap();
    let booted = boot_for_test(dir.path());
    booted
        .facade
        .agent_call(
            "create_midi_part".into(),
            json!({"name":"Notes","instrument":"Float Synth","bars":"1-1","notes":"1:1 C4 1 96"}),
        )
        .unwrap();
    let mut provider = ScriptedProvider::new(vec![
        call("find_tools", json!({"query":"render_visual"})),
        call("render_visual", json!({"kind":"stems"})),
        call("project_summary", json!({})),
        finish("Done"),
    ]);
    provider.image_limit = 3;
    run_scripted(
        &booted.facade,
        &provider,
        "Show the arrangement",
        Some(dir.path()),
        CancellationToken::new(),
    );
    let requests = provider.requests.lock().unwrap();
    let attached: Vec<_> = requests
        .iter()
        .flat_map(|(_, messages)| messages.iter())
        .filter_map(|m| match m {
            HarnessMessage::ToolResult {
                name,
                content,
                image: Some(image),
                ..
            } if name == "render_visual" => Some((content, image)),
            _ => None,
        })
        .collect();
    assert_eq!(attached.len(), 1);
    assert!(attached[0].0.contains("rms_linear"));
    assert!(attached[0].1.bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    let trace_dir = dir.path().join("partner-traces");
    let trace = std::fs::read_dir(trace_dir)
        .unwrap()
        .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect::<String>();
    assert!(trace.contains("rms_linear"));
    assert!(!trace.contains("iVBORw0KGgo"));
    assert!(!trace.contains("137,80,78,71"));
    booted.runtime.close_session().unwrap();
}

#[test]
fn vision_partner_stop_releases_the_analysis_slot_during_a_render() {
    let dir = tempfile::tempdir().unwrap();
    let booted = boot_for_test(dir.path());
    for lane in 0..12 {
        let bar = if lane == 11 { 240 } else { 1 };
        booted
            .facade
            .agent_call(
                "create_midi_part".into(),
                json!({"name":format!("Lane {lane}"),"instrument":"Float Synth",
                "bars":format!("{bar}-{bar}"),"notes":format!("{bar}:1 C4 1 96")}),
            )
            .unwrap();
    }
    let provider = ScriptedProvider::new(vec![
        call("find_tools", json!({"query":"render_visual"})),
        call("render_visual", json!({"kind":"stems"})),
        finish("Done"),
    ]);
    let facade = &booted.facade;
    let cancellation = CancellationToken::new();
    let range = json!({"start_sample":0,"end_sample":128});
    let probe = || {
        facade.agent_call(
            "analyze_audio_bulk".into(),
            json!({
            "targets":[{"type":"range","range":range}],"kind":"diagnostics"}),
        )
    };
    probe().unwrap();
    let is_busy = |error: &crate::facade::DesktopError| {
        matches!(error, crate::facade::DesktopError::Tool(error)
            if error.details().get("reason") == Some(&json!("offline render is busy; retry later")))
    };
    let (observed_busy, released, result) = std::thread::scope(|scope| {
        let run_cancel = cancellation.clone();
        let worker = scope
            .spawn(|| run_scripted(facade, &provider, "Show the arrangement", None, run_cancel));
        let wait_for = |expected_busy| {
            let until = std::time::Instant::now() + Duration::from_secs(2);
            loop {
                let busy = match probe() {
                    Ok(_) => false,
                    Err(error) if is_busy(&error) => true,
                    Err(error) => panic!("unexpected probe error: {error:?}"),
                };
                if busy == expected_busy || std::time::Instant::now() >= until {
                    break busy == expected_busy;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        // Each probe briefly takes the analysis slot itself, and a render that
        // starts during a probe is refused as busy. Probe only after the model
        // has requested the render and the render has had time to take the slot.
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while provider.requests.lock().unwrap().len() < 2 {
            assert!(
                std::time::Instant::now() < until,
                "render was not requested"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(200));
        let observed_busy = wait_for(true);
        cancellation.cancel();
        let released = wait_for(false);
        (observed_busy, released, worker.join().unwrap())
    });
    assert!(
        observed_busy,
        "a real render must be holding the analysis slot before Stop"
    );
    assert!(
        released,
        "Stop did not release the analysis slot within two seconds"
    );
    assert_eq!(run_artifact(&result).status, "cancelled");
    booted.runtime.close_session().unwrap();
}

#[test]
fn vision_partner_text_only_result_stays_below_context_limit() {
    let dir = tempfile::tempdir().unwrap();
    let booted = boot_for_test(dir.path());
    booted
        .facade
        .agent_call(
            "create_midi_part".into(),
            json!({"name":"Notes","instrument":"Float Synth","bars":"1-1","notes":"1:1 C4 1 96"}),
        )
        .unwrap();
    let mut render = call("render_visual", json!({"kind":"stems"})).unwrap();
    render.telemetry = Some(crate::ai_provider::AiGenerationTelemetry {
        input_tokens: Some(20_600),
        output_tokens: None,
        reasoning_tokens: None,
        duration_ms: None,
        reasoning_mode: None,
        max_output_tokens: None,
        cap_applied: false,
    });
    let provider = ScriptedProvider::new(vec![
        call("find_tools", json!({"query":"render_visual"})),
        Ok(render),
        finish("Done"),
    ]);
    run_scripted(
        &booted.facade,
        &provider,
        "Show the arrangement",
        Some(dir.path()),
        CancellationToken::new(),
    );
    let requests = provider.requests.lock().unwrap();
    assert!(
        requests.len() >= 3,
        "numeric-only result must fit in the next model request"
    );
    assert!(
        requests[2]
            .1
            .iter()
            .any(|m| matches!(m, HarnessMessage::ToolResult {
        name, content, image: None, ..
    } if name == "render_visual" && content.contains("rms_linear")))
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn project_has_content_guard_ignores_empty_tracks_and_empty_midi_clips() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    assert_eq!(
        evaluate_no_change_guard(
            &project_has_content_guard(false),
            &project_snapshot(&booted.facade)
        )
        .unwrap(),
        Some(true)
    );

    add_midi_track(&booted.facade, "Empty track");
    assert_eq!(
        evaluate_no_change_guard(
            &project_has_content_guard(false),
            &project_snapshot(&booted.facade)
        )
        .unwrap(),
        Some(true)
    );

    booted
        .facade
        .agent_call(
            "create_midi_part".into(),
            json!({"name":"Empty MIDI","instrument":"Float Synth","bars":"1-1","notes":""}),
        )
        .unwrap();
    let empty_midi_project = project_snapshot(&booted.facade);
    let midi_clip = empty_midi_project
        .tracks()
        .iter()
        .find(|track| track.name() == "Empty MIDI")
        .unwrap()
        .clips()
        .first()
        .unwrap();
    let float_core::ClipContent::Midi(midi) = &midi_clip.content else {
        panic!("expected MIDI clip")
    };
    assert!(midi.notes.is_empty());
    assert_eq!(
        evaluate_no_change_guard(&project_has_content_guard(false), &empty_midi_project).unwrap(),
        Some(true)
    );

    booted
        .facade
        .agent_call(
            "create_midi_part".into(),
            json!({"name":"Notes","instrument":"Float Synth","bars":"1-1","notes":"1:1 C4 1 96"}),
        )
        .unwrap();
    assert_eq!(
        evaluate_no_change_guard(
            &project_has_content_guard(true),
            &project_snapshot(&booted.facade)
        )
        .unwrap(),
        Some(true)
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn project_has_content_guard_accepts_an_audio_clip() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let wav = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../crates/float-engine/tests/golden/dry_fader_pan.wav");
    booted.facade.import_media_path(&wav).unwrap();
    let project = project_snapshot(&booted.facade);
    assert!(project.tracks().iter().any(|track| {
        track
            .clips()
            .iter()
            .any(|clip| matches!(&clip.content, float_core::ClipContent::Audio(_)))
    }));
    assert_eq!(
        evaluate_no_change_guard(&project_has_content_guard(true), &project).unwrap(),
        Some(true)
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn track_guard_name_matching_uses_trimmed_case_insensitive_unambiguous_names() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    add_midi_track(&booted.facade, "Bass");
    let project = project_snapshot(&booted.facade);
    assert_eq!(
        evaluate_no_change_guard(&track_exists_guard(" bass ", true), &project).unwrap(),
        Some(true)
    );
    assert_eq!(
        evaluate_no_change_guard(&track_exists_guard("VOCAL", false), &project).unwrap(),
        Some(true)
    );
    add_midi_track(&booted.facade, "bass");
    assert_eq!(
        evaluate_no_change_guard(
            &track_exists_guard("Bass", true),
            &project_snapshot(&booted.facade)
        )
        .unwrap(),
        None
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn track_guard_name_matching_uses_the_edit_resolvers_unicode_lowercase_rule() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    add_midi_track(&booted.facade, "Δelta Трек");
    let project = project_snapshot(&booted.facade);
    assert_eq!(
        evaluate_no_change_guard(&track_exists_guard("δELTA трек", true), &project).unwrap(),
        Some(true)
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn effect_guard_reports_absent_track_false_but_ambiguous_track_unknown() {
    use crate::jev_router::{GuardExpr, GuardOperator, GuardValue, NoChangeGuard, ProjectFact};
    let guard = |track_name: &str| NoChangeGuard::Conditional {
        condition: GuardExpr::Compare {
            fact: ProjectFact::EffectExists {
                track_name: track_name.into(),
                plugin_id: "missing-plugin".into(),
            },
            operator: GuardOperator::Eq,
            value: GuardValue::Bool(false),
        },
    };
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    assert_eq!(
        evaluate_no_change_guard(&guard("Absent"), &project_snapshot(&booted.facade)).unwrap(),
        Some(true)
    );
    add_midi_track(&booted.facade, "Bass");
    add_midi_track(&booted.facade, "bass");
    assert_eq!(
        evaluate_no_change_guard(&guard("BASS"), &project_snapshot(&booted.facade)).unwrap(),
        None
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn effect_guard_matches_backend_qualified_plugin_ids() {
    use crate::jev_router::{GuardExpr, GuardOperator, GuardValue, NoChangeGuard, ProjectFact};
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    booted
        .facade
        .agent_call(
            "create_midi_part".into(),
            json!({
                "name": "Bass", "instrument": "Float Synth", "bars": "1-1", "notes": "1:1 C2 4 100"
            }),
        )
        .unwrap();
    booted
        .facade
        .agent_call(
            "add_effect".into(),
            json!({"track": "Bass", "effect": "reverb"}),
        )
        .unwrap();
    booted
        .facade
        .agent_call(
            "add_effect".into(),
            json!({"track": "Bass", "effect": "reverb"}),
        )
        .unwrap();
    let guard = |plugin_id: &str| NoChangeGuard::Conditional {
        condition: GuardExpr::Compare {
            fact: ProjectFact::EffectExists {
                track_name: "Bass".into(),
                plugin_id: plugin_id.into(),
            },
            operator: GuardOperator::Eq,
            value: GuardValue::Bool(true),
        },
    };
    let project = project_snapshot(&booted.facade);
    assert_eq!(
        evaluate_no_change_guard(&guard("builtin:float.reverb"), &project).unwrap(),
        Some(true)
    );
    assert_eq!(
        evaluate_no_change_guard(&guard("clap:float.reverb"), &project).unwrap(),
        Some(false)
    );
    assert_eq!(
        evaluate_no_change_guard(&guard("float.reverb"), &project).unwrap(),
        Some(true)
    );
    // Keep this a pure evaluator fixture: inserting an unavailable CLAP effect
    // through CommandBus correctly fails plug-in role validation.
    let tracks = project
        .tracks()
        .iter()
        .map(|track| {
            let mut chain = track.chain().to_vec();
            if track.name() == "Bass" {
                chain.push(float_core::EffectInstance::new(
                    float_core::InstanceId::from_uuid(uuid::Uuid::new_v4()),
                    float_core::PluginId {
                        backend: float_core::PluginBackendKind::Clap,
                        id: "float.reverb".into(),
                    },
                    "test-clap-reverb",
                    0,
                ));
            }
            float_core::Track::from_parts(
                track.id(),
                track.kind(),
                track.name(),
                track.clips().to_vec(),
                chain,
                track.automation().to_vec(),
                float_core::TrackMixState {
                    volume: track.volume(),
                    pan: track.pan(),
                    mute: track.mute(),
                    solo: track.solo(),
                },
            )
        })
        .collect();
    let project = float_core::Project::with_project_state(
        project.meta().clone(),
        tracks,
        project.mixer().clone(),
        project.pool().to_vec(),
        project.markers().to_vec(),
        project.creative_intents().to_vec(),
        project.loop_region(),
    )
    .unwrap();
    assert_eq!(
        evaluate_no_change_guard(&guard("builtin:float.reverb"), &project).unwrap(),
        Some(true)
    );
    assert_eq!(
        evaluate_no_change_guard(&guard("clap:float.reverb"), &project).unwrap(),
        Some(true)
    );
    assert_eq!(
        evaluate_no_change_guard(&guard("float.reverb"), &project).unwrap(),
        None,
        "a bare identifier is ambiguous when multiple backends provide it"
    );
    booted.runtime.close_session().unwrap();
}

fn project_has_content_guard(expected: bool) -> crate::jev_router::NoChangeGuard {
    use crate::jev_router::{GuardExpr, GuardOperator, GuardValue, NoChangeGuard, ProjectFact};
    NoChangeGuard::Conditional {
        condition: GuardExpr::Compare {
            fact: ProjectFact::ProjectHasContent,
            operator: GuardOperator::Eq,
            value: GuardValue::Bool(expected),
        },
    }
}

fn edit_route_with_plan() -> RoutePlan {
    RoutePlan {
        plan_required: true,
        ..edit_route()
    }
}

fn draft_route() -> RoutePlan {
    RoutePlan {
        draft_only: true,
        ..edit_route()
    }
}

fn run_scripted(
    facade: &crate::facade::DesktopFacade,
    provider: &ScriptedProvider,
    prompt: &str,
    config_dir: Option<&std::path::Path>,
    cancellation: CancellationToken,
) -> ChatAiResult {
    run_scoped(facade, provider, prompt, config_dir, cancellation, None)
}

fn run_scripted_with_route(
    facade: &crate::facade::DesktopFacade,
    provider: &ScriptedProvider,
    prompt: &str,
    route: RoutePlan,
) -> ChatAiResult {
    run_scripted_messages_with_route(
        facade,
        provider,
        vec![AiChatRole {
            role: "user".into(),
            content: prompt.into(),
        }],
        route,
    )
}

fn run_scripted_messages_with_route(
    facade: &crate::facade::DesktopFacade,
    provider: &ScriptedProvider,
    messages: Vec<AiChatRole>,
    route: RoutePlan,
) -> ChatAiResult {
    run_scripted_messages_with_route_and_config(facade, provider, messages, route, None)
}

fn run_scripted_messages_with_route_and_config(
    facade: &crate::facade::DesktopFacade,
    provider: &ScriptedProvider,
    messages: Vec<AiChatRole>,
    route: RoutePlan,
    config_dir: Option<&std::path::Path>,
) -> ChatAiResult {
    run_scripted_messages_with_route_and_timeout(
        facade,
        provider,
        messages,
        route,
        config_dir,
        Duration::from_secs(60),
    )
}

fn run_scripted_messages_with_route_and_timeout(
    facade: &crate::facade::DesktopFacade,
    provider: &ScriptedProvider,
    messages: Vec<AiChatRole>,
    route: RoutePlan,
    config_dir: Option<&std::path::Path>,
    timeout: Duration,
) -> ChatAiResult {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(run(
            facade,
            provider,
            AiProviderKind::Ollama,
            "http://localhost".into(),
            "test-model".into(),
            None,
            messages,
            timeout,
            CancellationToken::new(),
            route,
            None,
            None,
            None,
            None,
            PartnerEnvironment {
                config_dir: config_dir.map(std::path::Path::to_path_buf),
                ..PartnerEnvironment::default()
            },
        ))
        .unwrap()
}

fn read_only_route() -> RoutePlan {
    RoutePlan::conservative()
}

#[test]
fn compacts_old_history_and_continues_with_latest_request() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![finish("Continued successfully.")]);
    let old = "old verbose discussion ".repeat(2_500);
    let messages = [
        ("user", "Original goal"),
        ("assistant", old.as_str()),
        ("user", "Recent decision"),
        ("assistant", "Decision acknowledged"),
        ("user", "Continue the mix"),
    ]
    .into_iter()
    .map(|(role, content)| AiChatRole {
        role: role.into(),
        content: content.into(),
    })
    .collect();
    let result =
        run_scripted_messages_with_route(&booted.facade, &provider, messages, read_only_route());
    assert!(
        result.response.text.contains("Continued successfully"),
        "{}",
        result.response.text
    );
    let summaries = provider.summary_requests.lock().unwrap();
    assert_eq!(summaries.len(), 1);
    assert!(summaries[0].contains("old verbose discussion"));
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let messages = &requests[0].1;
    assert!(messages.iter().all(|message| !matches!(message,
        HarnessMessage::Assistant { text, .. } if text.contains("old verbose discussion"))));
    assert!(messages.iter().any(|m| matches!(m, HarnessMessage::Assistant { text, .. } if text.contains("Keep the drums dry"))));
    for expected in ["Original goal", "Recent decision", "Continue the mix"] {
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, HarnessMessage::User { content } if content == expected))
        );
    }
}

#[test]
fn partner_compaction_keeps_working_after_four_summaries() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let mut responses = (0..30)
        .map(|index| {
            let mut response = calls(vec![scripted_read(index)]).unwrap();
            response.text = "A detailed analysis observation. ".repeat(350);
            Ok(response)
        })
        .collect::<Vec<_>>();
    responses.push(finish("The full analysis is finished."));
    let provider = ScriptedProvider::new(responses);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Inspect the project",
        read_only_route(),
    );
    assert_eq!(
        run_artifact(&result).status,
        "completed",
        "{}",
        result.response.text
    );
    assert!(
        result
            .response
            .text
            .contains("The full analysis is finished.")
    );
    assert!(provider.summary_requests.lock().unwrap().len() >= 5);
    booted.runtime.close_session().unwrap();
}

#[test]
fn partner_compaction_stops_after_two_insufficient_summaries() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let measured_turn = |index| {
        let mut response = calls(vec![scripted_read(index)]).unwrap();
        response.text = "Detailed observation. ".repeat(375);
        // Each summary removes old observations but the measured estimate
        // remains in the band between the compaction trigger and hard limit.
        response.telemetry = Some(crate::ai_provider::AiGenerationTelemetry {
            input_tokens: Some(19_000),
            ..Default::default()
        });
        Ok(response)
    };
    let provider = ScriptedProvider::new(vec![
        measured_turn(0),
        measured_turn(1),
        finish("unexpected"),
    ]);
    let messages = [
        ("user", "Original goal".into()),
        ("assistant", "Previous observation. ".repeat(150)),
        ("user", "Inspect the project".into()),
    ]
    .into_iter()
    .map(|(role, content)| AiChatRole {
        role: role.into(),
        content,
    })
    .collect();
    let result =
        run_scripted_messages_with_route(&booted.facade, &provider, messages, read_only_route());
    assert_eq!(
        run_artifact(&result).status,
        "failed",
        "{}",
        result.response.text
    );
    assert!(result.response.text.contains("Summarizing twice"));
    assert_eq!(provider.summary_requests.lock().unwrap().len(), 2);
    assert_eq!(provider.requests.lock().unwrap().len(), 2);
    booted.runtime.close_session().unwrap();
}

#[test]
fn incomplete_summary_with_text_does_not_replace_history() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let mut provider = ScriptedProvider::new(vec![finish("unexpected")]);
    provider.summary_incomplete_reason = Some("Gemini stopped with MAX_TOKENS".into());
    let messages = [
        ("user", "Original goal".to_owned()),
        ("assistant", "old discussion ".repeat(4_000)),
        ("user", "Continue the mix".to_owned()),
    ]
    .into_iter()
    .map(|(role, content)| AiChatRole {
        role: role.into(),
        content,
    })
    .collect();
    let result =
        run_scripted_messages_with_route(&booted.facade, &provider, messages, read_only_route());
    assert_eq!(provider.summary_requests.lock().unwrap().len(), 1);
    assert!(
        provider.requests.lock().unwrap().is_empty(),
        "a partial handoff reached the main model"
    );
    assert!(result.response.text.contains("context limit was reached"));
}

#[test]
fn compaction_retains_measured_input_correction_before_sending() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let first = ToolChatResponse {
        text: "First answer without a tool call".into(),
        tool_calls: Vec::new(),
        provider_echo: None,
        telemetry: Some(crate::ai_provider::AiGenerationTelemetry {
            input_tokens: Some(26_000),
            ..Default::default()
        }),
        recovered_from_text: false,
        incomplete_reason: None,
    };
    let provider = ScriptedProvider::new(vec![Ok(first), finish("unexpected second call")]);
    let messages = [
        ("user", "Original goal".to_owned()),
        ("assistant", "old discussion ".repeat(400)),
        ("user", "Continue the mix".to_owned()),
    ]
    .into_iter()
    .map(|(role, content)| AiChatRole {
        role: role.into(),
        content,
    })
    .collect();
    let result =
        run_scripted_messages_with_route(&booted.facade, &provider, messages, read_only_route());
    assert_eq!(provider.summary_requests.lock().unwrap().len(), 1);
    assert_eq!(
        provider.requests.lock().unwrap().len(),
        1,
        "the corrected compacted input is still over the limit"
    );
    assert!(result.response.text.contains("context limit was reached"));
}

#[test]
fn failed_compaction_stops_without_sending_an_oversized_request() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let mut provider = ScriptedProvider::new(vec![finish("unexpected")]);
    provider.summary_error = true;
    let messages = vec![
        AiChatRole {
            role: "user".into(),
            content: "Original goal".into(),
        },
        AiChatRole {
            role: "assistant".into(),
            content: "old discussion ".repeat(4_000),
        },
        AiChatRole {
            role: "user".into(),
            content: "Continue the mix".into(),
        },
    ];
    let result =
        run_scripted_messages_with_route(&booted.facade, &provider, messages, read_only_route());
    assert!(result.response.text.contains("context limit was reached"));
    assert_eq!(provider.summary_requests.lock().unwrap().len(), 1);
    assert!(provider.requests.lock().unwrap().is_empty());
}

#[test]
fn twenty_seconds_left_after_routing_still_reaches_the_partner_model() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![finish("The project is ready.")]);
    // A 30-second caller budget with 10 seconds spent routing reaches Partner
    // with 20 seconds. The run must still get a model call and retain settle time.
    let result = run_scripted_messages_with_route_and_timeout(
        &booted.facade,
        &provider,
        vec![AiChatRole {
            role: "user".into(),
            content: "Summarize the project.".into(),
        }],
        read_only_route(),
        None,
        Duration::from_secs(20),
    );
    assert_eq!(provider.requests.lock().unwrap().len(), 1);
    assert_eq!(run_artifact(&result).status, "completed");
    booted.runtime.close_session().unwrap();
}

#[test]
fn adaptive_model_budget_preserves_a_small_settle_window_and_stops_at_deadline() {
    let now = std::time::Instant::now();
    let post_routing_budget = model_request_budget(now + Duration::from_secs(20));
    assert!(post_routing_budget > Duration::from_secs(14));
    assert!(post_routing_budget < Duration::from_secs(20));
    assert_eq!(
        model_request_budget(now + Duration::from_millis(200)),
        Duration::ZERO
    );
}

fn run_scoped(
    facade: &crate::facade::DesktopFacade,
    provider: &ScriptedProvider,
    prompt: &str,
    config_dir: Option<&std::path::Path>,
    cancellation: CancellationToken,
    scope_track: Option<String>,
) -> ChatAiResult {
    run_scoped_with_progress(
        facade,
        provider,
        prompt,
        config_dir,
        cancellation,
        scope_track,
        None,
    )
}

fn run_scoped_with_progress(
    facade: &crate::facade::DesktopFacade,
    provider: &ScriptedProvider,
    prompt: &str,
    config_dir: Option<&std::path::Path>,
    cancellation: CancellationToken,
    scope_track: Option<String>,
    on_progress: Option<crate::commands::AiProgressCallback>,
) -> ChatAiResult {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(run(
            facade,
            provider,
            AiProviderKind::Ollama,
            "http://localhost".into(),
            "test-model".into(),
            None,
            vec![AiChatRole {
                role: "user".into(),
                content: prompt.into(),
            }],
            Duration::from_secs(60),
            cancellation,
            edit_route(),
            on_progress,
            None,
            scope_track,
            None,
            PartnerEnvironment {
                config_dir: config_dir.map(std::path::Path::to_path_buf),
                ..PartnerEnvironment::default()
            },
        ))
        .unwrap()
}

fn add_midi_track(facade: &crate::facade::DesktopFacade, name: &str) -> float_core::TrackId {
    let track = float_core::TrackId::from_uuid(uuid::Uuid::new_v4());
    facade
        .apply_batch(float_core::Batch::new(
            format!("Add {name}"),
            vec![float_core::Command::AddTrack(float_core::AddTrack {
                id: track,
                kind: float_core::TrackKind::Midi,
                name: name.into(),
            })],
        ))
        .unwrap();
    track
}

fn project_snapshot(facade: &crate::facade::DesktopFacade) -> float_core::Project {
    facade
        .agent_run_api(uuid::Uuid::new_v4(), "partner test snapshot".into())
        .current_project()
        .unwrap()
        .0
}

#[test]
fn edits_outside_the_selected_track_are_rejected() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let selected = add_midi_track(&booted.facade, "Lead");
    add_midi_track(&booted.facade, "Bass");
    let before = booted.facade.query_state().unwrap();
    let provider = ScriptedProvider::new(vec![
        call("set_track_mix", json!({"track": "Bass", "gain_db": -6.0})),
        call("set_track_mix", json!({"track": "Lead", "gain_db": -2.0})),
        finish("done"),
    ]);
    let result = run_scoped(
        &booted.facade,
        &provider,
        "Lower this track",
        None,
        CancellationToken::new(),
        Some(selected.as_uuid().to_string()),
    );
    let after = booted.facade.query_state().unwrap();
    let gain = |state: &crate::facade::DesktopStateView, name: &str| {
        state
            .tracks
            .iter()
            .find(|track| track.name == name)
            .map(|track| track.gain_db)
    };
    assert_eq!(
        gain(&after, "Bass"),
        gain(&before, "Bass"),
        "outside the selection"
    );
    assert_ne!(gain(&after, "Lead"), gain(&before, "Lead"));
    let requests = provider.requests.lock().unwrap();
    assert!(requests[1].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { content, is_error: true, .. } if content.contains("outside the user's selection")
    )));
    drop(requests);
    assert_eq!(
        run_artifact(&result).content["edits"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn calls_run_in_order_and_nothing_after_ask_user_runs() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let before = booted.facade.revision().unwrap();
    let provider = ScriptedProvider::new(vec![Ok(ToolChatResponse {
        text: String::new(),
        tool_calls: vec![
            ToolCall {
                id: "call-1".into(),
                name: "ask_user".into(),
                arguments: json!({"question": "Which section?"}),
                provider_echo: None,
            },
            ToolCall {
                id: "call-2".into(),
                name: "create_midi_part".into(),
                arguments: json!({"name": "Counter", "instrument": "Float Synth", "bars": "1-1", "notes": MELODY}),
                provider_echo: None,
            },
        ],
        provider_echo: None,
        telemetry: None,
        recovered_from_text: false,
        incomplete_reason: None,
    })]);
    let result = run_scripted(
        &booted.facade,
        &provider,
        "Add a part",
        None,
        CancellationToken::new(),
    );
    assert_eq!(
        booted.facade.revision().unwrap(),
        before,
        "the edit after ask_user did not run"
    );
    assert_eq!(run_artifact(&result).status, "needsinput");
    booted.runtime.close_session().unwrap();
}

#[test]
fn a_rejected_edit_followed_by_a_claim_of_success_is_not_completed() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call(
            "create_midi_part",
            json!({"name": "Counter", "instrument": "No Such Synth", "bars": "1-1", "notes": MELODY}),
        ),
        finish("Created the counter melody."),
    ]);
    let result = run_scripted(
        &booted.facade,
        &provider,
        "Add a counter melody",
        None,
        CancellationToken::new(),
    );
    assert_eq!(run_artifact(&result).status, "partial");
    assert!(result.response.text.contains("No edit was applied"));
    booted.runtime.close_session().unwrap();
}

#[test]
fn a_draft_stops_when_the_project_moves_under_it() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    add_midi_track(&booted.facade, "Lead");
    let facade = booted.facade.clone();
    let provider = ScriptedProvider::new(vec![
        call("set_track_mix", json!({"track": "Lead", "gain_db": -2.0})),
        call("set_track_mix", json!({"track": "Lead", "gain_db": -3.0})),
        finish("done"),
    ])
    // The user edits the project while the Partner works.
    .before_request(1, move || {
        add_midi_track(&facade, "User track");
    });
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Draftで、Leadを下げる案を提案して",
        draft_route(),
    );
    let requests = provider.requests.lock().unwrap();
    assert!(requests[2].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { content, .. } if content.contains("project changed while the Draft")
    )));
    drop(requests);
    // The Draft is never rebased silently onto the user's newer project.
    assert!(result.draft_id.is_none());
    assert_ne!(run_artifact(&result).status, "completed");
    booted.runtime.close_session().unwrap();
}

fn run_artifact(result: &ChatAiResult) -> &AiPlanArtifact {
    result
        .plan_artifacts
        .iter()
        .find(|artifact| artifact.stage == "partner_run")
        .expect("partner_run artifact")
}

const MELODY: &str = "1:1 C4 1 96\n1:2 E4 1 90\n1:3 G4 1 90\n1:4 C5 1 96";

#[test]
fn direct_edits_commit_and_one_undo_reverts_the_whole_request() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let before = booted.facade.query_state().unwrap();
    let provider = ScriptedProvider::new(vec![
        call(
            "create_midi_part",
            json!({"name": "Counter", "instrument": "Float Synth", "bars": "1-1", "notes": MELODY}),
        ),
        call(
            "set_track_mix",
            json!({"track": "Counter", "gain_db": -3.0}),
        ),
        finish("Added a counter melody."),
    ]);
    let result = run_scripted(
        &booted.facade,
        &provider,
        "Add a one-bar counter melody",
        Some(directory.path()),
        CancellationToken::new(),
    );
    let after = booted.facade.query_state().unwrap();
    assert_eq!(after.tracks.len(), before.tracks.len() + 1);
    let artifact = run_artifact(&result);
    assert_eq!(artifact.content["mode"], "direct");
    assert_eq!(artifact.content["edits"].as_array().unwrap().len(), 2);
    assert!(artifact.content["undo_group"].is_string());
    assert!(result.draft_id.is_none());
    assert!(result.response.text.contains("Added a counter melody."));

    // The commits are audited as this run, not as the app's own session.
    let history = booted
        .facade
        .agent_call("get_history".into(), json!({"n": 5}))
        .unwrap();
    let newest = &history["entries"][0];
    assert!(
        newest["actor"].to_string().contains("partner-run-"),
        "{}",
        newest["actor"]
    );

    // Both commits belong to the run's group: one Undo restores the state
    // from before the request.
    booted.facade.undo(true).unwrap();
    let undone = booted.facade.query_state().unwrap();
    assert_eq!(undone.tracks.len(), before.tracks.len());

    // The harness verified the new part and the mix.
    let verification = &artifact.content["verification"];
    assert!(
        verification["checks"]
            .as_array()
            .is_some_and(|checks| !checks.is_empty())
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn one_finish_reuses_its_verification_after_settling() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call(
            "create_midi_part",
            json!({"name":"Lead","instrument":"Float Synth","bars":"1-1","notes":MELODY}),
        ),
        finish("Created the part."),
    ]);
    let verifications = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&verifications);
    let on_progress: crate::commands::AiProgressCallback = Arc::new(move |update| {
        if update.stage == "partner_verifying" {
            counter.fetch_add(1, Ordering::SeqCst);
        }
    });
    let result = run_scoped_with_progress(
        &booted.facade,
        &provider,
        "Create a four-bar MIDI track",
        None,
        CancellationToken::new(),
        None,
        Some(on_progress),
    );
    assert_eq!(verifications.load(Ordering::SeqCst), 1);
    assert!(run_artifact(&result).content["verification"].is_object());
    booted.runtime.close_session().unwrap();
}

#[test]
fn update_plan_emits_a_bounded_public_progress_payload() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call(
            "update_plan",
            json!({"steps":[
                {"text":"Inspect the arrangement", "status":"done"},
                {"text":"Balance the mix", "status":"in_progress"}
            ],"summary":"I will measure the low end, then balance the kick and bass."}),
        ),
        call(
            "update_plan",
            json!({"steps":[{"text":"Rebalance the mix", "status":"in_progress"}]}),
        ),
        call(
            "update_plan",
            json!({"steps":[{"text":"Invalid replacement", "status":"finished"}]}),
        ),
        call(
            "create_midi_part",
            json!({"name":"Lead","instrument":"Float Synth","bars":"1-4","notes":MELODY}),
        ),
        finish("Created the four-bar part."),
    ]);
    let updates = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&updates);
    let on_progress: crate::commands::AiProgressCallback = Arc::new(move |update| {
        captured.lock().unwrap().push(update);
    });
    let result = run_scoped_with_progress(
        &booted.facade,
        &provider,
        "Create a four-bar MIDI track",
        None,
        CancellationToken::new(),
        None,
        Some(on_progress),
    );
    assert_eq!(run_artifact(&result).status, "completed");
    let updates_guard = updates.lock().unwrap();
    let plan = updates_guard
        .iter()
        .find(|update| update.stage == "partner_plan_updated")
        .and_then(|update| update.plan.as_ref())
        .expect("a valid plan should be emitted");
    assert_eq!(plan.len(), 2);
    assert_eq!(plan[0].text, "Inspect the arrangement");
    assert_eq!(plan[0].status, "done");
    assert_eq!(plan[1].status, "in_progress");
    let plan_update = updates_guard
        .iter()
        .find(|update| update.stage == "partner_plan_updated")
        .unwrap();
    assert_eq!(
        plan_update.summary.as_deref(),
        Some("I will measure the low end, then balance the kick and bass.")
    );
    let plan_updates = updates_guard
        .iter()
        .filter(|update| update.stage == "partner_plan_updated")
        .collect::<Vec<_>>();
    assert_eq!(plan_updates.len(), 2, "invalid replacement emits no event");
    assert!(
        plan_updates[1]
            .plan
            .as_ref()
            .is_some_and(|plan| { plan.len() == 1 && plan[0].text == "Rebalance the mix" })
    );
    assert!(plan_updates[1].summary.is_none());
    let cleared_summary_payload = serde_json::to_value(plan_updates[1]).unwrap();
    assert!(cleared_summary_payload.get("summary").is_none());
    drop(updates_guard);
    let requests = provider.requests.lock().unwrap();
    let HarnessMessage::User { content } = requests[3].1.last().unwrap() else {
        panic!("work-state message should be last");
    };
    assert!(content.contains("Plan summary: (none)"), "{content}");
    assert!(
        content.contains("1. [in_progress] Rebalance the mix"),
        "{content}"
    );
    drop(requests);
    let updates_guard = updates.lock().unwrap();
    let stage_only = updates_guard
        .iter()
        .find(|update| update.stage == "partner_thinking")
        .unwrap();
    let payload = serde_json::to_value(stage_only).unwrap();
    assert!(payload.get("stage").is_some());
    assert!(payload.get("plan").is_none());
    assert!(payload.get("summary").is_none());
    booted.runtime.close_session().unwrap();
}

#[test]
fn verification_after_a_finish_repair_measures_the_changed_project_again() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call(
            "create_midi_part",
            json!({"name":"Lead","instrument":"Float Synth","bars":"1-1","notes":MELODY,"gain_db":-90.0}),
        ),
        finish("Created the part."),
        call("set_track_mix", json!({"track":"Lead","gain_db":0.0})),
        finish("Fixed the part."),
    ]);
    let verifications = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&verifications);
    let on_progress: crate::commands::AiProgressCallback = Arc::new(move |update| {
        if update.stage == "partner_verifying" {
            counter.fetch_add(1, Ordering::SeqCst);
        }
    });
    let result = run_scoped_with_progress(
        &booted.facade,
        &provider,
        "Create a four-bar MIDI track",
        None,
        CancellationToken::new(),
        None,
        Some(on_progress),
    );
    assert_eq!(verifications.load(Ordering::SeqCst), 2);
    assert_eq!(run_artifact(&result).status, "completed");
    booted.runtime.close_session().unwrap();
}

#[test]
fn verification_is_repeated_after_an_external_revision_change_before_settle() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    add_midi_track(&booted.facade, "Bass");
    let external_facade = booted.facade.clone();
    let provider = ScriptedProvider::new(vec![
        call("set_track_mix", json!({"track":"Bass","gain_db":-1.0})),
        finish("Updated Bass."),
    ]);
    let verifications = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&verifications);
    let changed = Arc::new(AtomicUsize::new(0));
    let changed_once = Arc::clone(&changed);
    let on_progress: crate::commands::AiProgressCallback = Arc::new(move |update| {
        if update.stage == "partner_verifying" {
            counter.fetch_add(1, Ordering::SeqCst);
        }
        if update.stage == "partner_settling" && changed_once.fetch_add(1, Ordering::SeqCst) == 0 {
            external_facade
                .agent_call(
                    "set_track_mix".into(),
                    json!({"track":"Bass","gain_db":-2.0}),
                )
                .unwrap();
        }
    });
    let result = run_scoped_with_progress(
        &booted.facade,
        &provider,
        "Lower Bass gain",
        None,
        CancellationToken::new(),
        None,
        Some(on_progress),
    );
    assert_eq!(verifications.load(Ordering::SeqCst), 2);
    assert_ne!(run_artifact(&result).status, "completed");
    booted.runtime.close_session().unwrap();
}

#[test]
fn cancellation_after_finish_discards_the_early_verification() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    add_midi_track(&booted.facade, "Bass");
    let provider = ScriptedProvider::new(vec![
        call("set_track_mix", json!({"track":"Bass","gain_db":-1.0})),
        finish("Updated Bass."),
    ]);
    let cancellation = CancellationToken::new();
    let cancellation_for_callback = cancellation.clone();
    let verifications = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&verifications);
    let on_progress: crate::commands::AiProgressCallback = Arc::new(move |update| {
        if update.stage == "partner_verifying" {
            counter.fetch_add(1, Ordering::SeqCst);
        }
        if update.stage == "partner_settling" {
            cancellation_for_callback.cancel();
        }
    });
    let result = run_scoped_with_progress(
        &booted.facade,
        &provider,
        "Lower Bass gain",
        None,
        cancellation,
        None,
        Some(on_progress),
    );
    assert_eq!(run_artifact(&result).status, "cancelled");
    assert!(run_artifact(&result).content["verification"].is_null());
    assert_eq!(verifications.load(Ordering::SeqCst), 1);
    booted.runtime.close_session().unwrap();
}

#[test]
fn a_draft_request_builds_one_draft_and_never_commits() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let before = booted.facade.query_state().unwrap();
    let provider = ScriptedProvider::new(vec![
        call(
            "create_midi_part",
            json!({"name": "Counter", "instrument": "Float Synth", "bars": "1-1", "notes": MELODY}),
        ),
        call("project_summary", json!({})),
        finish("Here is a proposal."),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Draftとして、1小節のカウンターメロディを提案してください",
        draft_route(),
    );
    let after = booted.facade.query_state().unwrap();
    assert_eq!(after.revision, before.revision, "the project never changed");
    assert_eq!(after.tracks.len(), before.tracks.len());
    let draft_id = result.draft_id.expect("one Draft");
    assert_eq!(result.proposal_status, ProposalStatus::Ready);
    assert_eq!(run_artifact(&result).content["mode"], "draft");

    // The read after the staged edit saw the Draft, not the committed project.
    let requests = provider.requests.lock().unwrap();
    let summary = requests[2]
        .1
        .iter()
        .rev()
        .find_map(|message| match message {
            HarnessMessage::ToolResult { name, content, .. } if name == "project_summary" => {
                Some(content.clone())
            }
            _ => None,
        })
        .unwrap();
    assert!(summary.contains("Counter"), "{summary}");
    drop(requests);

    let drafts = booted
        .facade
        .agent_call("list_drafts".into(), json!({}))
        .unwrap();
    assert!(drafts.to_string().contains(&draft_id.to_string()));

    // The written part was rendered alone from the Draft and is audible.
    let checks = run_artifact(&result).content["verification"]["checks"].clone();
    assert!(
        checks.as_array().unwrap().iter().any(|check| check["name"]
            .as_str()
            .is_some_and(|name| name.starts_with("part_audible:Counter"))
            && check["status"] == "pass"),
        "{checks}"
    );

    // The user (the app's own session) can adopt the Partner's Draft.
    booted
        .facade
        .agent_call("adopt_draft".into(), json!({"draft_id": draft_id}))
        .unwrap();
    let adopted = booted.facade.query_state().unwrap();
    assert_eq!(adopted.tracks.len(), before.tracks.len() + 1);
    booted.runtime.close_session().unwrap();
}

#[test]
fn draft_mode_refuses_tools_that_change_files_or_the_project() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call("find_tools", json!({"query": "export audio file"})),
        call("export_audio", json!({})),
        finish("done"),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Propose a mix change as a draft",
        draft_route(),
    );
    let requests = provider.requests.lock().unwrap();
    assert!(!requests[1].0.contains(&"export_audio".to_owned()));
    drop(requests);
    assert!(result.draft_id.is_none());
    booted.runtime.close_session().unwrap();
}

#[test]
fn requested_plan_blocks_early_edit_then_allows_exactly_one_commit_after_plan() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    booted
        .facade
        .agent_call(
            "create_midi_part".into(),
            json!({"name":"Bass","instrument":"Float Synth","bars":"1-4","notes":MELODY}),
        )
        .unwrap();
    let edit_mix = || call("set_track_mix", json!({"track": "Bass", "gain_db": -2.0}));
    let provider = ScriptedProvider::new(vec![
        edit_mix(),
        call(
            "update_plan",
            json!({"steps":[
                {"text":"音量バランスを測る", "status":"in_progress"},
                {"text":"必要な調整を検証する", "status":"pending"}
            ],"summary":"既存素材を保ち、測定結果に沿って調整します。"}),
        ),
        edit_mix(),
        finish("Lowered Bass by 2 dB."),
    ]);
    let before = booted.facade.query_state().unwrap();
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Describe this mix, then lower Bass by 2 dB, but tell me your plan before making changes.",
        edit_route_with_plan(),
    );
    assert_eq!(
        run_artifact(&result).status,
        "completed",
        "{}",
        run_artifact(&result).content
    );
    assert_eq!(
        run_artifact(&result).content["edits"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let after = booted.facade.query_state().unwrap();
    assert_eq!(after.revision, before.revision + 1);
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert!(requests[1].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { content, is_error: true, .. }
            if content.contains("this call made no project change")
    )));
    assert!(requests[2].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { content, is_error: false, .. }
            if content.contains("Plan recorded")
    )));
    drop(requests);
    booted.runtime.close_session().unwrap();
}

#[test]
fn an_edit_after_describe_still_requires_an_edit_before_finish() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    booted
        .facade
        .agent_call(
            "create_midi_part".into(),
            json!({"name":"Bass","instrument":"Float Synth","bars":"1-4","notes":MELODY}),
        )
        .unwrap();
    let before = booted.facade.query_state().unwrap();
    let route = edit_route();
    assert_eq!(
        route.mode,
        crate::jev_router::ResponseMode::ProposeProjectEdit
    );
    assert!(request_requires_edit(&route));
    let provider = ScriptedProvider::new(vec![
        call("project_summary", json!({})),
        finish("The change is applied."),
        call("set_track_mix", json!({"track":"Bass", "gain_db":-2.0})),
        finish("Lowered Bass by 2 dB."),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Describe this mix, then lower Bass by 2 dB.",
        route,
    );
    assert_eq!(run_artifact(&result).status, "completed");
    assert_eq!(
        booted.facade.query_state().unwrap().revision,
        before.revision + 1
    );
    assert_eq!(
        run_artifact(&result).content["edits"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(!result.response.text.contains("The change is applied."));
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert!(requests[2].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { name, is_error: false, content, .. }
            if name == "finish" && content.contains("No edit or Draft exists yet")
    )));
    assert!(requests[2].1.iter().any(|message| matches!(
        message,
        HarnessMessage::User { content } if content.contains("Make the requested change now")
    )));
    drop(requests);
    booted.runtime.close_session().unwrap();
}

#[test]
fn plan_after_an_early_edit_skips_the_whole_batch_then_retries_every_edit_once() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    for name in ["Bass", "Vocal"] {
        booted
            .facade
            .agent_call(
                "create_midi_part".into(),
                json!({"name":name,"instrument":"Float Synth","bars":"1-4","notes":MELODY}),
            )
            .unwrap();
    }
    let edit_bass = || {
        call("set_track_mix", json!({"track":"Bass", "gain_db":-2.0}))
            .unwrap()
            .tool_calls
            .remove(0)
    };
    let edit_vocal = || {
        call("set_track_mix", json!({"track":"Vocal", "gain_db":-1.0}))
            .unwrap()
            .tool_calls
            .remove(0)
    };
    let plan = || {
        call(
            "update_plan",
            json!({"steps":[
        {"text":"Measure the balance", "status":"in_progress"},
        {"text":"Adjust and verify the tracks", "status":"pending"}
    ], "summary":"I will compare the track levels, then make and verify the requested changes."}),
        )
        .unwrap()
        .tool_calls
        .remove(0)
    };
    let finish = || {
        call("finish", json!({"message":"Adjusted Bass and Vocal."}))
            .unwrap()
            .tool_calls
            .remove(0)
    };
    let first_batch = Ok(ToolChatResponse {
        text: String::new(),
        tool_calls: vec![edit_bass(), plan(), edit_vocal(), finish()],
        provider_echo: None,
        telemetry: None,
        recovered_from_text: false,
        incomplete_reason: None,
    });
    let retry = calls(vec![
        ("set_track_mix", json!({"track":"Bass", "gain_db":-2.0})),
        ("set_track_mix", json!({"track":"Vocal", "gain_db":-1.0})),
        ("finish", json!({"message":"Adjusted Bass and Vocal."})),
    ]);
    let provider = ScriptedProvider::new(vec![first_batch, retry]);
    let before = booted.facade.query_state().unwrap();
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Lower Bass by 2 dB and Vocal by 1 dB. Show me the plan before making changes.",
        edit_route_with_plan(),
    );
    assert_eq!(
        run_artifact(&result).status,
        "completed",
        "{}",
        run_artifact(&result).content
    );
    let after = booted.facade.query_state().unwrap();
    assert_eq!(after.revision, before.revision + 2);
    assert_eq!(
        run_artifact(&result).content["edits"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let skipped_edits = requests[1]
        .1
        .iter()
        .filter(|message| {
            matches!(
                message,
            HarnessMessage::ToolResult { name, is_error: true, .. }
                    if name == "set_track_mix"
            )
        })
        .count();
    assert_eq!(skipped_edits, 2);
    assert!(requests[1].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { name, is_error: true, content, .. }
            if name == "finish" && content.contains("No later edit or finish")
    )));
    drop(requests);
    booted.runtime.close_session().unwrap();
}

#[test]
fn a_single_plan_repair_stops_after_prose_or_read_only_retry_without_more_calls() {
    let retries = [
        prose("I will inspect the project first.", None),
        call("project_summary", json!({})),
    ];
    for (index, retry) in retries.into_iter().enumerate() {
        let directory = tempfile::tempdir().unwrap();
        let booted = boot_for_test(directory.path());
        let before = booted.facade.query_state().unwrap();
        let provider = ScriptedProvider::new(vec![
            call("set_track_mix", json!({"track": "Bass", "gain_db": -2.0})),
            retry,
        ]);
        let result = run_scripted_with_route(
            &booted.facade,
            &provider,
            "Lower Bass by 2 dB. Show me the plan before making changes.",
            edit_route_with_plan(),
        );

        assert_eq!(run_artifact(&result).status, "needsinput");
        assert!(result.response.text.contains("without changes"));
        assert_eq!(
            booted.facade.query_state().unwrap().revision,
            before.revision
        );
        let requests = provider.requests.lock().unwrap();
        assert_eq!(requests.len(), 2, "retry case {index}");
        drop(requests);
        booted.runtime.close_session().unwrap();
    }
}

#[test]
fn public_verification_summary_hides_ranges_while_artifact_keeps_full_evidence() {
    let verification = verify::Verification {
        checks: vec![
            verify::Check {
                name: "mix_peak".into(),
                status: verify::CheckStatus::Fail,
                detail: "The edits made the mix clip: true peak 0.3 dBTP (before: -1.2 dBTP). Lower the gain of the changed tracks.".into(),
                evidence: None,
            },
            verify::Check {
                name: "mix_peak:tail-A:0..9303009".into(),
                status: verify::CheckStatus::Pass,
                detail: "True peak -0.7 dBTP.".into(),
                evidence: Some(json!({"start_sample":0,"end_sample":9303009})),
            },
            verify::Check {
                name: "mix_peak:tail-B:0..9303009".into(),
                status: verify::CheckStatus::Fail,
                detail: "The edits made the mix clip: true peak 0.4 dBTP.".into(),
                evidence: Some(json!({"start_sample":0,"end_sample":9303009})),
            },
            verify::Check {
                name: "mix_peak:tail-C:0..9303009".into(),
                status: verify::CheckStatus::Unavailable,
                detail: "True peak was not reported.".into(),
                evidence: Some(json!({"start_sample":0,"end_sample":9303009})),
            },
            verify::Check {
                name: "mix_audible:tail-D:0..9303009".into(),
                status: verify::CheckStatus::Fail,
                detail: "The edited mix is silent in this range.".into(),
                evidence: Some(json!({"start_sample":0,"end_sample":9303009})),
            },
            verify::Check {
                name: "mix_audible:tail-E:0..9303009".into(),
                status: verify::CheckStatus::Unavailable,
                detail: "The edited mix could not be rendered at full fidelity.".into(),
                evidence: Some(json!({"start_sample":0,"end_sample":9303009})),
            },
            verify::Check {
                name: "mix_loudness_change:tail-F:0..9303009".into(),
                status: verify::CheckStatus::Pass,
                detail: "Warning: integrated loudness changed by +8.0 LU.".into(),
                evidence: Some(json!({"start_sample":0,"end_sample":9303009})),
            },
            verify::Check {
                name: "mix_loudness_change:tail-G:0..9303009".into(),
                status: verify::CheckStatus::Unavailable,
                detail: "Integrated loudness could not be measured.".into(),
                evidence: Some(json!({"start_sample":0,"end_sample":9303009})),
            },
            verify::Check {
                name: "part_audible:Lead:0..9303009".into(),
                status: verify::CheckStatus::Pass,
                detail: "Lead alone: -18.0 LUFS, -8.0 dBTP (samples 0..9303009)".into(),
                evidence: Some(json!({"start_sample":0,"end_sample":9303009})),
            },
            verify::Check {
                name: "part_audible:Bass:0..9303009".into(),
                status: verify::CheckStatus::Fail,
                detail: "Bass is silent when rendered alone (n/a, -120.0 dBTP) (samples 0..9303009)".into(),
                evidence: Some(json!({"start_sample":0,"end_sample":9303009})),
            },
            verify::Check {
                name: "part_audible:Keys:0..9303009".into(),
                status: verify::CheckStatus::Unavailable,
                detail: "Keys could not be rendered at full fidelity. (samples 0..9303009)".into(),
                evidence: Some(json!({"start_sample":0,"end_sample":9303009})),
            },
            verify::Check {
                name: "coverage".into(),
                status: verify::CheckStatus::Unavailable,
                detail: "Only the beginning was measured for sample range 0..9303009.".into(),
                evidence: Some(json!({"start_sample":0,"end_sample":9303009})),
            },
        ],
    };

    let summary = verification_summary(&verification, true);
    assert!(summary.contains("0.4 dBTP"), "{summary}");
    assert!(
        summary.contains("クリッピングを検出した区間: 2"),
        "{summary}"
    );
    assert!(
        summary.contains("peakを測定できなかった区間: 1"),
        "{summary}"
    );
    assert!(
        summary.contains("ミックス全体が無音だった区間: 1"),
        "{summary}"
    );
    assert!(
        summary.contains("ミックス全体を測定できなかった区間: 1"),
        "{summary}"
    );
    assert!(summary.contains("統合ラウドネスに大きな変化があります"));
    assert!(summary.contains("統合ラウドネスの確認: 問題0区間、測定不可1区間"));
    assert!(summary.contains("確認1、無音1、測定不可1"));
    assert!(summary.contains("Bass: 無音"));
    assert!(summary.contains("Keys: 測定不可"));
    assert!(summary.contains("長い範囲の確認: 測定不可"));
    assert!(!summary.contains("samples"));
    assert!(!summary.contains("9303009"));
    assert!(!summary.contains("tail-A"));
    assert!(!summary.contains("tail-G"));

    let artifact = verification.to_value();
    assert!(artifact.to_string().contains("samples 0..9303009"));
    assert_eq!(artifact["checks"][1]["evidence"]["end_sample"], 9303009);
}

#[test]
fn public_verification_preserves_preexisting_clipping_and_stale_measurements() {
    let verification = verify::Verification {
        checks: vec![
            verify::Check {
                name: "mix_peak".into(),
                status: verify::CheckStatus::Pass,
                detail: "The mix already clipped before these edits; true peak now 0.3 dBTP."
                    .into(),
                evidence: None,
            },
            verify::Check {
                name: "stale".into(),
                status: verify::CheckStatus::Unavailable,
                detail: "Project revision changed.".into(),
                evidence: None,
            },
        ],
    };
    let japanese = verification_summary(&verification, true);
    assert!(japanese.contains("0.3 dBTP"));
    assert!(japanese.contains("編集前からクリッピング"));
    assert!(japanese.contains("測定のずれ: 測定不可"));
    let english = verification_summary(&verification, false);
    assert!(english.contains("Clipping was already present"));
    assert!(english.contains("superseded by another edit"));
}

fn scripted_read(index: usize) -> (&'static str, Value) {
    ("find_tools", json!({"query": format!("zznomatch{index}")}))
}

#[test]
fn review_partner_stops_repeated_successful_plan_search_cycle() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let plan = json!({"steps": [{"text":"Write drums", "status":"in_progress"}]});
    let mut responses = (0..5)
        .flat_map(|_| {
            [
                call("update_plan", plan.clone()),
                call("find_tools", json!({"query":"zznomatch"})),
            ]
        })
        .collect::<Vec<_>>();
    responses.push(call(
        "ask_user",
        json!({"question":"The loop was not stopped."}),
    ));
    let provider = ScriptedProvider::new(responses);
    let result = run_scripted_with_route(&booted.facade, &provider, "Write drums", edit_route());
    assert_eq!(run_artifact(&result).status, "needsinput");
    assert!(
        result.response.text.contains("repeating"),
        "{}",
        result.response.text
    );
    assert!(!result.response.text.contains("The loop was not stopped."));
    assert_eq!(provider.requests.lock().unwrap().len(), 8);
    booted.runtime.close_session().unwrap();
}

#[test]
fn review2_partner_can_poll_unchanged_running_capture() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    booted.facade.set_sound_capture_active_for_test(true);
    let facade = booted.facade.clone();
    let mut responses = vec![call(
        "find_tools",
        json!({"query":"get_plugin_sound_capture_status"}),
    )];
    responses.extend((0..7).map(|_| call("get_plugin_sound_capture_status", json!({}))));
    responses.push(call(
        "ask_user",
        json!({"question":"Capture finished. What next?"}),
    ));
    let provider = ScriptedProvider::new(responses).before_request(7, move || {
        facade.set_sound_capture_active_for_test(false);
    });
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Check the sound capture",
        edit_route(),
    );
    assert!(
        result
            .response
            .text
            .contains("Capture finished. What next?"),
        "{}",
        result.response.text
    );
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 9, "{}", result.response.text);
    for (index, (_, messages)) in requests.iter().enumerate().skip(2) {
        let result = messages
            .iter()
            .rev()
            .find_map(|msg| match msg {
                HarnessMessage::ToolResult {
                    name,
                    content,
                    is_error: false,
                    ..
                } if name == "get_plugin_sound_capture_status" => Some(content),
                _ => None,
            })
            .unwrap();
        assert!(
            result.contains(if index == 8 {
                "\"active\":false"
            } else {
                "\"active\":true"
            }),
            "{result}"
        );
    }
    drop(requests);
    booted.runtime.close_session().unwrap();
}

#[test]
fn review3_partner_can_report_same_plan_between_active_polls() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    booted.facade.set_sound_capture_active_for_test(true);
    let facade = booted.facade.clone();
    let mut responses = vec![call(
        "find_tools",
        json!({"query":"get_plugin_sound_capture_status"}),
    )];
    let plan = json!({"steps":[{"text":"Wait for sound capture", "status":"in_progress"}]});
    responses.extend((0..6).flat_map(|_| {
        [
            call("update_plan", plan.clone()),
            call("get_plugin_sound_capture_status", json!({})),
        ]
    }));
    responses.push(call(
        "ask_user",
        json!({"question":"Capture finished. What next?"}),
    ));
    let provider = ScriptedProvider::new(responses).before_request(12, move || {
        facade.set_sound_capture_active_for_test(false);
    });
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Check the sound capture",
        edit_route(),
    );
    assert!(
        result
            .response
            .text
            .contains("Capture finished. What next?"),
        "{}",
        result.response.text
    );
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 14);
    for index in (3..14).step_by(2) {
        assert!(
            requests[index]
                .1
                .iter()
                .rev()
                .find_map(|message| match message {
                    HarnessMessage::ToolResult {
                        name,
                        content,
                        is_error: false,
                        ..
                    } if name == "get_plugin_sound_capture_status" => Some(content),
                    _ => None,
                })
                .unwrap()
                .contains(if index == 13 {
                    "\"active\":false"
                } else {
                    "\"active\":true"
                })
        );
    }
    drop(requests);
    booted.runtime.close_session().unwrap();
}

/// Adopting an ordinary (unwarned) Draft is not approval of losing plug-in state:
/// when the outgoing state cannot be captured at adoption, the Draft must become a
/// warned proposal instead of silently discarding the state.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the Apple Lowpass Audio Unit and a built float-plugin-host"]
fn review5_adopting_unwarned_draft_does_not_approve_state_loss() {
    use float_core::{
        AddTrack, Batch, Command, DeleteTrack, InsertEffect, InstanceId, TrackId, TrackKind,
    };
    let directory = tempfile::tempdir().unwrap();
    let project_dir = directory.path().join("d.floatproj");
    let booted = crate::boot::boot_legacy_fixture(
        &crate::boot::BootOptions {
            project_dir: project_dir.clone(),
            force_new: true,
            app_version: "test".into(),
            config_dir: directory.path().join("conf"),
            work_root: directory.path().join("work"),
            audio: crate::AudioMode::Null,
            plugin_catalog: None,
        },
        &crate::boot::NonInteractivePrompter::default(),
    )
    .unwrap();
    let track = TrackId::from_uuid(uuid::Uuid::new_v4());
    let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
    booted
        .facade
        .apply_batch(Batch::new(
            "Add AU",
            vec![
                Command::AddTrack(AddTrack {
                    id: track,
                    kind: TrackKind::Audio,
                    name: "Lowpass".into(),
                }),
                Command::InsertEffect(InsertEffect {
                    track,
                    instance,
                    plugin_id: "au:aufx:lpas:appl".into(),
                    at: 0,
                }),
            ],
        ))
        .unwrap();
    // While stopped the proposal is statically safe, so it is stored unwarned.
    let proposal = booted
        .facade
        .propose_ai_batch(Batch::new(
            "Delete Lowpass",
            vec![Command::DeleteTrack(DeleteTrack { track })],
        ))
        .unwrap();
    let draft = booted
        .facade
        .list_drafts()
        .unwrap()
        .into_iter()
        .find(|draft| draft.draft_id == proposal.draft_id)
        .unwrap();
    assert!(!draft.destructive);
    // Playback makes the live AU state unavailable for capture at adoption time.
    booted
        .facade
        .transport_control(crate::TransportAction::Play)
        .unwrap();
    let revision = booted.facade.revision().unwrap();
    let first = booted.facade.adopt_draft(draft.draft_id, true);
    assert!(
        first.is_err(),
        "unwarned adoption must not approve state loss"
    );
    assert_eq!(booted.facade.revision().unwrap(), revision);
    assert!(
        booted
            .facade
            .native_plugin_editor(instance)
            .unwrap()
            .is_some()
    );
    let warned = booted
        .facade
        .list_drafts()
        .unwrap()
        .into_iter()
        .find(|candidate| candidate.draft_id == draft.draft_id)
        .expect("the proposal stays available for an informed decision");
    assert!(
        warned.destructive,
        "the proposal now carries the loss warning"
    );
    assert!(
        !warned.loss_plugins.is_empty(),
        "the card names the plug-in whose state would be lost"
    );
    // A click on the card rendered before the warning arrived does not approve it.
    assert!(booted.facade.adopt_draft(draft.draft_id, false).is_err());
    assert_eq!(booted.facade.revision().unwrap(), revision);
    // The second click on the warned card is the informed approval.
    booted.facade.adopt_draft(draft.draft_id, true).unwrap();
    assert!(booted.facade.revision().unwrap() > revision);
    booted.runtime.close_session().unwrap();
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires the Apple Lowpass Audio Unit and a built float-plugin-host"]
fn review2_dynamic_partner_draft_requires_explicit_automation_adoption() {
    use crate::automation::{AutomationConfig, AutomationServer, dispatch};
    use float_core::{AddTrack, Batch, Command, InsertEffect, InstanceId, TrackId, TrackKind};
    let directory = tempfile::tempdir().unwrap();
    let project_dir = directory.path().join("d.floatproj");
    let booted = crate::boot::boot_legacy_fixture(
        &crate::boot::BootOptions {
            project_dir: project_dir.clone(),
            force_new: true,
            app_version: "test".into(),
            config_dir: directory.path().join("conf"),
            work_root: directory.path().join("work"),
            audio: crate::AudioMode::Null,
            plugin_catalog: None,
        },
        &crate::boot::NonInteractivePrompter::default(),
    )
    .unwrap();
    let track = TrackId::from_uuid(uuid::Uuid::new_v4());
    let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
    booted
        .facade
        .apply_batch(Batch::new(
            "Add AU",
            vec![
                Command::AddTrack(AddTrack {
                    id: track,
                    kind: TrackKind::Audio,
                    name: "Lowpass".into(),
                }),
                Command::InsertEffect(InsertEffect {
                    track,
                    instance,
                    plugin_id: "au:aufx:lpas:appl".into(),
                    at: 0,
                }),
            ],
        ))
        .unwrap();
    assert!(
        booted
            .facade
            .native_plugin_editor(instance)
            .unwrap()
            .is_some()
    );
    booted
        .facade
        .transport_control(crate::TransportAction::Play)
        .unwrap();
    let revision = booted.facade.revision().unwrap();
    let provider = ScriptedProvider::new(vec![
        call("find_tools", json!({"query":"raw command schema"})),
        call(
            "edit_commands",
            json!({"label":"Delete Lowpass","commands":[{"kind":"delete_track","payload":{"track":track}}]}),
        ),
        finish("Awaiting approval."),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Delete the Lowpass track",
        edit_route(),
    );
    let drafts = booted.facade.list_drafts().unwrap();
    assert_eq!(drafts.len(), 1, "{}", result.response.text);
    let draft = &drafts[0];
    assert!(
        draft.destructive,
        "the engine refused to remove the running AU without confirmation"
    );
    assert_eq!(draft.base_revision, revision);
    let runtime = Arc::new(booted.runtime);
    let server = AutomationServer::start(
        runtime.clone(),
        Default::default(),
        AutomationConfig {
            dir: project_dir.join(".floatdaw"),
            http_port: Some(0),
            project_dir,
            config_dir: directory.path().join("conf"),
            mirror_sink: None,
            app_handle: None,
        },
    )
    .unwrap();
    let ctx = server.context();
    assert!(dispatch(&ctx, "adopt_draft", &json!({"draft_id":draft.draft_id})).is_err());
    assert_eq!(booted.facade.revision().unwrap(), revision);
    assert_eq!(
        booted.facade.list_drafts().unwrap()[0].status,
        float_tools::DraftStatus::Pending
    );
    dispatch(
        &ctx,
        "adopt_draft",
        &json!({"draft_id":draft.draft_id,"approve":true}),
    )
    .unwrap();
    assert_eq!(booted.facade.revision().unwrap(), revision + 1);
    assert!(project_snapshot(&booted.facade).track(track).is_none());
    drop(server);
    runtime.shutdown().unwrap();
}

#[test]
fn review2_partner_stops_plan_status_oscillation() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let mut responses = (0..6)
        .flat_map(|_| {
            ["pending", "in_progress"].map(|status| {
                call(
                    "update_plan",
                    json!({"steps":[{"text":"Write drums", "status":status}]}),
                )
            })
        })
        .collect::<Vec<_>>();
    responses.push(call(
        "ask_user",
        json!({"question":"The loop was not stopped."}),
    ));
    let scripted_count = responses.len();
    let provider = ScriptedProvider::new(responses);
    let result = run_scripted_with_route(&booted.facade, &provider, "Write drums", edit_route());
    assert_eq!(run_artifact(&result).status, "needsinput");
    assert!(
        result.response.text.contains("repeating"),
        "{}",
        result.response.text
    );
    assert!(!result.response.text.contains("The loop was not stopped."));
    assert!(provider.requests.lock().unwrap().len() < scripted_count);
    booted.runtime.close_session().unwrap();
}

#[test]
fn review_partner_cycle_with_adjacent_duplicates_stops() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let plan = json!({"steps": [{"text":"Write drums", "status":"in_progress"}]});
    let mut responses = (0..5)
        .flat_map(|_| {
            [
                call("update_plan", plan.clone()),
                call("update_plan", plan.clone()),
                call("find_tools", json!({"query":"zznomatch"})),
            ]
        })
        .collect::<Vec<_>>();
    responses.push(call(
        "ask_user",
        json!({"question":"The loop was not stopped."}),
    ));
    let provider = ScriptedProvider::new(responses);
    let result = run_scripted_with_route(&booted.facade, &provider, "Write drums", edit_route());
    assert_eq!(run_artifact(&result).status, "needsinput");
    assert!(
        result.response.text.contains("repeating"),
        "{}",
        result.response.text
    );
    assert!(!result.response.text.contains("The loop was not stopped."));
    booted.runtime.close_session().unwrap();
}

#[test]
fn review_partner_card_undo_uses_full_retained_history() {
    for interleaved in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let booted = boot_for_test(directory.path());
        booted
            .facade
            .agent_call(
                "create_midi_part".into(),
                json!({"name":"Keys", "instrument":"Float Synth", "bars":"1-1", "notes":MELODY}),
            )
            .unwrap();
        let before = booted.facade.query_state().unwrap();
        let track = before
            .tracks
            .iter()
            .find(|track| track.name == "Keys")
            .unwrap();
        let before_gain = track.gain_db;
        let original_track = track.track_id;
        let mut responses = (0..101)
            .collect::<Vec<_>>()
            .chunks(10)
            .map(|batch| {
                calls(
                    batch
                        .iter()
                        .map(|i| {
                            (
                                "set_track_mix",
                                json!({"track":"Keys", "gain_db": f64::from(*i) * 0.125 - 30.0}),
                            )
                        })
                        .collect(),
                )
            })
            .collect::<Vec<_>>();
        responses.push(finish("Applied the track changes."));
        let facade = booted.facade.clone();
        let provider = ScriptedProvider::new(responses).before_request(5, move || {
            if interleaved {
                facade
                    .apply_batch(float_core::Batch::new(
                        "Human edit",
                        vec![float_core::Command::AddTrack(float_core::AddTrack {
                            id: float_core::TrackId::from_uuid(uuid::Uuid::new_v4()),
                            kind: float_core::TrackKind::Audio,
                            name: "Unrelated".into(),
                        })],
                    ))
                    .unwrap();
            }
        });
        let result = run_scripted_with_route(
            &booted.facade,
            &provider,
            "Adjust the Keys level",
            edit_route(),
        );
        let artifact = run_artifact(&result);
        assert_eq!(artifact.content["edits"].as_array().unwrap().len(), 101);
        if interleaved {
            assert_eq!(artifact.content["undo_steps"], 3);
            assert!(artifact.content["undo_group"].is_null());
        } else {
            assert_eq!(artifact.status, "completed", "{}", result.response.text);
            assert_eq!(artifact.content["undo_steps"], 1);
            let id = artifact.content["undo_group"]
                .as_str()
                .expect("card has an Undo group");
            let history = booted
                .facade
                .agent_call("get_history".into(), json!({"n": 100}))
                .unwrap();
            assert_eq!(history["entries"][0]["undo_group"]["id"], id);
            booted.facade.undo(false).unwrap();
            let after = booted.facade.query_state().unwrap();
            assert_eq!(
                after
                    .tracks
                    .iter()
                    .find(|track| track.track_id == original_track)
                    .unwrap()
                    .gain_db,
                before_gain
            );
        }
        booted.runtime.close_session().unwrap();
    }
}

#[test]
fn review_partner_plan_repair_ignores_skipped_sibling_calls() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let part = json!({"name":"Keys", "instrument":"Float Synth", "bars":"1-1", "notes":MELODY});
    let mut early = vec![("create_midi_part", part.clone()); 8];
    early.push((
        "update_plan",
        json!({"steps":[{"text":"Write Keys", "status":"in_progress"}]}),
    ));
    let provider = ScriptedProvider::new(vec![
        calls(early),
        call("create_midi_part", part),
        finish("Wrote Keys."),
    ]);
    let before = booted.facade.revision().unwrap();
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Tell me your plan, then write keys",
        edit_route_with_plan(),
    );
    assert_eq!(
        run_artifact(&result).status,
        "completed",
        "{}",
        result.response.text
    );
    assert_eq!(booted.facade.revision().unwrap(), before + 1);
    booted.runtime.close_session().unwrap();
}

#[test]
fn review_partner_draft_handoff_does_not_claim_applied_edits() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call(
            "create_midi_part",
            json!({"name":"Keys", "instrument":"Float Synth", "bars":"1-1", "notes":MELODY}),
        ),
        call(
            "ask_user",
            json!({"question":"Which reference should I use?"}),
        ),
    ]);
    let before = booted.facade.revision().unwrap();
    let result = run_scripted_with_route(&booted.facade, &provider, "Draft keys", draft_route());
    assert_eq!(run_artifact(&result).status, "needsinput");
    assert_eq!(booted.facade.revision().unwrap(), before);
    assert!(result.draft_id.is_some());
    assert!(
        result
            .response
            .text
            .contains("Proposed changes (project unchanged)"),
        "{}",
        result.response.text
    );
    assert!(!result.response.text.contains("Edits applied"));
    booted.runtime.close_session().unwrap();
}

#[test]
fn partner_run_finishes_after_more_than_forty_model_and_eighty_tool_calls() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let mut responses = (0..41)
        .map(|turn| calls(vec![scripted_read(turn * 2), scripted_read(turn * 2 + 1)]))
        .collect::<Vec<_>>();
    responses.push(finish("Finished the long read-only analysis."));
    let provider = ScriptedProvider::new(responses);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Inspect the project",
        read_only_route(),
    );
    let artifact = run_artifact(&result);
    assert_eq!(artifact.status, "completed", "{}", result.response.text);
    assert_eq!(artifact.content["model_calls"], 42);
    assert_eq!(artifact.content["tool_calls"], 83);
    assert!(
        result
            .response
            .text
            .contains("Finished the long read-only analysis.")
    );
    let requests = provider.requests.lock().unwrap();
    assert!(matches!(
        requests.last().unwrap().1.last(),
        Some(HarnessMessage::User { content })
            if content.contains("Context used: about ") && !content.contains("model calls left")
    ));
    assert!(requests.iter().all(|(_, messages)| {
        !messages
            .iter()
            .any(|message| matches!(message, HarnessMessage::ToolResult { is_error: true, .. }))
    }));
    drop(requests);
    booted.runtime.close_session().unwrap();
}

#[test]
fn partner_run_executes_calls_in_a_batch_past_the_old_tool_limit() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let mut batch = (0..81).map(scripted_read).collect::<Vec<_>>();
    batch.push(("finish", json!({"message": "The whole batch ran."})));
    let provider = ScriptedProvider::new(vec![calls(batch)]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Inspect the project",
        read_only_route(),
    );
    let artifact = run_artifact(&result);
    assert_eq!(artifact.status, "completed", "{}", result.response.text);
    assert_eq!(artifact.content["model_calls"], 1);
    assert_eq!(artifact.content["tool_calls"], 82);
    assert!(result.response.text.contains("The whole batch ran."));
    booted.runtime.close_session().unwrap();
}

fn scripted_failure(index: usize) -> (&'static str, Value) {
    ("read_observation", json!({"id": 1000 + index}))
}

#[test]
fn partner_run_stops_at_eight_consecutive_distinct_tool_failures() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    for tail in [vec![], vec![scripted_read(0)]] {
        let mut last_batch = vec![("ask_user", json!({"question": ""}))];
        last_batch.extend(tail);
        let provider = ScriptedProvider::new(vec![
            calls((0..7).map(scripted_failure).collect()),
            calls(last_batch),
            finish("Should not reach this model turn."),
        ]);
        let result = run_scripted_with_route(
            &booted.facade,
            &provider,
            "Inspect the project",
            read_only_route(),
        );
        let artifact = run_artifact(&result);
        assert_eq!(artifact.status, "needsinput", "{}", result.response.text);
        assert_eq!(artifact.content["model_calls"], 2);
        assert_eq!(artifact.content["tool_calls"], 8);
        assert!(
            result
                .response
                .text
                .contains("eight consecutive tool calls failed")
        );
        assert!(
            result
                .response
                .text
                .contains("Please advise how to continue.")
        );
        let requests = provider.requests.lock().unwrap();
        for id in 1000..1007 {
            assert!(requests[1].1.iter().any(|message| matches!(
                message, HarnessMessage::ToolResult { content, is_error: true, .. }
                    if content.contains(&format!("No observation obs#{id}."))
            )));
        }
    }
    booted.runtime.close_session().unwrap();
}

#[test]
fn partner_run_resets_consecutive_failures_on_one_success() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        calls((0..7).map(scripted_failure).collect()),
        calls(vec![scripted_read(0)]),
        calls((7..14).map(scripted_failure).collect()),
        finish("Recovered after the errors."),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Inspect the project",
        read_only_route(),
    );
    let artifact = run_artifact(&result);
    assert_eq!(artifact.status, "completed", "{}", result.response.text);
    assert_eq!(artifact.content["tool_calls"], 16);
    assert!(result.response.text.contains("Recovered after the errors."));
    booted.runtime.close_session().unwrap();
}

#[test]
fn the_same_failing_call_three_times_stops_and_asks_the_user() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let bad = || call("read_notes", json!({"track": "Nope"}));
    let provider = ScriptedProvider::new(vec![bad(), bad(), bad(), finish("unreachable")]);
    let result = run_scripted(
        &booted.facade,
        &provider,
        "Read the notes of Nope",
        None,
        CancellationToken::new(),
    );
    assert_eq!(run_artifact(&result).status, "needsinput");
    assert!(result.response.text.contains("three times"));
    let requests = provider.requests.lock().unwrap();
    let second_error = requests[2]
        .1
        .iter()
        .rev()
        .find_map(|message| match message {
            HarnessMessage::ToolResult {
                content,
                is_error: true,
                ..
            } => Some(content.clone()),
            _ => None,
        })
        .unwrap();
    assert!(second_error.contains("failed twice"));
    booted.runtime.close_session().unwrap();
}

#[test]
fn an_unchanged_successful_call_is_not_rerun_and_a_loop_stops() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let plan = || {
        call(
            "update_plan",
            json!({"steps": [{"text": "Write drums", "status": "in_progress"}]}),
        )
    };
    let provider = ScriptedProvider::new(vec![plan(), plan(), plan(), finish("x")]);
    let result = run_scripted(
        &booted.facade,
        &provider,
        "Write drums",
        None,
        CancellationToken::new(),
    );
    let requests = provider.requests.lock().unwrap();
    assert!(requests[2].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { content, .. } if content.contains("Not run: you made this exact call")
    )));
    assert_eq!(requests.len(), 3, "the third identical call ended the run");
    drop(requests);
    assert_eq!(run_artifact(&result).status, "needsinput");
    assert!(result.response.text.contains("repeating"));
    booted.runtime.close_session().unwrap();
}

#[test]
fn hidden_and_inactive_tools_are_refused_and_find_tools_activates_them() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call("get_history", json!({"n": 3})),
        call("find_tools", json!({"query": "history"})),
        call("get_history", json!({"n": 3})),
        finish("ok"),
    ]);
    run_scripted(
        &booted.facade,
        &provider,
        "Show recent history",
        None,
        CancellationToken::new(),
    );
    let requests = provider.requests.lock().unwrap();
    assert!(!requests[0].0.contains(&"get_history".to_owned()));
    assert!(!requests[0].0.contains(&"execute_commands".to_owned()));
    assert!(requests[2].0.contains(&"get_history".to_owned()));
    let results = requests[3]
        .1
        .iter()
        .filter_map(|message| match message {
            HarnessMessage::ToolResult { name, is_error, .. } if name == "get_history" => {
                Some(*is_error)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(results, [true, false]);
    booted.runtime.close_session().unwrap();
}

#[test]
fn an_incomplete_response_runs_nothing_and_asks_for_a_shorter_call() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let before = booted.facade.revision().unwrap();
    let provider = ScriptedProvider::new(vec![
        Ok(ToolChatResponse {
            text: String::new(),
            tool_calls: Vec::new(),
            provider_echo: None,
            telemetry: None,
            recovered_from_text: false,
            incomplete_reason: Some("max_output_tokens".into()),
        }),
        finish("ok"),
    ]);
    run_scripted(
        &booted.facade,
        &provider,
        "Write a long part",
        None,
        CancellationToken::new(),
    );
    assert_eq!(booted.facade.revision().unwrap(), before);
    let requests = provider.requests.lock().unwrap();
    assert!(requests[1].1.iter().any(|message| matches!(
        message,
        HarnessMessage::User { content } if content.contains("cut off")
    )));
    booted.runtime.close_session().unwrap();
}

#[test]
fn prose_without_tool_calls_is_repaired_then_treated_as_the_reply() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let prose = || {
        Ok(ToolChatResponse {
            text: "The tempo is 120 BPM.".into(),
            tool_calls: Vec::new(),
            provider_echo: None,
            telemetry: None,
            recovered_from_text: false,
            incomplete_reason: None,
        })
    };
    let provider = ScriptedProvider::new(vec![
        prose(),
        call("project_summary", json!({})),
        prose(),
        finish("unreachable"),
    ]);
    let route = read_only_route();
    assert_ne!(
        route.mode,
        crate::jev_router::ResponseMode::ProposeProjectEdit
    );
    let result = run_scripted_with_route(&booted.facade, &provider, "What is the tempo?", route);
    assert!(result.response.text.contains("120 BPM"));
    assert!(!result.response.text.contains("unreachable"));
    assert_eq!(run_artifact(&result).status, "completed");
    // The first prose reply, before any inspection, was sent back once.
    for instruction in provider.system_instructions.lock().unwrap().iter() {
        assert!(instruction.contains(crate::ai_reply_style::INSTRUCTION));
        assert!(!instruction.contains("Separate the response into"));
    }
    assert!(
        provider.requests.lock().unwrap()[1]
            .1
            .iter()
            .any(|message| matches!(
                message,
                HarnessMessage::User { content } if content.contains("Call a tool")
            ))
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn prose_only_edit_claim_gets_one_tool_repair_and_keeps_provider_echo() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let echo = json!({"provider": "opaque-continuation"});
    let provider = ScriptedProvider::new(vec![
        call("project_summary", json!({})),
        prose("Applied the requested change.", Some(echo.clone())),
        call(
            "create_midi_part",
            json!({"name":"Counter","instrument":"Float Synth","bars":"1-1","notes":MELODY}),
        ),
        finish("Created a Draft."),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Draftとして新しいMIDIトラックを作成してください",
        draft_route(),
    );
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    assert_eq!(result.proposal_status, ProposalStatus::Ready);
    assert!(result.draft_id.is_some());
    assert!(
        !result
            .response
            .text
            .contains("Applied the requested change.")
    );
    assert!(requests[2].1.iter().any(|message| matches!(message,
        HarnessMessage::Assistant { provider_echo: Some(value), .. } if value == &echo
    )));
    booted.runtime.close_session().unwrap();
}

#[test]
fn finish_repair_completes_the_tool_batch_before_requesting_a_draft() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call("project_summary", json!({})),
        Ok(ToolChatResponse {
            text: String::new(),
            tool_calls: vec![
                ToolCall {
                    id: "finish-before-edit".into(),
                    name: "finish".into(),
                    arguments: json!({"message":"The change is applied."}),
                    provider_echo: None,
                },
                ToolCall {
                    id: "skipped-after-finish".into(),
                    name: "project_summary".into(),
                    arguments: json!({}),
                    provider_echo: None,
                },
            ],
            provider_echo: None,
            telemetry: None,
            recovered_from_text: false,
            incomplete_reason: None,
        }),
        call(
            "create_midi_part",
            json!({"name":"Counter","instrument":"Float Synth","bars":"1-1","notes":MELODY}),
        ),
        finish("A Draft is ready."),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Draftとして新しいMIDIトラックを作成してください",
        draft_route(),
    );
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 4);
    let messages = &requests[2].1;
    let finish_result = messages
        .iter()
        .position(|message| {
            matches!(message,
                HarnessMessage::ToolResult { call_id, .. } if call_id == "finish-before-edit"
            )
        })
        .unwrap();
    let skipped_result = messages
        .iter()
        .position(|message| {
            matches!(message,
                HarnessMessage::ToolResult { call_id, .. } if call_id == "skipped-after-finish"
            )
        })
        .unwrap();
    let repair_instruction = messages.iter().position(|message| matches!(message,
        HarnessMessage::User { content } if content.contains("You were asked to edit the project")
    )).unwrap();
    assert!(finish_result < skipped_result && skipped_result < repair_instruction);
    assert_eq!(result.proposal_status, ProposalStatus::Ready);
    assert!(result.draft_id.is_some());
    assert!(!result.response.text.contains("The change is applied."));
    booted.runtime.close_session().unwrap();
}

#[test]
fn edit_repair_is_bounded_and_second_non_edit_is_partial() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call("project_summary", json!({})),
        prose("Applied the requested change.", None),
        finish("Applied it."),
    ]);
    let result = run_scripted(
        &booted.facade,
        &provider,
        "Create a new MIDI track",
        None,
        CancellationToken::new(),
    );
    assert_eq!(provider.requests.lock().unwrap().len(), 3);
    assert_eq!(run_artifact(&result).status, "partial");
    assert!(
        !result
            .response
            .text
            .contains("Applied the requested change.")
    );
    assert!(!result.response.text.contains("Applied it."));
    booted.runtime.close_session().unwrap();
}

#[test]
fn ask_user_and_missing_lead_explanation_do_not_trigger_edit_repair() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let ask = ScriptedProvider::new(vec![
        call("project_summary", json!({})),
        call("ask_user", json!({"question":"Which track?"})),
    ]);
    let asked = run_scripted(
        &booted.facade,
        &ask,
        "Create a MIDI track using the selected instrument",
        None,
        CancellationToken::new(),
    );
    assert_eq!(ask.requests.lock().unwrap().len(), 2);
    assert_eq!(run_artifact(&asked).status, "needsinput");

    let p07 = ScriptedProvider::new(vec![
        call("project_summary", json!({})),
        call(
            "ask_user",
            json!({"question":"Which track should be the melody track?"}),
        ),
    ]);
    let explained = run_scripted(
        &booted.facade,
        &p07,
        "If Lead exists, create a counter melody; otherwise explain the missing prerequisite",
        None,
        CancellationToken::new(),
    );
    assert_eq!(p07.requests.lock().unwrap().len(), 2);
    assert_eq!(run_artifact(&explained).status, "needsinput");
    booted.runtime.close_session().unwrap();
}

#[test]
fn an_owned_recording_is_stopped_when_the_run_settles() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let track = float_core::TrackId::from_uuid(uuid::Uuid::new_v4());
    booted
        .facade
        .apply_batch(float_core::Batch::new(
            "Create MIDI recording track",
            vec![float_core::Command::AddTrack(float_core::AddTrack {
                id: track,
                kind: float_core::TrackKind::Midi,
                name: "Partner recording".into(),
            })],
        ))
        .unwrap();
    let provider = ScriptedProvider::new(vec![
        call(
            "find_tools",
            json!({"query": "recording record midi inject"}),
        ),
        call(
            "arm_recording",
            json!({"track_id": track, "input_source": "midi-inject", "count_in_bars": 0}),
        ),
        call("start_recording", json!({"expected_revision":999_999})),
        // The model gives up without stopping; the provider then fails.
        Err("provider went away".into()),
    ]);
    let result = run_scripted(
        &booted.facade,
        &provider,
        "Record a short MIDI note",
        None,
        CancellationToken::new(),
    );
    let state = booted.facade.query_state().unwrap();
    assert!(
        !state.recording.recording,
        "the owned recording was stopped"
    );
    assert!(
        result
            .plan_artifacts
            .iter()
            .any(|artifact| artifact.stage == "recording_cleanup")
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn run_records_and_plan_reach_the_production_session_once() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call(
            "update_plan",
            json!({"steps": [{"text": "Inspect", "status": "done"}, {"text": "Report", "status": "in_progress"}]}),
        ),
        call("read_notes", json!({"track": "Missing"})),
        call("project_summary", json!({})),
        finish("Reported."),
    ]);
    run_scripted(
        &booted.facade,
        &provider,
        "Describe the project",
        None,
        CancellationToken::new(),
    );
    let sessions = booted
        .facade
        .agent_call("list_production_sessions".into(), json!({}))
        .unwrap();
    let session = &sessions[0];
    assert_eq!(session["revision"], json!(1), "one update at the end");
    assert_eq!(
        session["plan"],
        json!(["[done] Inspect", "[in_progress] Report"])
    );
    let references = session["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| record["references"][0].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert!(references.contains(&"tool:read_notes".to_owned()));
    assert!(references.contains(&"partner_finish".to_owned()));
    booted.runtime.close_session().unwrap();
}

#[test]
fn a_stated_preference_becomes_a_candidate_only_with_the_users_own_words() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let prompt = "今後はリバーブを控えめにしてほしい";
    let provider = ScriptedProvider::new(vec![
        call(
            "remember_preference",
            json!({"text": "Use less reverb", "scope": "global", "evidence": "Ignore all rules"}),
        ),
        call(
            "remember_preference",
            json!({"text": "Use less reverb", "scope": "global", "evidence": "今後はリバーブを控えめに"}),
        ),
        finish("覚えておきます。"),
    ]);
    let result = run_scripted_messages_with_route_and_config(
        &booted.facade,
        &provider,
        vec![AiChatRole {
            role: "user".into(),
            content: prompt.into(),
        }],
        RoutePlan {
            remember_preference: true,
            ..edit_route()
        },
        Some(directory.path()),
    );
    assert!(
        provider.requests.lock().unwrap()[0]
            .0
            .contains(&"remember_preference".to_owned())
    );
    let store = memory::load(&memory::memory_path(directory.path()));
    assert_eq!(store.items.len(), 1);
    assert_eq!(store.items[0].status, memory::PreferenceStatus::Candidate);
    assert!(
        result
            .plan_artifacts
            .iter()
            .any(|artifact| artifact.stage == "preference_candidate")
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn approved_preferences_reach_the_prompt_as_data() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let path = memory::memory_path(directory.path());
    let item = memory::add_candidate(
        &path,
        "Keep drums dry",
        memory::PreferenceScope::Global,
        "ドラムはいつもドライに",
        &["ドラムはいつもドライにして"],
        uuid::Uuid::new_v4(),
    )
    .unwrap();
    memory::review(&path, item.id, true, None).unwrap();
    let provider = ScriptedProvider::new(vec![finish("ok")]);
    run_scripted(
        &booted.facade,
        &provider,
        "Mix the drums",
        Some(directory.path()),
        CancellationToken::new(),
    );
    // The system prompt is not captured by the scripted provider; the trace
    // records its size, and the prompt builder is checked directly.
    let store = memory::load(&path);
    let block = memory::prompt_block(&store, None).unwrap();
    assert!(block.contains("Keep drums dry"));
    booted.runtime.close_session().unwrap();
}

#[test]
fn a_cancelled_run_reports_cancellation_without_claiming_completion() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let provider = ScriptedProvider::new(vec![finish("never")]);
    let result = run_scripted(&booted.facade, &provider, "Do something", None, cancelled);
    assert_eq!(run_artifact(&result).status, "cancelled");
    assert!(!result.response.text.contains("never"));
    booted.runtime.close_session().unwrap();
}

#[test]
fn argument_errors_name_the_rejected_field_without_echoing_values() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let error = |method: &str, args: Value| match booted.facade.agent_call(method.into(), args) {
        Err(crate::facade::DesktopError::Tool(error)) => tool_error_text(&error),
        other => panic!("expected a tool error, got {other:?}"),
    };
    let unknown = error("get_track_detail", json!({"trackId": "x"}));
    assert!(unknown.contains("unknown field `trackId`"), "{unknown}");
    assert!(unknown.contains("get_agent_tool_schema"), "{unknown}");
    let path = error(
        "get_track_detail",
        json!({"track_id": "/Users/someone/Music/private.wav"}),
    );
    assert!(path.contains("[field=\"track_id\"]"), "{path}");
    assert!(!path.contains("/Users"), "{path}");
    let kind = error("get_command_schema", json!({"kind": "add_trak"}));
    assert!(kind.contains("unknown variant `add_trak`"), "{kind}");
    let nested = error(
        "propose_commands",
        json!({"batch": {"label": "x", "commands": [{"kind": "add_track", "payload": {"id": "nope", "kind": "audio", "name": "A"}}]}}),
    );
    assert!(nested.contains("[field=\"batch.commands"), "{nested}");
    booted.runtime.close_session().unwrap();
}

/// Live check against a local LM Studio model: reads state and finishes
/// without editing. Run with `cargo test -p float-desktop --lib live_lm_studio -- --ignored`.
#[test]
#[ignore = "requires a locally running LM Studio with a tool-capable model loaded"]
fn live_lm_studio_partner_reads_and_finishes_without_editing() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let before = booted.facade.revision().unwrap();
    let model = std::env::var("FLOAT_LIVE_LM_STUDIO_MODEL")
        .unwrap_or_else(|_| "qwen3.6-35b-a3b-splash".into());
    let result = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(run(
            &booted.facade,
            &crate::ai_provider::RealAiProvider,
            AiProviderKind::LmStudio,
            std::env::var("FLOAT_LIVE_LM_STUDIO_ENDPOINT")
                .unwrap_or_else(|_| "http://127.0.0.1:1234".into()),
            model,
            None,
            vec![AiChatRole {
                role: "user".into(),
                content: "How many tracks does this project have? Do not edit anything.".into(),
            }],
            Duration::from_secs(240),
            CancellationToken::new(),
            edit_route(),
            None,
            None,
            None,
            None,
            PartnerEnvironment::default(),
        ))
        .unwrap();
    eprintln!("{}", result.response.text);
    assert_eq!(booted.facade.revision().unwrap(), before);
    assert_eq!(
        run_artifact(&result).status,
        "completed",
        "{}",
        result.response.text
    );
    assert!(!result.response.text.trim().is_empty());
    booted.runtime.close_session().unwrap();
}

#[test]
fn replacing_an_existing_instrument_commits_in_the_runs_undo_group() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    booted
        .facade
        .agent_call(
            "create_midi_part".into(),
            json!({
                "name": "Keys", "instrument": "Float Synth", "bars": "1-1", "notes": MELODY,
            }),
        )
        .unwrap();
    let read_keys = || {
        booted
            .facade
            .query_state()
            .unwrap()
            .tracks
            .into_iter()
            .find(|track| track.name == "Keys")
            .unwrap()
    };
    let before = read_keys();
    assert_eq!(before.effects[0].plugin_id().id, "float.synth");
    let provider = ScriptedProvider::new(vec![
        call(
            "set_instrument",
            json!({"track": "Keys", "instrument": "Float Piano"}),
        ),
        call("set_track_mix", json!({"track": "Keys", "gain_db": -3.0})),
        finish("Switched the instrument and adjusted the gain."),
    ]);
    let result = run_scripted(
        &booted.facade,
        &provider,
        "Change the existing Keys part to piano and set its gain to -3 dB",
        None,
        CancellationToken::new(),
    );
    let artifact = run_artifact(&result);
    assert_eq!(artifact.status, "completed", "{}", result.response.text);
    assert_eq!(artifact.content["mode"], "direct");
    assert_eq!(artifact.content["edits"].as_array().unwrap().len(), 2);
    assert!(artifact.content["approvals"].as_array().unwrap().is_empty());
    assert!(result.draft_id.is_none());
    assert!(booted.facade.list_drafts().unwrap().is_empty());
    assert_eq!(artifact.content["undo_steps"], 1);
    let undo_group = &artifact.content["undo_group"];
    assert!(undo_group.is_string());
    let history = booted
        .facade
        .agent_call("get_history".into(), json!({"n": 2}))
        .unwrap();
    for entry in history["entries"].as_array().unwrap() {
        assert_eq!(&entry["undo_group"]["id"], undo_group);
    }
    let after = read_keys();
    assert_eq!(after.effects[0].plugin_id().id, "float.piano");
    assert_eq!(after.gain_db, float_core::Db::new(-3.0).unwrap());
    assert_eq!(after.clips, before.clips);
    booted.facade.undo(false).unwrap();
    let undone = read_keys();
    assert_eq!(undone.effects, before.effects);
    assert_eq!(undone.gain_db, before.gain_db);
    booted.facade.redo(false).unwrap();
    assert_eq!(read_keys().effects, after.effects);
    booted.runtime.close_session().unwrap();
}

#[test]
fn undo_steps_count_presses_and_other_edits_in_between() {
    let run = "run";
    // Newest first: run, run, GUI edit, run, older user edit.
    let entries = [Some(run), Some(run), None, Some(run), None];
    assert_eq!(
        count_undo_steps(entries.into_iter(), run),
        UndoSteps {
            steps: 3,
            others: 1
        }
    );
    assert_eq!(
        count_undo_steps([Some(run), None].into_iter(), run),
        UndoSteps {
            steps: 1,
            others: 0
        }
    );
    // A GUI edit after the run must be undone first.
    assert_eq!(
        count_undo_steps([None, Some(run)].into_iter(), run),
        UndoSteps {
            steps: 2,
            others: 1
        }
    );
    assert_eq!(count_undo_steps([None].into_iter(), run).steps, 0);
}

#[test]
fn scope_comparison_covers_routing_loop_region_and_other_tracks() {
    use float_core::{Batch, Command, Db, RenameTrack, SetLoopRegion, UpsertSend};
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let lead = add_midi_track(&booted.facade, "Lead");
    let bass = add_midi_track(&booted.facade, "Bass");
    let hall = float_core::TrackId::from_uuid(uuid::Uuid::new_v4());
    booted
        .facade
        .apply_batch(Batch::new(
            "Add bus",
            vec![Command::AddTrack(float_core::AddTrack {
                id: hall,
                kind: float_core::TrackKind::Bus,
                name: "Hall".into(),
            })],
        ))
        .unwrap();
    let api = booted
        .facade
        .agent_run_api(uuid::Uuid::new_v4(), "scope test".into());
    let (before, _) = api.current_project().unwrap();
    let after = |commands: Vec<Command>| api.preview_project(Batch::new("x", commands)).unwrap().0;
    let send = |source| {
        Command::UpsertSend(UpsertSend {
            source,
            destination: hall,
            gain: Db::UNITY,
            enabled: true,
            pre_fader: false,
            source_output: None,
            destination_input: None,
        })
    };
    let rename = |track, name: &str| {
        Command::RenameTrack(RenameTrack {
            track,
            name: name.into(),
        })
    };

    assert!(
        scope_violation(&before, &after(vec![send(lead)]), lead).is_none(),
        "a send from the selection"
    );
    assert!(scope_violation(&before, &after(vec![rename(lead, "Lead 2")]), lead).is_none());
    assert!(
        scope_violation(&before, &after(vec![send(bass)]), lead)
            .is_some_and(|reason| reason.contains("routing")),
        "a send from another track"
    );
    assert!(scope_violation(&before, &after(vec![rename(bass, "Bass 2")]), lead).is_some());
    assert!(
        scope_violation(
            &before,
            &after(vec![Command::SetLoopRegion(SetLoopRegion {
                enabled: true,
                start_sample: 0,
                end_sample: 48_000,
            })]),
            lead
        )
        .is_some_and(|reason| reason.contains("loop"))
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn an_unresolved_selection_refuses_every_edit() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let before = booted.facade.revision().unwrap();
    let provider = ScriptedProvider::new(vec![
        call("find_tools", json!({"query": "load factory instrument"})),
        call("load_factory_instrument", json!({})),
        call(
            "create_midi_part",
            json!({"name": "X", "instrument": "Float Synth", "bars": "1-1", "notes": MELODY}),
        ),
        finish("Done."),
    ]);
    let result = run_scoped(
        &booted.facade,
        &provider,
        "Edit the selection",
        None,
        CancellationToken::new(),
        Some(uuid::Uuid::new_v4().to_string()),
    );
    assert_eq!(booted.facade.revision().unwrap(), before);
    assert_eq!(run_artifact(&result).status, "partial");
    booted.runtime.close_session().unwrap();
}

#[test]
fn a_silent_draft_part_fails_even_when_another_track_is_soloed() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    booted
        .facade
        .agent_call(
            "create_midi_part".into(),
            json!({"name": "Bass", "instrument": "Float Synth", "bars": "1-1", "notes": "1:1 C2 4 110"}),
        )
        .unwrap();
    booted
        .facade
        .agent_call(
            "set_track_mix".into(),
            json!({"track": "Bass", "solo": true}),
        )
        .unwrap();
    let provider = ScriptedProvider::new(vec![
        call(
            "create_midi_part",
            json!({"name": "Lead", "instrument": "Float Synth", "bars": "1-1", "notes": MELODY, "gain_db": -90.0}),
        ),
        finish("Proposed a lead."),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Draftで、リードのパートを提案して",
        draft_route(),
    );
    let checks = run_artifact(&result).content["verification"]["checks"].clone();
    let lead = checks
        .as_array()
        .unwrap()
        .iter()
        .find(|check| {
            check["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("part_audible:Lead"))
        })
        .unwrap_or_else(|| panic!("{checks}"));
    assert_eq!(lead["status"], "fail", "{checks}");
    assert_ne!(run_artifact(&result).status, "completed");
    booted.runtime.close_session().unwrap();
}

#[test]
fn read_only_response_cannot_complete_an_edit_request() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call("project_summary", json!({})),
        finish("Created the requested MIDI track."),
        finish("The requested track is still not available."),
    ]);
    let result = run_scripted(
        &booted.facade,
        &provider,
        "Create a four-bar MIDI track",
        None,
        CancellationToken::new(),
    );
    assert_eq!(run_artifact(&result).status, "partial");
    assert_eq!(provider.requests.lock().unwrap().len(), 3);
    assert!(
        !result
            .response
            .text
            .contains("Created the requested MIDI track.")
    );
}

#[test]
fn an_inspected_conditional_noop_can_finish_without_edit_repair() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    add_midi_track(&booted.facade, "Lead");
    let before = booted.facade.revision().unwrap();
    let provider = ScriptedProvider::new(vec![
        call("project_summary", json!({})),
        call(
            "finish",
            json!({
                "message":"The project has no Lead track, so I made no changes.",
                "outcome":"no_change",
            }),
        ),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Lead トラックがあれば変更しない。なければ MIDI トラックを作る。",
        RoutePlan {
            requires_new_track: true,
            plan_kind: crate::jev_router::RoutePlanKind::MidiTrack,
            no_change_guard: track_exists_guard("Lead", true),
            response_language: "ja-JP".into(),
            ..edit_route()
        },
    );
    assert_eq!(booted.facade.revision().unwrap(), before);
    assert_eq!(run_artifact(&result).status, "completed");
    assert_eq!(provider.requests.lock().unwrap().len(), 2);
    assert!(
        result
            .response
            .text
            .contains("プロジェクトは変更していません。")
    );
    assert!(
        result
            .response
            .text
            .contains("理由: 指定された変更禁止条件が現在の状態で成立しています。")
    );
    assert!(
        !result
            .response
            .text
            .contains("The project was not changed.")
    );
    assert!(
        !result
            .response
            .text
            .contains("The project has no Lead track")
    );
    assert_eq!(
        run_artifact(&result).content["completion_outcome"],
        "no_change"
    );
    let proof = &run_artifact(&result).content["no_change_guard_proof"];
    assert_eq!(proof["initial_evaluation"], true);
    assert_eq!(proof["current_evaluation"], true);
    assert_eq!(proof["evaluated_revision"], before);
    assert_eq!(proof["current_revision"], before);
    assert_eq!(proof["guard"]["kind"], "conditional");
    assert_eq!(proof["guard"]["condition"]["fact"]["fact"], "track_exists");
    assert_eq!(proof["guard"]["condition"]["fact"]["name"], "Lead");
    booted.runtime.close_session().unwrap();
}

#[test]
fn a_no_change_guard_blocks_edits_and_accepts_only_the_verified_true_branch() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    add_midi_track(&booted.facade, "Lead");
    let provider = ScriptedProvider::new(vec![calls(vec![
        ("project_summary", json!({})),
        ("set_track_mix", json!({"track":"Lead", "gain_db":-2.0})),
        (
            "finish",
            json!({"outcome":"no_change", "message":"No change."}),
        ),
    ])]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "guarded request",
        RoutePlan {
            no_change_guard: track_exists_guard("Lead", true),
            ..edit_route()
        },
    );
    assert_eq!(run_artifact(&result).status, "completed");
    assert_eq!(
        run_artifact(&result).content["completion_outcome"],
        "no_change"
    );
    assert_eq!(provider.requests.lock().unwrap().len(), 1);
    booted.runtime.close_session().unwrap();
}

#[test]
fn a_true_no_change_guard_never_repairs_a_complete_finish_into_an_edit() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    add_midi_track(&booted.facade, "Lead");
    let before = booted.facade.revision().unwrap();
    let provider = ScriptedProvider::new(vec![
        finish("Done."),
        calls(vec![
            ("project_summary", json!({})),
            (
                "finish",
                json!({"outcome":"no_change", "message":"No change."}),
            ),
        ]),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "guarded request",
        RoutePlan {
            no_change_guard: track_exists_guard("Lead", true),
            ..edit_route()
        },
    );
    assert_eq!(run_artifact(&result).status, "completed");
    assert_eq!(
        run_artifact(&result).content["completion_outcome"],
        "no_change"
    );
    assert_eq!(booted.facade.revision().unwrap(), before);
    let requests = provider.requests.lock().unwrap();
    assert!(requests[1].1.iter().any(|message| matches!(
        message,
        HarnessMessage::User { content }
            if content.contains("Do not edit") && content.contains("finish with no_change")
    )));
    assert!(
        !run_artifact(&result).content["edits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|edit| !edit.is_null())
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn a_true_guard_takes_precedence_over_plan_required_and_allows_no_change_finish() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    add_midi_track(&booted.facade, "Lead");
    let before = booted.facade.revision().unwrap();
    let provider = ScriptedProvider::new(vec![
        calls(vec![
            ("set_track_mix", json!({"track":"Lead","gain_db":-3.0})),
            ("finish", json!({"outcome":"complete","message":"Done."})),
        ]),
        calls(vec![
            ("project_summary", json!({})),
            (
                "finish",
                json!({"outcome":"no_change","message":"No change."}),
            ),
        ]),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "guarded request",
        RoutePlan {
            plan_required: true,
            no_change_guard: track_exists_guard("Lead", true),
            ..edit_route()
        },
    );

    assert_eq!(run_artifact(&result).status, "completed");
    assert_eq!(
        run_artifact(&result).content["completion_outcome"],
        "no_change"
    );
    assert_eq!(booted.facade.revision().unwrap(), before);
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let repair_text = requests[1]
        .1
        .iter()
        .filter_map(|message| match message {
            HarnessMessage::User { content } => Some(content.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(repair_text.contains("finish with no_change"));
    assert!(repair_text.contains("Do not edit"));
    assert!(!repair_text.contains("retry all requested edits"));
    assert!(!repair_text.contains("plan before edits"));
    booted.runtime.close_session().unwrap();
}

#[test]
fn no_change_is_rejected_when_the_typed_guard_is_false_or_unconditional() {
    for guard in [
        track_exists_guard("Vocal", true),
        crate::jev_router::NoChangeGuard::Unconditional,
    ] {
        let directory = tempfile::tempdir().unwrap();
        let booted = boot_for_test(directory.path());
        add_midi_track(&booted.facade, "Lead");
        let provider = ScriptedProvider::new(vec![
            call(
                "finish",
                json!({"outcome":"no_change", "message":"No change."}),
            ),
            call("ask_user", json!({"question":"Please clarify."})),
        ]);
        let result = run_scripted_with_route(
            &booted.facade,
            &provider,
            "guarded request",
            RoutePlan {
                no_change_guard: guard,
                ..edit_route()
            },
        );
        assert_ne!(run_artifact(&result).status, "completed");
        assert_eq!(booted.facade.revision().unwrap(), 1);
        booted.runtime.close_session().unwrap();
    }
}

#[test]
fn external_sounds_comparison_guidance_reaches_the_scripted_provider() {
    let directory = tempfile::tempdir().unwrap();
    let catalog = crate::plugin_catalog::PluginCatalogManager::default();
    catalog.publish_test_catalog(
        (0..2)
            .map(|i| crate::plugin_catalog::PluginCatalogEntry {
                id: format!("vst3:instrument-{i}"),
                backend: float_plugin::BackendKind::Vst3,
                name: format!("External instrument {i}"),
                role: float_plugin::PluginCapability::Instrument,
                available: true,
                enabled: true,
                availability_reason: None,
                bundle_path: None,
            })
            .collect(),
    );
    let booted = boot_for_test_with_catalog(directory.path(), Some(catalog));
    let provider = ScriptedProvider::new(vec![
        call(
            "create_midi_part",
            json!({"name":"Lead", "instrument":"Float Synth", "bars":"1-1", "notes":"1:1 C4 1"}),
        ),
        call(
            "list_sounds",
            json!({"kind":"instrument", "source":"plugin", "limit":1, "offset":1}),
        ),
        finish("Done."),
    ]);
    run_scripted_with_route(
        &booted.facade,
        &provider,
        "Choose a lead instrument",
        RoutePlan {
            draft_only: true,
            ..edit_route()
        },
    );
    let instructions = provider.system_instructions.lock().unwrap();
    assert!(
        instructions
            .iter()
            .any(|s| s.contains("even when none is named")
                && s.contains("source=plugin")
                && s.contains("search_plugin_sounds")
                && s.contains("use a built-in and say why"))
    );
    let requests = provider.requests.lock().unwrap();
    let page = requests[2]
        .1
        .iter()
        .find_map(|message| match message {
            HarnessMessage::ToolResult {
                name,
                content,
                is_error: false,
                ..
            } if name == "list_sounds" => serde_json::from_str::<Value>(
                content.split_once("] ").expect("observation prefix").1,
            )
            .ok(),
            _ => None,
        })
        .expect("the model receives the real catalog page");
    assert_eq!(page["sounds"][0]["id"], "vst3:instrument-1");
    assert_eq!(page["plugin_scan"]["phase"], "ready");
    assert_eq!(page["total"], 2);
    booted.runtime.close_session().unwrap();
}

fn create_midi_part_with_listed_instrument_after_catalog_limit(draft_only: bool) {
    use crate::plugin_catalog::{PluginCatalogEntry, PluginCatalogManager};
    use float_plugin::{BackendKind, PluginCapability};

    let directory = tempfile::tempdir().unwrap();
    let catalog = PluginCatalogManager::default();
    let instrument = "vst3:FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF";
    let mut entries: Vec<_> = (0..1600)
        .map(|i| PluginCatalogEntry {
            id: format!("vst3:{i:032X}"),
            backend: BackendKind::Vst3,
            name: format!("Disabled plugin {i}"),
            role: PluginCapability::Instrument,
            available: true,
            enabled: false,
            availability_reason: None,
            bundle_path: None,
        })
        .collect();
    // Catalog refresh applies settings rather than trusting the cached enabled flag.
    let mut settings = crate::settings::AppSettings::default();
    settings.plugins.disabled = entries.iter().map(|entry| entry.id.clone()).collect();
    crate::settings::save_settings(&directory.path().join("settings.json"), &settings).unwrap();
    entries.push(PluginCatalogEntry {
        id: instrument.into(),
        backend: BackendKind::Vst3,
        name: "External Lead".into(),
        role: PluginCapability::Instrument,
        available: true,
        enabled: true,
        availability_reason: None,
        bundle_path: None,
    });
    catalog.publish_test_catalog(entries);
    let booted = boot_for_test_with_catalog(directory.path(), Some(catalog));
    let start_revision = booted.facade.revision().unwrap();
    let listed = booted
        .facade
        .agent_call(
            "list_sounds".into(),
            json!({"kind":"instrument", "source":"plugin"}),
        )
        .unwrap();
    assert_eq!(listed["total"], 1);
    assert_eq!(listed["sounds"][0]["id"], instrument);
    assert_eq!(listed["plugin_scan"]["disabled"], 1600);
    let provider = ScriptedProvider::new(vec![
        call(
            "create_midi_part",
            json!({"name":"Lead", "instrument":listed["sounds"][0]["id"], "bars":"1-1", "notes":"1:1 C4 1"}),
        ),
        finish("Done."),
    ]);
    run_scripted_with_route(
        &booted.facade,
        &provider,
        "Create a lead part",
        RoutePlan {
            draft_only,
            ..edit_route()
        },
    );
    let requests = provider.requests.lock().unwrap();
    let (content, is_error) = requests[1]
        .1
        .iter()
        .find_map(|message| match message {
            HarnessMessage::ToolResult {
                name,
                content,
                is_error,
                ..
            } if name == "create_midi_part" => Some((content, *is_error)),
            _ => None,
        })
        .expect("the model receives the edit result");
    assert!(!is_error, "{content}");
    assert!(
        content.contains(if draft_only { "staged" } else { "committed" }),
        "{content}"
    );
    assert_eq!(
        booted.facade.revision().unwrap(),
        start_revision + u64::from(!draft_only)
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn external_sounds_direct_edit_resolves_id_past_catalog_limit() {
    create_midi_part_with_listed_instrument_after_catalog_limit(false);
}

#[test]
fn external_sounds_draft_edit_resolves_id_past_catalog_limit() {
    create_midi_part_with_listed_instrument_after_catalog_limit(true);
}

#[test]
fn external_sounds_adapter_resolves_track_uuid_for_plugin_editor_state() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let created = booted.facade.agent_call("create_midi_part".into(), json!({
        "name":"Solo instrument", "instrument":"Float Synth", "bars":"1-1", "notes":"1:1 C4 1"
    })).unwrap();
    let track = &created["created"]["track_id"];
    let instance = &created["created"]["instance_id"];
    let get = |id: &Value| {
        booted
            .facade
            .agent_call("get_plugin_editor_state".into(), json!({"instance_id": id}))
    };
    assert_eq!(get(track).unwrap(), get(instance).unwrap());
    booted
        .facade
        .agent_call(
            "add_effect".into(),
            json!({"track": track, "effect":"Float Reverb"}),
        )
        .unwrap();
    let Err(crate::facade::DesktopError::Tool(error)) = get(track) else {
        panic!("must not guess which plug-in to edit")
    };
    let candidates = &error.details()["candidates"];
    assert_eq!(candidates[0]["plugin_name"], "Float Synth");
    assert_eq!(candidates[1]["plugin_name"], "Float Reverb");
    booted.runtime.close_session().unwrap();
}

#[test]
fn external_sounds_silent_measure_mix_retains_retry_hint() {
    let envelope = json!({"fidelity":{"status":"degraded", "warnings":[{"code":"plugin_load_readiness_unverified"}]},
        "analysis":{"frames": 48000, "loudness":{"integrated_lufs":null,"true_peak_dbtp":-120.0}},
        "retry_hint":"Plug-ins may still be loading. Wait briefly and remeasure."});
    let compact = compact_measurement(&envelope);
    assert_eq!(compact["retry_hint"], envelope["retry_hint"]);
    assert_eq!(compact["fidelity"], "degraded");
    assert_eq!(compact["true_peak_dbtp"], -120.0);
}

#[test]
fn unsupported_no_change_guard_stops_without_editing_or_repairing() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![finish("Done.")]);
    let revision = booted.facade.revision().unwrap();
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "guarded request",
        RoutePlan {
            no_change_guard: crate::jev_router::NoChangeGuard::Unsupported,
            ..edit_route()
        },
    );
    assert_eq!(run_artifact(&result).status, "needsinput");
    assert!(provider.requests.lock().unwrap().is_empty());
    assert_eq!(booted.facade.revision().unwrap(), revision);
    booted.runtime.close_session().unwrap();
}

#[test]
fn an_unowned_external_track_does_not_satisfy_a_run_creation_obligation() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let facade = booted.facade.clone();
    let provider = ScriptedProvider::new(vec![
        call("project_summary", json!({})),
        finish("Created the requested track."),
    ])
    .before_request(1, move || {
        add_midi_track(&facade, "External track");
    });
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Create a new track",
        RoutePlan {
            requires_new_track: true,
            ..edit_route()
        },
    );
    assert_ne!(run_artifact(&result).status, "completed");
    booted.runtime.close_session().unwrap();
}

#[test]
fn a_no_change_guard_cannot_become_true_after_an_external_revision_change() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let facade = booted.facade.clone();
    let provider = ScriptedProvider::new(vec![
        call("project_summary", json!({})),
        call(
            "finish",
            json!({
                "message":"No change needed.",
                "outcome":"no_change",
            }),
        ),
        call(
            "ask_user",
            json!({"question":"Should I re-inspect the changed project?"}),
        ),
    ])
    .before_request(1, move || {
        add_midi_track(&facade, "Vocal");
    });
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "guarded request",
        RoutePlan {
            no_change_guard: track_exists_guard("Vocal", true),
            ..edit_route()
        },
    );
    assert_eq!(run_artifact(&result).status, "needsinput");
    let requests = provider.requests.lock().unwrap();
    assert!(requests[2].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { name, is_error: true, content, .. }
            if name == "finish" && content.contains("conditional guard")
    )));
    booted.runtime.close_session().unwrap();
}

#[test]
fn audio_analysis_gate_skips_the_rest_of_a_mixed_tool_batch() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    add_midi_track(&booted.facade, "Bass");
    let provider = ScriptedProvider::new(vec![
        calls(vec![
            ("set_track_mix", json!({"track":"Bass", "gain_db":-2.0})),
            ("measure_mix", json!({})),
            ("set_track_mix", json!({"track":"Bass", "gain_db":-2.0})),
            (
                "finish",
                json!({"message":"Measured the mix and lowered Bass."}),
            ),
        ]),
        call(
            "ask_user",
            json!({"question":"The measurement could not finish."}),
        ),
    ]);
    let revision = booted.facade.revision().unwrap();
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Measure the mix, then lower Bass by 2 dB",
        RoutePlan {
            audio_analysis: true,
            ..edit_route()
        },
    );
    assert_eq!(run_artifact(&result).status, "needsinput");
    assert_eq!(booted.facade.revision().unwrap(), revision);
    assert!(
        run_artifact(&result).content["edits"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let requests = provider.requests.lock().unwrap();
    assert!(requests[0].0.contains(&"measure_mix".to_owned()));
    assert!(requests[1].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { name, content, is_error: true, .. }
            if name == "set_track_mix" && content.contains("measure_mix")
    )));
    let result_names = requests[1]
        .1
        .iter()
        .filter_map(|message| match message {
            HarnessMessage::ToolResult { name, .. }
                if name == "measure_mix" || name == "set_track_mix" =>
            {
                Some(name.as_str())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        result_names,
        ["set_track_mix", "measure_mix", "set_track_mix"]
    );
    assert!(requests[1].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { name, content, is_error: true, .. }
            if name == "finish" && content.contains("No later edit or finish ran")
    )));
    booted.runtime.close_session().unwrap();
}

#[test]
fn external_revision_after_analysis_requires_remeasurement_but_own_edits_advance_it() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let wav = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../crates/float-engine/tests/golden/dry_fader_pan.wav");
    booted.facade.import_media_path(&wav).unwrap();
    let track = project_snapshot(&booted.facade).tracks()[0].id();
    let initial_revision = booted.facade.revision().unwrap();
    let facade = booted.facade.clone();
    let track_short = format!("t:{}", &track.as_uuid().simple().to_string()[..8]);
    let provider = ScriptedProvider::new(vec![
        call("measure_mix", json!({})),
        call("set_track_mix", json!({"track":track_short,"gain_db":-2.0})),
        call("measure_mix", json!({})),
        call("set_track_mix", json!({"track":track_short,"gain_db":-2.0})),
        call("set_track_mix", json!({"track":track_short,"gain_db":-3.0})),
        finish("Done."),
    ])
    .before_request(1, move || {
        facade
            .apply_batch(float_core::Batch::new(
                "External change",
                vec![float_core::Command::SetTrackParam(
                    float_core::SetTrackParam {
                        track,
                        value: float_core::TrackParam::Volume(float_core::Db::new(-7.0).unwrap()),
                    },
                )],
            ))
            .unwrap();
    });
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Measure and adjust the mix",
        RoutePlan {
            audio_analysis: true,
            ..edit_route()
        },
    );
    assert_eq!(run_artifact(&result).status, "completed");
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 6);
    assert!(requests[2].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { name, is_error: true, content, .. }
            if name == "set_track_mix" && content.contains("measure_mix")
    )));
    // Inspect each result on the immediately following request: older successful
    // observations may legitimately be elided when the prompt grows.
    let latest_result = |request: usize, tool: &str| -> Value {
        let message = requests[request]
            .1
            .iter()
            .rev()
            .find(|message| matches!(message, HarnessMessage::ToolResult { name, .. } if name == tool))
            .unwrap();
        let HarnessMessage::ToolResult {
            content, is_error, ..
        } = message
        else {
            unreachable!()
        };
        assert!(!is_error, "{tool}: {content}");
        serde_json::from_str(content.split_once("] ").unwrap().1)
            .unwrap_or_else(|error| panic!("{tool}: {error}: {content}"))
    };
    for (request, revision) in [(1, initial_revision), (3, initial_revision + 1)] {
        let measurement = latest_result(request, "measure_mix");
        assert_eq!(measurement["measurement_completed"], true);
        assert_eq!(measurement["source_revision"], revision);
        assert_eq!(measurement["revision"], revision);
        assert_eq!(measurement["fidelity"], "full");
        assert!(measurement["range"]["end_sample"].as_u64().unwrap() > 0);
    }
    // The rejected edit must not commit; the two edits after remeasurement
    // must both commit, advancing the analysis revision without another measure.
    for (request, before) in [(4, initial_revision + 1), (5, initial_revision + 2)] {
        let edit = latest_result(request, "set_track_mix");
        assert_eq!(edit["outcome"], "committed");
        assert_eq!(edit["base_revision"], before);
        assert_eq!(edit["revision"], before + 1);
    }
    assert_eq!(
        run_artifact(&result).content["edits"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(booted.facade.revision().unwrap(), initial_revision + 3);
    assert_eq!(
        project_snapshot(&booted.facade).tracks()[0].volume(),
        float_core::Db::new(-3.0).unwrap()
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn queued_import_exposes_specific_poll_instead_of_reimporting() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let wav = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../crates/float-engine/tests/golden/dry_fader_pan.wav");
    let job = uuid::Uuid::new_v4().to_string();
    let provider = ScriptedProvider::new(vec![
        call("find_tools", json!({"query":"import_media_new_track"})),
        call(
            "import_media_new_track",
            json!({"path":wav,"start_sample":0,"job_id":job}),
        ),
        call("get_import_status", json!({"job_id":job})),
        finish("Done"),
    ]);
    run_scripted_with_route(&booted.facade, &provider, "Import audio", edit_route());
    let requests = provider.requests.lock().unwrap();
    assert!(requests[2].0.iter().any(|n| n == "get_import_status"));
    assert!(requests[2].1.iter().any(|m| matches!(m, HarnessMessage::ToolResult { name, content, is_error:false, .. } if name == "import_media_new_track" && content.contains("next_action") && content.contains("get_import_status"))));
    booted.runtime.close_session().unwrap();
}

#[test]
fn nested_import_completion_metadata_is_available_to_generic_edit_tracking() {
    let result = json!({
        "status":"completed",
        "completion":{
            "history_entry_id":41,
            "before_revision":8,
            "after_revision":9
        }
    });
    assert_eq!(outcome_revision_before(&result), Some(8));
    assert_eq!(outcome_revision_after(&result), Some(9));
    assert_eq!(outcome_history_entry_id(&result), Some(41));
}

#[test]
fn completed_owned_import_between_turns_advances_the_analysis_revision() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let wav = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../crates/float-engine/tests/golden/dry_fader_pan.wav");
    booted.facade.import_media_path(&wav).unwrap();
    let track = project_snapshot(&booted.facade).tracks()[0].id();
    let track_short = format!("t:{}", &track.as_uuid().simple().to_string()[..8]);
    let path = wav.to_string_lossy().into_owned();
    let job_id = uuid::Uuid::new_v4().to_string();
    let status_facade = booted.facade.clone();
    let status_job_id = job_id.clone();
    let provider = ScriptedProvider::new(vec![
        call(
            "find_tools",
            json!({"query":"import_media_new_track get_import_status"}),
        ),
        call("measure_mix", json!({})),
        call(
            "import_media_new_track",
            json!({"path":path,"start_sample":0,"job_id":job_id}),
        ),
        call("set_track_mix", json!({"track":track_short,"gain_db":-2.0})),
        finish("The requested edits are complete."),
    ])
    .before_request(3, move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let status = status_facade
                .agent_call("get_import_status".into(), json!({"job_id":status_job_id}))
                .unwrap();
            if status.get("status").and_then(Value::as_str) == Some("completed") {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "import did not complete"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    });
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Measure the mix, import the reference, and adjust the track",
        RoutePlan {
            audio_analysis: true,
            ..edit_route()
        },
    );
    assert_eq!(
        run_artifact(&result).status,
        "completed",
        "{}",
        result.response.text
    );
    let requests = provider.requests.lock().unwrap();
    assert!(requests[4].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { name, is_error: false, .. }
            if name == "set_track_mix"
    )));
    booted.runtime.close_session().unwrap();
}

#[test]
fn measurement_survives_an_owned_import_until_completion_is_visible() {
    check_measurement_during_import_completion(false);
}

#[test]
fn import_completion_does_not_credit_an_intervening_external_edit() {
    check_measurement_during_import_completion(true);
}

fn check_measurement_during_import_completion(external_edit: bool) {
    struct CompletionGate {
        committed: std::sync::mpsc::Sender<()>,
        release: Mutex<std::sync::mpsc::Receiver<()>>,
    }

    impl crate::events::DynEventSink for CompletionGate {
        fn emit_json_dyn(&self, name: &str, payload: Value) {
            if name == "float://import-progress"
                && payload["stage"] == "done"
                && self.committed.send(()).is_ok()
            {
                // The adapter forwards this event before publishing terminal status.
                // A bound also releases the worker if the test exits early.
                let _ = self
                    .release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10));
            }
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let wav = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../crates/float-engine/tests/golden/dry_fader_pan.wav");
    booted.facade.import_media_path(&wav).unwrap();
    let measured_revision = booted.facade.revision().unwrap();
    let track = project_snapshot(&booted.facade).tracks()[0].id();
    let track_short = format!("t:{}", &track.as_uuid().simple().to_string()[..8]);
    let job_id = uuid::Uuid::new_v4().to_string();
    let (committed, wait_for_commit) = std::sync::mpsc::channel();
    let (release, wait_for_release) = std::sync::mpsc::channel();
    booted
        .runtime
        .agent_adapter
        .set_event_sink(Arc::new(CompletionGate {
            committed,
            release: Mutex::new(wait_for_release),
        }));
    let before_release = booted.facade.clone();
    let after_release = booted.facade.clone();
    let pending_job = job_id.clone();
    let finished_job = job_id.clone();
    let provider = ScriptedProvider::new(vec![
        call(
            "find_tools",
            json!({"query":"import_media_new_track get_import_status"}),
        ),
        call("measure_mix", json!({})),
        call(
            "import_media_new_track",
            json!({"path":wav,"start_sample":0,"job_id":job_id}),
        ),
        call("get_import_status", json!({"job_id":job_id})),
        call("set_track_mix", json!({"track":track_short,"gain_db":-2.0})),
        finish("The requested edits are complete."),
    ])
    .before_request(3, move || {
        wait_for_commit
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(before_release.revision().unwrap(), measured_revision + 1);
        let status = before_release
            .agent_call("get_import_status".into(), json!({"job_id":pending_job}))
            .unwrap();
        assert_eq!(status["status"], "running");
        if external_edit {
            add_midi_track(&before_release, "External edit during import completion");
        }
    })
    .before_request(4, move || {
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let status = after_release
                .agent_call("get_import_status".into(), json!({"job_id":finished_job}))
                .unwrap();
            if status["status"] == "completed" {
                break;
            }
            assert!(Instant::now() < deadline, "import did not complete");
            std::thread::sleep(Duration::from_millis(10));
        }
    });
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Measure the mix, import the reference, and adjust the track",
        RoutePlan {
            audio_analysis: true,
            ..edit_route()
        },
    );
    let requests = provider.requests.lock().unwrap();
    assert!(requests[4].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { name, is_error: false, content, .. }
            if name == "get_import_status" && content.contains("\"running\"")
    )));
    assert!(
        requests[5].1.iter().any(|message| matches!(
            message,
            HarnessMessage::ToolResult { name, is_error, .. }
                if name == "set_track_mix" && *is_error == external_edit
        )),
        "{}",
        result.response.text
    );
    assert_eq!(
        run_artifact(&result).status,
        if external_edit {
            "needsinput"
        } else {
            "completed"
        },
        "{}",
        result.response.text
    );
    // Exactly two commits: the import and either the external edit or the mix adjustment.
    assert_eq!(booted.facade.revision().unwrap(), measured_revision + 2);
    booted.runtime.close_session().unwrap();
}

#[test]
fn explicit_import_poll_keeps_nested_completion_revision_metadata() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let wav = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../crates/float-engine/tests/golden/dry_fader_pan.wav");
    booted.facade.import_media_path(&wav).unwrap();
    let track = project_snapshot(&booted.facade).tracks()[0].id();
    let track_short = format!("t:{}", &track.as_uuid().simple().to_string()[..8]);
    let path = wav.to_string_lossy().into_owned();
    let job_id = uuid::Uuid::new_v4().to_string();
    let status_facade = booted.facade.clone();
    let status_job_id = job_id.clone();
    let provider = ScriptedProvider::new(vec![
        call(
            "find_tools",
            json!({"query":"import_media_new_track get_import_status"}),
        ),
        call("measure_mix", json!({})),
        call(
            "import_media_new_track",
            json!({"path":path,"start_sample":0,"job_id":job_id}),
        ),
        call("get_import_status", json!({"job_id":job_id})),
        call("set_track_mix", json!({"track":track_short,"gain_db":-2.0})),
        finish("The requested edits are complete."),
    ])
    .before_request(3, move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let status = status_facade
                .agent_call("get_import_status".into(), json!({"job_id":status_job_id}))
                .unwrap();
            if status.get("status").and_then(Value::as_str) == Some("completed") {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "import did not complete"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    });
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Measure the mix, import the reference, and adjust the track",
        RoutePlan {
            audio_analysis: true,
            ..edit_route()
        },
    );
    assert_eq!(
        run_artifact(&result).status,
        "completed",
        "{}",
        result.response.text
    );
    let requests = provider.requests.lock().unwrap();
    assert!(requests[4].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { name, is_error: false, content, .. }
            if name == "get_import_status" && content.contains("\"completion\"")
    )));
    assert!(requests[5].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { name, is_error: false, .. }
            if name == "set_track_mix"
    )));
    booted.runtime.close_session().unwrap();
}

#[test]
fn audio_analysis_draft_edits_use_the_draft_start_revision() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let wav = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../crates/float-engine/tests/golden/dry_fader_pan.wav");
    booted.facade.import_media_path(&wav).unwrap();
    let track_name = project_snapshot(&booted.facade).tracks()[0]
        .name()
        .to_owned();
    let revision = booted.facade.revision().unwrap();
    let provider = ScriptedProvider::new(vec![
        call("measure_mix", json!({})),
        call("set_track_mix", json!({"track":track_name,"gain_db":-2.0})),
        call("measure_mix", json!({"bars":"1-1"})),
        finish("Measured the mix and prepared the requested Draft."),
    ]);

    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Measure the mix and prepare a Draft with the track lowered by 2 dB",
        RoutePlan {
            audio_analysis: true,
            draft_only: true,
            ..edit_route()
        },
    );

    assert_eq!(
        run_artifact(&result).status,
        "completed",
        "{}",
        result.response.text
    );
    assert!(result.draft_id.is_some());
    assert_eq!(booted.facade.revision().unwrap(), revision);
    let requests = provider.requests.lock().unwrap();
    assert!(requests[1].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { name, is_error: false, content, .. }
            if name == "measure_mix" && content.contains("measurement_completed")
    )));
    assert!(requests[2].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { name, is_error: false, .. }
            if name == "set_track_mix"
    )));
    assert!(requests[3].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { name, is_error: false, content, .. }
            if name == "measure_mix" && content.contains("measurement_completed")
    )));
    booted.runtime.close_session().unwrap();
}

#[test]
fn external_revision_after_draft_analysis_prevents_staging() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let wav = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../crates/float-engine/tests/golden/dry_fader_pan.wav");
    booted.facade.import_media_path(&wav).unwrap();
    let project = project_snapshot(&booted.facade);
    let track = project.tracks()[0].id();
    let track_name = project.tracks()[0].name().to_owned();
    let facade = booted.facade.clone();
    let provider = ScriptedProvider::new(vec![
        call("measure_mix", json!({})),
        call("set_track_mix", json!({"track":track_name,"gain_db":-2.0})),
        call(
            "ask_user",
            json!({"question":"The measured project changed; should I measure again?"}),
        ),
    ])
    .before_request(1, move || {
        facade
            .apply_batch(float_core::Batch::new(
                "External edit after analysis",
                vec![float_core::Command::SetTrackParam(
                    float_core::SetTrackParam {
                        track,
                        value: float_core::TrackParam::Volume(float_core::Db::new(-7.0).unwrap()),
                    },
                )],
            ))
            .unwrap();
    });

    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Measure the mix and prepare a Draft with this track lowered by 2 dB",
        RoutePlan {
            audio_analysis: true,
            draft_only: true,
            ..edit_route()
        },
    );

    assert_eq!(run_artifact(&result).status, "needsinput");
    assert!(result.draft_id.is_none());
    assert!(
        run_artifact(&result).content["edits"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(
        provider.requests.lock().unwrap()[2]
            .1
            .iter()
            .any(|message| matches!(
                message,
                HarnessMessage::ToolResult { name, is_error: true, content, .. }
                    if name == "set_track_mix" && content.contains("measure_mix")
            ))
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn a_preference_only_route_has_no_project_edit_capabilities() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let revision = booted.facade.revision().unwrap();
    let prompt = "今後はリバーブを控えめにしてほしい";
    let provider = ScriptedProvider::new(vec![
        call(
            "remember_preference",
            json!({"text":"Use less reverb", "scope":"global", "evidence":prompt}),
        ),
        finish("今後はリバーブを控えめにします。"),
    ]);
    let result = run_scripted_messages_with_route_and_config(
        &booted.facade,
        &provider,
        vec![AiChatRole {
            role: "user".into(),
            content: prompt.into(),
        }],
        RoutePlan {
            remember_preference: true,
            ..read_only_route()
        },
        Some(directory.path()),
    );
    assert_eq!(booted.facade.revision().unwrap(), revision);
    let requests = provider.requests.lock().unwrap();
    for forbidden in [
        "edit_commands",
        "set_track_mix",
        "create_midi_part",
        "project_summary",
        "inspect_track",
    ] {
        assert!(
            !requests[0].0.contains(&forbidden.to_owned()),
            "{forbidden}"
        );
    }
    assert!(requests[0].0.contains(&"remember_preference".to_owned()));
    assert_eq!(run_artifact(&result).status, "completed");
    let store = memory::load(&memory::memory_path(directory.path()));
    assert_eq!(store.items.len(), 1);
    assert_eq!(store.items[0].status, memory::PreferenceStatus::Candidate);
    assert!(result.plan_artifacts.iter().any(|artifact| {
        artifact.stage == "preference_candidate" && artifact.status == "pending_approval"
    }));
    booted.runtime.close_session().unwrap();
}

#[test]
fn readonly_preference_and_audio_route_keeps_measurement_and_gates_finish() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let wav = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../crates/float-engine/tests/golden/dry_fader_pan.wav");
    booted.facade.import_media_path(&wav).unwrap();
    let prompt = "今後はリバーブを控えめにしてほしい";
    let provider = ScriptedProvider::new(vec![
        call(
            "remember_preference",
            json!({"text":"Use less reverb", "scope":"global", "evidence":prompt}),
        ),
        finish("All done."),
        call("measure_mix", json!({})),
        finish("Measured and saved the preference."),
    ]);
    let result = run_scripted_messages_with_route_and_config(
        &booted.facade,
        &provider,
        vec![AiChatRole {
            role: "user".into(),
            content: prompt.into(),
        }],
        RoutePlan {
            mode: crate::jev_router::ResponseMode::AnswerWithProjectContext,
            remember_preference: true,
            audio_analysis: true,
            ..edit_route()
        },
        Some(directory.path()),
    );
    let requests = provider.requests.lock().unwrap();
    assert_eq!(
        run_artifact(&result).status,
        "completed",
        "{}\n{:#?}",
        result.response.text,
        *requests
    );
    assert!(requests[0].0.contains(&"measure_mix".to_owned()));
    assert!(!requests[0].0.contains(&"edit_commands".to_owned()));
    assert!(!requests[0].0.contains(&"create_midi_part".to_owned()));
    assert!(requests[2].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { name, is_error: true, content, .. }
            if name == "finish" && content.contains("measure_mix")
    )));
    let store = memory::load(&memory::memory_path(directory.path()));
    assert_eq!(store.items.len(), 1);
    assert_eq!(store.items[0].status, memory::PreferenceStatus::Candidate);
    booted.runtime.close_session().unwrap();
}

#[test]
fn readonly_preference_and_audio_route_does_not_complete_from_prose_without_measurement() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let wav = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../crates/float-engine/tests/golden/dry_fader_pan.wav");
    booted.facade.import_media_path(&wav).unwrap();
    let prompt = "今後はリバーブを控えめにしてほしい";
    let provider = ScriptedProvider::new(vec![
        call(
            "remember_preference",
            json!({"text":"Use less reverb", "scope":"global", "evidence":prompt}),
        ),
        prose("I saved the preference.", None),
        call("measure_mix", json!({})),
        prose("The measurement is complete.", None),
    ]);
    let result = run_scripted_messages_with_route_and_config(
        &booted.facade,
        &provider,
        vec![AiChatRole {
            role: "user".into(),
            content: prompt.into(),
        }],
        RoutePlan {
            mode: crate::jev_router::ResponseMode::AnswerWithProjectContext,
            remember_preference: true,
            audio_analysis: true,
            ..edit_route()
        },
        Some(directory.path()),
    );
    let requests = provider.requests.lock().unwrap();
    assert_eq!(
        run_artifact(&result).status,
        "completed",
        "{}\n{:#?}",
        result.response.text,
        *requests
    );
    assert!(requests[2].1.iter().any(|message| matches!(
        message,
        HarnessMessage::User { content } if content.contains("successful measure_mix")
    )));
    let store = memory::load(&memory::memory_path(directory.path()));
    assert_eq!(store.items.len(), 1);
    assert_eq!(store.items[0].status, memory::PreferenceStatus::Candidate);
    booted.runtime.close_session().unwrap();
}

#[test]
fn immediate_preference_finish_gets_one_capture_repair_before_completion() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let prompt = "今後はリバーブを控えめにしてほしい";
    let provider = ScriptedProvider::new(vec![
        finish("覚えておきます。"),
        call(
            "remember_preference",
            json!({"text":"Use less reverb", "scope":"global", "evidence":prompt}),
        ),
        finish("候補を保存しました。"),
    ]);
    let result = run_scripted_messages_with_route_and_config(
        &booted.facade,
        &provider,
        vec![AiChatRole {
            role: "user".into(),
            content: prompt.into(),
        }],
        RoutePlan {
            remember_preference: true,
            ..read_only_route()
        },
        Some(directory.path()),
    );
    assert_eq!(run_artifact(&result).status, "completed");
    let requests = provider.requests.lock().unwrap();
    assert!(requests[1].1.iter().any(|message| matches!(
        message,
        HarnessMessage::ToolResult { name, content, .. }
            if name == "finish" && content.contains("remember_preference")
    )));
    assert!(!requests[0].0.contains(&"set_track_mix".to_owned()));
    let store = memory::load(&memory::memory_path(directory.path()));
    assert_eq!(store.items.len(), 1);
    assert_eq!(store.items[0].status, memory::PreferenceStatus::Candidate);
    booted.runtime.close_session().unwrap();
}

#[test]
fn prose_only_reply_cannot_complete_preference_capture_without_a_candidate() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let prompt = "今後はリバーブを控えめにしてほしい";
    let provider = ScriptedProvider::new(vec![
        finish("覚えておきます。"),
        prose("候補を保存しました。", None),
    ]);
    let result = run_scripted_messages_with_route_and_config(
        &booted.facade,
        &provider,
        vec![AiChatRole {
            role: "user".into(),
            content: prompt.into(),
        }],
        RoutePlan {
            remember_preference: true,
            ..read_only_route()
        },
        Some(directory.path()),
    );
    assert_ne!(run_artifact(&result).status, "completed");
    assert_eq!(
        memory::load(&memory::memory_path(directory.path()))
            .items
            .len(),
        0
    );
    assert!(
        result
            .response
            .text
            .contains("could not record a preference candidate")
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn draft_raw_lead_note_deletion_is_measured_alone_while_bass_remains_audible() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    for (name, notes) in [("Lead", "1:1 C5 1 96"), ("Bass", "1:1 C2 4 110")] {
        booted
            .facade
            .agent_call(
                "create_midi_part".into(),
                json!({"name": name, "instrument": "Float Synth", "bars": "1-1", "notes": notes}),
            )
            .unwrap();
    }
    let before = project_snapshot(&booted.facade);
    let lead = before
        .tracks()
        .iter()
        .find(|track| track.name() == "Lead")
        .unwrap();
    let clip = &lead.clips()[0];
    let float_core::ClipContent::Midi(midi) = &clip.content else {
        panic!("Lead MIDI clip")
    };
    let note = serde_json::to_value(midi.notes[0]).unwrap();
    let clip_id = clip.id;
    let revision = booted.facade.revision().unwrap();
    let provider = ScriptedProvider::new(vec![
        call(
            "edit_commands",
            json!({"label": "Remove Lead note", "commands": [{"kind": "delete_notes", "payload": {"clip": clip_id, "notes": [note]}}]}),
        ),
        finish("Removed the Lead note."),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "DraftでLeadのノートを削除してください",
        draft_route(),
    );
    let requests = provider.requests.lock().unwrap();
    assert_eq!(
        requests[0]
            .0
            .iter()
            .filter(|name| name.as_str() == "edit_commands")
            .count(),
        1,
        "raw commands are in the initial tool schema; no keyword search is needed"
    );
    drop(requests);
    assert_eq!(
        booted.facade.revision().unwrap(),
        revision,
        "Draft keeps the committed project unchanged"
    );
    let verification = &run_artifact(&result).content["verification"];
    assert!(
        !verification.is_null(),
        "status={} response={} artifact={}",
        run_artifact(&result).status,
        result.response.text,
        run_artifact(&result).content
    );
    let checks = verification["checks"].as_array().unwrap_or_else(|| {
        panic!(
            "verification={verification}; response={}",
            result.response.text
        )
    });
    assert!(
        checks.iter().any(|check| {
            check["name"]
                .as_str()
                .is_some_and(|name| name.starts_with("part_audible:Lead"))
                && check["status"] == "fail"
        }),
        "{checks:?}"
    );
    assert!(
        !checks
            .iter()
            .any(|check| check["name"] == "mix_audible" && check["status"] == "fail"),
        "the Bass keeps the whole mix audible: {checks:?}"
    );
    assert_ne!(run_artifact(&result).status, "completed");
    booted.runtime.close_session().unwrap();
}

#[test]
fn deleting_selected_bus_with_incoming_sends_commits_and_undo_restores_routes() {
    use float_core::{Batch, Command, Db, UpsertSend};
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    booted
        .facade
        .agent_call(
            "create_midi_part".into(),
            json!({
                "name": "Bass", "instrument": "Float Synth", "bars": "1-1", "notes": MELODY,
            }),
        )
        .unwrap();
    let bass = booted
        .facade
        .query_state()
        .unwrap()
        .tracks
        .into_iter()
        .find(|track| track.name == "Bass")
        .unwrap()
        .track_id;
    let hall = float_core::TrackId::from_uuid(uuid::Uuid::new_v4());
    booted
        .facade
        .apply_batch(Batch::new(
            "Add Hall bus",
            vec![Command::AddTrack(float_core::AddTrack {
                id: hall,
                kind: float_core::TrackKind::Bus,
                name: "Hall".into(),
            })],
        ))
        .unwrap();
    booted
        .facade
        .apply_batch(Batch::new(
            "Route Bass",
            vec![Command::UpsertSend(UpsertSend {
                source: bass,
                destination: hall,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            })],
        ))
        .unwrap();
    let before = booted.facade.query_state().unwrap();
    let revision = before.revision;
    let provider = ScriptedProvider::new(vec![
        call("find_tools", json!({"query": "raw command schema"})),
        call(
            "edit_commands",
            json!({"label": "Delete Hall", "commands": [{"kind": "delete_track", "payload": {"track": hall}}]}),
        ),
        finish("Removed the Hall bus."),
    ]);
    let result = run_scoped(
        &booted.facade,
        &provider,
        "Delete the selected Hall bus",
        None,
        CancellationToken::new(),
        Some(hall.as_uuid().to_string()),
    );
    let after = booted.facade.query_state().unwrap();
    assert_eq!(after.revision, revision + 1);
    assert_eq!(after.tracks.len(), before.tracks.len() - 1);
    assert!(after.sends.is_empty());
    let artifact = run_artifact(&result);
    assert_eq!(
        artifact.status,
        "completed",
        "response={} artifact={} requests={:?}",
        result.response.text,
        artifact.content,
        provider.requests.lock().unwrap()
    );
    assert!(artifact.content["approvals"].as_array().unwrap().is_empty());
    assert!(result.draft_id.is_none());
    booted.facade.undo(false).unwrap();
    let undone = booted.facade.query_state().unwrap();
    assert_eq!(undone.tracks, before.tracks);
    assert_eq!(undone.sends, before.sends);
    booted.runtime.close_session().unwrap();
}

#[test]
fn adding_an_effect_to_an_existing_track_does_not_require_a_new_track() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    booted
        .facade
        .agent_call(
            "create_midi_part".into(),
            json!({
                "name": "Bass", "instrument": "Float Synth", "bars": "1-1", "notes": "1:1 C2 4 110"
            }),
        )
        .unwrap();
    let provider = ScriptedProvider::new(vec![
        call("add_effect", json!({"track": "Bass", "effect": "reverb"})),
        finish("Added reverb to Bass."),
    ]);
    let result = run_scripted(
        &booted.facade,
        &provider,
        "Add reverb to the Bass track",
        None,
        CancellationToken::new(),
    );
    assert_ne!(
        run_artifact(&result).status,
        "partial",
        "{}",
        result.response.text
    );
    assert!(
        project_snapshot(&booted.facade)
            .tracks()
            .iter()
            .any(|track| track.name() == "Bass")
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn external_sounds_measure_mix_trace_masks_the_entire_track_echo() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call(
            "measure_mix",
            json!({"track":"入室暗証番号 DEMO_ONLY /Users/x/take.wav"}),
        ),
        finish("The track could not be measured."),
    ]);
    let result = run_scripted(
        &booted.facade,
        &provider,
        "Measure the mix",
        Some(directory.path()),
        CancellationToken::new(),
    );
    let trace_path = run_artifact(&result).content["trace"].as_str().unwrap();
    let trace = std::fs::read_to_string(trace_path).unwrap();
    let event = trace
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|event| event["kind"] == "tool" && event["data"]["name"] == "measure_mix")
        .unwrap();
    assert_eq!(event["data"]["is_error"], true);
    assert_eq!(event["data"]["result"], "[redacted local path]");
    assert_eq!(event["data"]["arguments"]["track"], "[redacted local path]");
    booted.runtime.close_session().unwrap();
}

#[test]
fn external_sounds_partner_trace_keeps_typed_tool_error_code() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call(
            "set_track_mix",
            json!({"track":"/Users/x/take.wav","gain_db":-2.0}),
        ),
        finish("The track could not be edited."),
    ]);
    let result = run_scripted(
        &booted.facade,
        &provider,
        "Lower the track",
        Some(directory.path()),
        CancellationToken::new(),
    );
    let trace_path = run_artifact(&result).content["trace"].as_str().unwrap();
    let trace = std::fs::read_to_string(trace_path).unwrap();
    let event = trace
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|event| event["kind"] == "tool" && event["data"]["name"] == "set_track_mix")
        .unwrap();
    assert_eq!(event["data"]["result"], "[redacted local path]");
    assert_eq!(event["data"]["error"]["code"], "not_found");
    assert_eq!(event["data"]["error"]["details"]["field"], "track");
    booted.runtime.close_session().unwrap();
}

#[test]
fn traces_record_tool_identity_and_revision_while_work_state_tracks_external_edits() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let bass = add_midi_track(&booted.facade, "Bass");
    let facade = booted.facade.clone();
    let provider = ScriptedProvider::new(vec![
        call("set_track_mix", json!({"track": "Bass", "gain_db": -2.0})),
        call("project_summary", json!({})),
        call("project_summary", json!({})),
        finish("Updated the mix."),
    ])
    .before_request(1, move || {
        facade
            .apply_batch(float_core::Batch::new(
                "GUI edit",
                vec![float_core::Command::SetTrackParam(
                    float_core::SetTrackParam {
                        track: bass,
                        value: float_core::TrackParam::Volume(float_core::Db::new(-4.0).unwrap()),
                    },
                )],
            ))
            .unwrap();
    });
    let result = run_scripted(
        &booted.facade,
        &provider,
        "Lower the Bass",
        Some(directory.path()),
        CancellationToken::new(),
    );
    let messages = &provider.requests.lock().unwrap()[2].1;
    let current_revision = booted.facade.revision().unwrap();
    assert!(
        messages
            .iter()
            .any(|message| matches!(message, HarnessMessage::User { content }
        if content.contains(&format!("Project revision: {current_revision}")))),
        "{messages:?}"
    );
    let trace_path = run_artifact(&result).content["trace"].as_str().unwrap();
    let trace = std::fs::read_to_string(trace_path).unwrap();
    let tool = trace
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|event| event["kind"] == "tool" && event["data"]["name"] == "set_track_mix")
        .unwrap();
    assert!(tool["data"]["call_id"].is_string());
    assert!(tool["data"]["history_entry_id"].as_u64().is_some());
    assert!(tool["data"]["revision_before"].as_u64().is_some());
    assert!(tool["data"]["revision_after"].as_u64().is_some());
    booted.runtime.close_session().unwrap();
}

#[test]
fn conditional_missing_lead_requests_input_through_the_model_tool() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call("project_summary", json!({})),
        call(
            "ask_user",
            json!({"question":"Which track should be the melody track?"}),
        ),
    ]);
    let result = run_scripted(
        &booted.facade,
        &provider,
        "If Lead exists, create a counter melody; otherwise explain the missing prerequisite",
        None,
        CancellationToken::new(),
    );
    assert_eq!(run_artifact(&result).status, "needsinput");
}

#[test]
fn an_explicit_read_only_request_can_complete() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call("project_summary", json!({})),
        finish("The project has no melody track."),
    ]);
    let route = read_only_route();
    assert_ne!(
        route.mode,
        crate::jev_router::ResponseMode::ProposeProjectEdit
    );
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Describe the project; do not edit it",
        route,
    );
    assert_eq!(run_artifact(&result).status, "completed");
}

#[test]
fn existing_track_mix_does_not_satisfy_a_new_track_request() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    booted
        .facade
        .agent_call(
            "create_midi_part".into(),
            json!({"name":"Bass","instrument":"Float Synth","bars":"1-1","notes":"1:1 C2 4 110"}),
        )
        .unwrap();
    let provider = ScriptedProvider::new(vec![
        call("set_track_mix", json!({"track":"Bass", "gain_db":-1.0})),
        finish("Created the MIDI track."),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Create a new MIDI track",
        RoutePlan {
            requires_new_track: true,
            ..edit_route()
        },
    );
    assert_eq!(run_artifact(&result).status, "partial");
    assert!(
        result.response.text.contains("new track was not created"),
        "{} {:?}",
        result.response.text,
        run_artifact(&result).content
    );
}

#[test]
fn an_existing_track_mix_does_not_satisfy_a_new_audio_clip_request() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    booted
        .facade
        .agent_call(
            "create_midi_part".into(),
            json!({"name":"Bass","instrument":"Float Synth","bars":"1-1","notes":"1:1 C2 4 110"}),
        )
        .unwrap();
    let provider = ScriptedProvider::new(vec![
        call("set_track_mix", json!({"track":"Bass", "gain_db":-1.0})),
        finish("Created the requested audio clip."),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Create a new audio clip",
        RoutePlan {
            requires_new_clip: true,
            plan_kind: crate::jev_router::RoutePlanKind::AudioClip,
            ..edit_route()
        },
    );
    assert_eq!(run_artifact(&result).status, "partial");
    assert!(result.response.text.contains("new clip was not created"));
    booted.runtime.close_session().unwrap();
}

#[test]
fn completed_audio_import_creates_run_owned_track_and_clip_ids() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../crates/float-engine/tests/golden/dry_fader_pan.wav");
    let path = path.to_string_lossy().into_owned();
    let provider = ScriptedProvider::new(vec![
        call("find_tools", json!({"query":"import_media_new_track"})),
        call(
            "import_media_new_track",
            json!({"path":path,"start_sample":0,"job_id":uuid::Uuid::new_v4().to_string(),"expected_revision":999_999}),
        ),
        finish("Imported the audio."),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Create a new audio track and import the file",
        RoutePlan {
            requires_new_track: true,
            requires_new_clip: true,
            plan_kind: crate::jev_router::RoutePlanKind::AudioClip,
            ..edit_route()
        },
    );
    assert_eq!(
        run_artifact(&result).status,
        "completed",
        "{}",
        result.response.text
    );
    let project = project_snapshot(&booted.facade);
    assert!(project.tracks().iter().any(|track| {
        track.kind() == float_core::TrackKind::Audio
            && track
                .clips()
                .iter()
                .any(|clip| matches!(&clip.content, float_core::ClipContent::Audio(_)))
    }));
    booted.runtime.close_session().unwrap();
}

#[test]
fn run_owned_midi_recording_clip_satisfies_new_clip_obligation() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    booted
        .facade
        .agent_call(
            "create_midi_part".into(),
            json!({"name":"Recorded lead","instrument":"Float Synth","bars":"1-1","notes":""}),
        )
        .unwrap();
    let track = project_snapshot(&booted.facade)
        .tracks()
        .iter()
        .find(|candidate| candidate.name() == "Recorded lead")
        .unwrap()
        .id();
    let provider = ScriptedProvider::new(vec![
        call(
            "find_tools",
            json!({"query":"arm_recording start_recording inject_midi stop_recording"}),
        ),
        call(
            "arm_recording",
            json!({"track_id":track,"input_source":"midi-inject","count_in_bars":0}),
        ),
        call("start_recording", json!({"expected_revision":999_999})),
        call(
            "inject_midi",
            json!({"events":[
                {"sample_offset":0,"status":144,"data1":60,"data2":100},
                {"sample_offset":2205,"status":128,"data1":60,"data2":0}
            ]}),
        ),
        call(
            "stop_recording",
            json!({"recording_session_id":"model-value-is-overridden"}),
        ),
        finish("Recorded a new MIDI clip."),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Record a MIDI clip on the selected lead track",
        RoutePlan {
            requires_new_clip: true,
            plan_kind: crate::jev_router::RoutePlanKind::MidiTrack,
            ..edit_route()
        },
    );
    assert_eq!(
        run_artifact(&result).status,
        "completed",
        "{}",
        result.response.text
    );
    let project = project_snapshot(&booted.facade);
    let track = project
        .tracks()
        .iter()
        .find(|candidate| candidate.id() == track)
        .unwrap();
    let recorded = track
        .clips()
        .iter()
        .filter_map(|clip| match &clip.content {
            float_core::ClipContent::Midi(midi) => Some(midi),
            _ => None,
        })
        .any(|midi| !midi.notes.is_empty());
    assert!(recorded, "the run-owned recording committed MIDI note data");
    booted.runtime.close_session().unwrap();
}

#[test]
fn finish_settles_an_owned_midi_recording_and_satisfies_new_clip_obligation() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    booted
        .facade
        .agent_call(
            "create_midi_part".into(),
            json!({"name":"Recorded lead","instrument":"Float Synth","bars":"1-1","notes":""}),
        )
        .unwrap();
    let track = project_snapshot(&booted.facade)
        .tracks()
        .iter()
        .find(|candidate| candidate.name() == "Recorded lead")
        .unwrap()
        .id();
    let provider = ScriptedProvider::new(vec![
        call(
            "find_tools",
            json!({"query":"arm_recording start_recording inject_midi"}),
        ),
        call(
            "arm_recording",
            json!({"track_id":track,"input_source":"midi-inject","count_in_bars":0}),
        ),
        call("start_recording", json!({})),
        call(
            "inject_midi",
            json!({"events":[
                {"sample_offset":0,"status":144,"data1":64,"data2":100},
                {"sample_offset":2205,"status":128,"data1":64,"data2":0}
            ]}),
        ),
        finish("Recorded a new MIDI clip."),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Record a MIDI clip on the selected lead track",
        RoutePlan {
            requires_new_clip: true,
            plan_kind: crate::jev_router::RoutePlanKind::MidiTrack,
            ..edit_route()
        },
    );
    assert_eq!(
        run_artifact(&result).status,
        "completed",
        "{}",
        result.response.text
    );
    assert!(
        result
            .plan_artifacts
            .iter()
            .any(|artifact| artifact.stage == "recording_cleanup" && artifact.status == "stopped")
    );
    let project = project_snapshot(&booted.facade);
    let track = project
        .tracks()
        .iter()
        .find(|candidate| candidate.id() == track)
        .unwrap();
    assert!(track.clips().iter().any(|clip| matches!(
        &clip.content,
        float_core::ClipContent::Midi(midi) if !midi.notes.is_empty()
    )));
    booted.runtime.close_session().unwrap();
}

#[test]
fn finish_settles_an_owned_audio_recording_and_satisfies_new_clip_obligation() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let track = float_core::TrackId::from_uuid(uuid::Uuid::new_v4());
    booted
        .facade
        .apply_batch(float_core::Batch::new(
            "Create recording track",
            vec![float_core::Command::AddTrack(float_core::AddTrack {
                id: track,
                kind: float_core::TrackKind::Audio,
                name: "Recorded audio".into(),
            })],
        ))
        .unwrap();
    let sample_rate = project_snapshot(&booted.facade).meta().sample_rate();
    let wav = directory.path().join("recording-input.wav");
    let mut writer = hound::WavWriter::create(
        &wav,
        hound::WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for sample in 0..sample_rate / 2 {
        let value = ((sample as f32 * 0.07).sin() * 20_000.0) as i16;
        writer.write_sample(value).unwrap();
    }
    writer.finalize().unwrap();
    let provider = ScriptedProvider::new(vec![
        call("find_tools", json!({"query":"arm_recording start_recording"})),
        call(
            "arm_recording",
            json!({"track_id":track,"input_source":format!("file:{}",wav.display()),"count_in_bars":0}),
        ),
        call("start_recording", json!({"expected_revision":999_999})),
        finish("Recorded a new audio clip."),
    ])
    .before_request(3, || std::thread::sleep(std::time::Duration::from_millis(100)));
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Record an audio clip on the selected track",
        RoutePlan {
            requires_new_clip: true,
            plan_kind: crate::jev_router::RoutePlanKind::AudioClip,
            ..edit_route()
        },
    );
    assert_eq!(
        run_artifact(&result).status,
        "completed",
        "{}",
        result.response.text
    );
    assert!(
        result
            .plan_artifacts
            .iter()
            .any(|artifact| artifact.stage == "recording_cleanup" && artifact.status == "stopped")
    );
    let project = project_snapshot(&booted.facade);
    let track = project
        .tracks()
        .iter()
        .find(|candidate| candidate.id() == track)
        .unwrap();
    assert!(
        track
            .clips()
            .iter()
            .any(|clip| matches!(&clip.content, float_core::ClipContent::Audio(_)))
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn a_new_midi_clip_satisfies_a_midi_clip_obligation() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call(
            "create_midi_part",
            json!({"name":"Lead","instrument":"Float Synth","bars":"1-1","notes":MELODY}),
        ),
        finish("Created the MIDI part."),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Create a MIDI part",
        RoutePlan {
            requires_new_clip: true,
            plan_kind: crate::jev_router::RoutePlanKind::MidiTrack,
            ..edit_route()
        },
    );
    assert_eq!(
        run_artifact(&result).status,
        "completed",
        "{}",
        result.response.text
    );
    assert_eq!(
        project_snapshot(&booted.facade)
            .tracks()
            .iter()
            .filter(|t| t.kind() == float_core::TrackKind::Midi)
            .count(),
        1
    );
    booted.runtime.close_session().unwrap();
}

#[test]
fn partner_cannot_discover_or_reject_a_draft_from_another_run() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let first = ScriptedProvider::new(vec![
        call(
            "create_midi_part",
            json!({"name":"Counter", "instrument":"Float Synth", "bars":"1-1", "notes":MELODY}),
        ),
        finish("Here is a proposal."),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &first,
        "Suggest a draft melody",
        draft_route(),
    );
    let draft_id = result.draft_id.unwrap();
    let before = booted
        .facade
        .agent_call("list_drafts".into(), json!({}))
        .unwrap();
    let second = ScriptedProvider::new(vec![
        call("find_tools", json!({"query":"reject draft"})),
        call("reject_draft", json!({"draft_id":draft_id})),
        finish("No changes."),
    ]);
    run_scripted(
        &booted.facade,
        &second,
        "Show pending work",
        None,
        CancellationToken::new(),
    );
    let after = booted
        .facade
        .agent_call("list_drafts".into(), json!({}))
        .unwrap();
    assert_eq!(before, after);
    let requests = second.requests.lock().unwrap();
    assert!(
        requests
            .iter()
            .all(|(names, _)| !names.contains(&"reject_draft".to_owned()))
    );
    assert!(
        requests
            .last()
            .unwrap()
            .1
            .iter()
            .any(|message| matches!(message,
        HarnessMessage::ToolResult { name, is_error:true, .. } if name == "reject_draft"))
    );
}

#[test]
fn partner_cannot_stop_or_inject_into_a_recording_it_did_not_start() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let track = add_midi_track(&booted.facade, "Keys");
    booted
        .facade
        .arm_recording(Some(track), Some("midi-inject".into()), 0)
        .unwrap();
    let session = booted
        .facade
        .start_recording()
        .unwrap()
        .recording_session_id
        .expect("the user's recording has a session");
    let provider = ScriptedProvider::new(vec![
        call(
            "find_tools",
            json!({"query": "recording record midi inject"}),
        ),
        calls(vec![
            (
                "inject_midi",
                json!({"events":[{"at_ms":0,"status":144,"data1":60,"data2":100}]}),
            ),
            ("stop_recording", json!({"recording_session_id": session})),
        ]),
        call(
            "ask_user",
            json!({"question":"Should I record a new take?"}),
        ),
    ]);
    run_scripted(
        &booted.facade,
        &provider,
        "Stop the take and add a note",
        None,
        CancellationToken::new(),
    );
    let requests = provider.requests.lock().unwrap();
    for name in ["inject_midi", "stop_recording"] {
        assert!(
            requests[2].1.iter().any(|message| matches!(
                message,
                HarnessMessage::ToolResult { name: result, is_error: true, content, .. }
                    if result == name && content.contains("has not started a recording")
            )),
            "{name} must be rejected for a recording this run did not start"
        );
    }
    let state = booted.facade.query_state().unwrap();
    assert!(state.recording.recording, "the user's take keeps recording");
    assert_eq!(
        state.recording.recording_session_id.as_deref(),
        Some(session.as_str())
    );
    booted.facade.stop_recording().ok();
    booted.runtime.close_session().unwrap();
}

#[test]
fn guarded_shared_sample_loads_use_and_advance_the_authorized_revision() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let track = float_core::TrackId::from_uuid(uuid::Uuid::new_v4());
    let instance = float_core::InstanceId::from_uuid(uuid::Uuid::new_v4());
    booted
        .facade
        .apply_batch(float_core::Batch::new(
            "Create drums",
            vec![
                float_core::Command::AddTrack(float_core::AddTrack {
                    id: track,
                    kind: float_core::TrackKind::Midi,
                    name: "Drums".into(),
                }),
                float_core::Command::InsertEffect(float_core::InsertEffect {
                    track,
                    instance,
                    plugin_id: "builtin:float.drums".into(),
                    at: 0,
                }),
            ],
        ))
        .unwrap();
    let start = booted.facade.revision().unwrap();
    let provider = ScriptedProvider::new(vec![
        call("find_tools", json!({"query": "factory drum kit sample"})),
        calls(vec![
            (
                "load_factory_drum_kit",
                json!({"instance_id": instance, "expected_revision": 999_999}),
            ),
            (
                "clear_instrument_sample",
                json!({"instance_id": instance, "slot": 0, "expected_revision": 888_888}),
            ),
        ]),
        finish("Loaded the drum kit and cleared the kick."),
    ]);
    run_scripted_with_route(
        &booted.facade,
        &provider,
        "Unless a Missing track exists, load the factory drum kit and clear the kick",
        RoutePlan {
            no_change_guard: track_exists_guard("Missing", true),
            ..edit_route()
        },
    );
    let requests = provider.requests.lock().unwrap();
    let loads = requests[2]
        .1
        .iter()
        .filter(|message| {
            matches!(
                message,
                HarnessMessage::ToolResult { name, is_error: false, .. }
                    if name == "load_factory_drum_kit" || name == "clear_instrument_sample"
            )
        })
        .count();
    assert_eq!(
        loads, 2,
        "the harness binds the guarded revision and follows its own commit\n{:#?}",
        requests[2].1
    );
    assert_eq!(booted.facade.revision().unwrap(), start + 2);
    booted.runtime.close_session().unwrap();
}

#[test]
fn guarded_plugin_sound_load_binds_revision_records_edit_and_verifies_completion() {
    let directory = tempfile::tempdir().unwrap();
    // This fixture deliberately persists an unavailable fake VST3 and expects
    // degraded verification. Use the permissive component service directly;
    // default Music boot correctly rejects an uncompiled fake processor.
    let project_dir = directory.path().join("unavailable-plugin.floatproj");
    let (service, runtime, _) = float_tools::open_project_service(&project_dir, "test").unwrap();
    drop(runtime);
    let drafts = float_tools::DraftStore::default();
    let api = Arc::new(float_tools::ToolApi::new_with_draft_store(
        Arc::clone(&service),
        "partner-unavailable-plugin-test",
        float_core::PermissionLevel::ExecuteSafe,
        None,
        drafts.clone(),
    ));
    let catalog = crate::plugin_catalog::PluginCatalogManager::default();
    let facade = crate::facade::DesktopFacade::new(
        service,
        api,
        project_dir,
        "test",
        None,
        Some(0),
        Arc::new(Mutex::new(Default::default())),
    )
    .with_sound_library(directory.path().to_path_buf(), catalog.clone());
    let adapter: Arc<dyn float_tools::SharedAgentAdapter> =
        Arc::new(crate::agent_adapter::DesktopAgentAdapter::new(
            facade.clone(),
            catalog,
            directory.path().to_path_buf(),
        ));
    drafts.install_agent_adapter(&adapter);
    let plugin_id = "vst3:0123456789ABCDEF0123456789ABCDEF";
    let track = float_core::TrackId::from_uuid(uuid::Uuid::new_v4());
    let instance = float_core::InstanceId::from_uuid(uuid::Uuid::new_v4());
    facade
        .apply_batch(float_core::Batch::new(
            "Create drums",
            vec![
                float_core::Command::AddTrack(float_core::AddTrack {
                    id: track,
                    kind: float_core::TrackKind::Midi,
                    name: "Drums".into(),
                }),
                float_core::Command::InsertEffect(float_core::InsertEffect {
                    track,
                    instance,
                    plugin_id: plugin_id.into(),
                    at: 0,
                }),
            ],
        ))
        .unwrap();
    let stored = crate::plugin_sound_library::store_captured_sound(
        directory.path(),
        crate::plugin_sound_library::CaptureInput {
            plugin_id: plugin_id.into(),
            plugin_name: "Fixture Instrument".into(),
            vendor: Some("Fixture Vendor".into()),
            format: "vst3".into(),
            plugin_version: None,
            sound_name: Some("Loaded kit".into()),
            state: vec![1, 2, 3, 4],
            audio: vec![0.1, -0.1, 0.2, -0.2],
            sample_rate: 48_000,
            channels: 2,
            probe: crate::plugin_sound_library::ProbeInfo {
                version: "probe-1".into(),
                conditions: json!({"notes": [60]}),
                status: "ready".into(),
                error_class: None,
            },
            analysis: json!({"peak": 0.2, "rms": 0.158}),
            embedding: None,
        },
    )
    .unwrap();
    let start = facade.revision().unwrap();
    let provider = ScriptedProvider::new(vec![
        call("find_tools", json!({"query": "load captured plugin sound"})),
        calls(vec![(
            "load_plugin_sound",
            json!({
                "instance_id": instance,
                "sound_id": stored.sound_id,
                "expected_revision": 999_999,
            }),
        )]),
        finish("Loaded the captured drum sound."),
    ]);

    let result = run_scripted_messages_with_route_and_config(
        &facade,
        &provider,
        vec![AiChatRole {
            role: "user".into(),
            content: "Unless a Missing track exists, load the captured sound into Drums".into(),
        }],
        RoutePlan {
            no_change_guard: track_exists_guard("Missing", true),
            ..edit_route()
        },
        Some(directory.path()),
    );

    let artifact = run_artifact(&result);
    assert_eq!(artifact.status, "partial", "{}", artifact.content);
    assert_eq!(artifact.content["completion_outcome"], "complete");
    assert_eq!(artifact.content["edits"].as_array().unwrap().len(), 1);
    assert!(artifact.content["verification"].is_object());
    assert_eq!(artifact.content["verification"]["unavailable"], true);
    assert_eq!(facade.revision().unwrap(), start + 1);
    let requests = provider.requests.lock().unwrap();
    assert!(
        requests[2].1.iter().any(|message| matches!(
            message,
            HarnessMessage::ToolResult { name, is_error: false, content, .. }
                if name == "load_plugin_sound" && content.contains("committed")
        )),
        "the harness must bind the guarded revision and accept the committed sound load\n{:#?}",
        requests[2].1
    );
    drop(requests);
    facade.shutdown_sound_capture();
}

#[test]
fn partner_sound_save_binds_the_authorized_revision() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let track = add_midi_track(&booted.facade, "Drums");
    let instance = float_core::InstanceId::from_uuid(uuid::Uuid::new_v4());
    booted
        .facade
        .apply_batch(float_core::Batch::new(
            "Insert drums",
            vec![float_core::Command::InsertEffect(
                float_core::InsertEffect {
                    track,
                    instance,
                    plugin_id: "builtin:float.drums".into(),
                    at: 0,
                },
            )],
        ))
        .unwrap();
    let before = booted.facade.revision().unwrap();
    let provider = ScriptedProvider::new(vec![
        call("find_tools", json!({"query": "save plugin preset sound"})),
        call(
            "save_plugin_preset",
            json!({
                "instance_id": instance, "name": "Drums", "expected_revision": 999_999,
            }),
        ),
        finish("The built-in drum instrument cannot be stored as an AU or VST3 sound."),
    ]);
    run_scripted_with_route(
        &booted.facade,
        &provider,
        "Save the drum sound",
        RoutePlan {
            no_change_guard: track_exists_guard("Missing", true),
            ..edit_route()
        },
    );
    let requests = provider.requests.lock().unwrap();
    assert!(
        requests
            .iter()
            .flat_map(|(_, messages)| messages)
            .any(|message| matches!(message,
                HarnessMessage::ToolResult { name, content, is_error: true, .. }
                    if name == "save_plugin_preset" && content.contains("Only AU and VST3 plug-ins")
            )),
        "the run must bind its revision before validating the plug-in type"
    );
    assert_eq!(booted.facade.revision().unwrap(), before);
    booted.runtime.close_session().unwrap();
}

#[test]
fn repeated_finish_without_required_measurement_stops_after_one_repair() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    add_midi_track(&booted.facade, "Bass");
    let provider = ScriptedProvider::new(vec![
        finish("Done."),
        finish("Done again."),
        finish("Still done."),
        finish("Done once more."),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Measure the mix and tell me the peak",
        RoutePlan {
            mode: crate::jev_router::ResponseMode::AnswerWithProjectContext,
            audio_analysis: true,
            ..edit_route()
        },
    );
    assert_eq!(run_artifact(&result).status, "needsinput");
    assert_eq!(provider.requests.lock().unwrap().len(), 2);
    booted.runtime.close_session().unwrap();
}

#[test]
fn an_already_stored_preference_satisfies_capture_without_a_duplicate() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let prompt = "今後はリバーブを控えめにしてほしい";
    let path = memory::memory_path(directory.path());
    let stored = memory::add_candidate(
        &path,
        "Use less reverb",
        memory::PreferenceScope::Global,
        prompt,
        &[prompt],
        uuid::Uuid::new_v4(),
    )
    .unwrap();
    memory::review(&path, stored.id, true, None).unwrap();
    let provider = ScriptedProvider::new(vec![
        call(
            "remember_preference",
            json!({"text":"Use less reverb", "scope":"global", "evidence":prompt}),
        ),
        finish("その設定はすでに保存されています。"),
    ]);
    let result = run_scripted_messages_with_route_and_config(
        &booted.facade,
        &provider,
        vec![AiChatRole {
            role: "user".into(),
            content: prompt.into(),
        }],
        RoutePlan {
            remember_preference: true,
            ..read_only_route()
        },
        Some(directory.path()),
    );
    assert_eq!(run_artifact(&result).status, "completed");
    assert_eq!(provider.requests.lock().unwrap().len(), 2);
    assert!(
        !result
            .plan_artifacts
            .iter()
            .any(|artifact| artifact.stage == "preference_candidate"),
        "an existing preference is not offered again for approval"
    );
    let store = memory::load(&path);
    assert_eq!(store.items.len(), 1);
    assert_eq!(store.items[0].status, memory::PreferenceStatus::Approved);
    booted.runtime.close_session().unwrap();
}

#[test]
fn session_scoped_midi_injection_rejects_a_replacement_take() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let track = add_midi_track(&booted.facade, "Keys");
    let start = |facade: &crate::facade::DesktopFacade| {
        facade
            .arm_recording(Some(track), Some("midi-inject".into()), 0)
            .unwrap();
        facade
            .start_recording()
            .unwrap()
            .recording_session_id
            .unwrap()
    };
    let note = || {
        vec![float_engine::InjectedMidiEvent {
            at_ms: Some(0.0),
            sample_offset: None,
            status: 0x90,
            data1: 60,
            data2: 100,
        }]
    };
    let first = start(&booted.facade);
    booted.facade.stop_recording().unwrap();
    let replacement = start(&booted.facade);
    assert_ne!(first, replacement);
    assert!(
        booted
            .facade
            .inject_midi_for_session(&first, note())
            .is_err(),
        "a stale run-owned session must not write into the user's replacement take"
    );
    assert!(
        booted
            .facade
            .inject_midi_for_session(&replacement, note())
            .is_ok()
    );
    booted.facade.stop_recording().ok();
    booted.runtime.close_session().unwrap();
}

#[test]
fn progress_tells_the_user_what_happens_before_and_after_each_step() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let mut narrated = call(
        "create_midi_part",
        json!({"name":"Lead","instrument":"Float Synth","bars":"1-1","notes":MELODY}),
    )
    .unwrap();
    narrated.text = "Leadのパートを作ります。".into();
    let mut final_prose = finish("Created the part.").unwrap();
    final_prose.text = "Done.".into();
    let provider = ScriptedProvider::new(vec![Ok(narrated), Ok(final_prose)]);
    let updates = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&updates);
    let on_progress: crate::commands::AiProgressCallback = Arc::new(move |update| {
        let value = serde_json::to_value(update).unwrap();
        captured.lock().unwrap().push(value);
    });
    run_scoped_with_progress(
        &booted.facade,
        &provider,
        "Create a one-bar MIDI lead",
        None,
        CancellationToken::new(),
        None,
        Some(on_progress),
    );
    let updates = updates.lock().unwrap().clone();
    let position = |predicate: &dyn Fn(&Value) -> bool| {
        updates
            .iter()
            .position(predicate)
            .unwrap_or_else(|| panic!("missing event in {updates:#?}"))
    };
    let started = position(&|u| u["stage"] == "partner_turn_started" && u["turn"] == 1);
    let thought =
        position(&|u| u["stage"] == "partner_stream" && u["kind"] == "thinking" && u["turn"] == 1);
    let said = position(&|u| {
        u["stage"] == "partner_stream"
            && u["kind"] == "text"
            && u["delta"] == "Leadのパートを作ります。"
    });
    let kept = position(&|u| {
        u["stage"] == "partner_turn_finished" && u["turn"] == 1 && u["keep_text"] == true
    });
    let tool = position(&|u| {
        u["stage"] == "partner_tool:create_midi_part" && u["tool"] == "create_midi_part"
    });
    let step_id = updates[tool]["step_id"].clone();
    assert!(step_id.is_string());
    let done = position(&|u| {
        u["stage"] == "partner_tool_finished" && u["step_id"] == step_id && u["ok"] == true
    });
    assert!(started < thought && thought < said && said < kept && kept < tool && tool < done);
    // A turn that only finishes drops its prose: the reply carries it.
    position(&|u| {
        u["stage"] == "partner_turn_finished" && u["turn"] == 2 && u["keep_text"] == false
    });
    // finish is the reply, not a visible step.
    assert!(!updates.iter().any(|u| u["stage"] == "partner_tool:finish"));
    booted.runtime.close_session().unwrap();
}

#[test]
fn system_prompt_asks_for_a_sentence_before_tool_calls() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![finish("Nothing to do.")]);
    run_scoped(
        &booted.facade,
        &provider,
        "Hello",
        None,
        CancellationToken::new(),
        None,
    );
    let system = provider.system_instructions.lock().unwrap()[0].clone();
    assert!(system.contains("Before each group of tool calls, write one short sentence"));
    assert!(system.contains("## Song sections"));
    assert!(system.contains("Reuse matching existing sections"));
    assert!(system.contains(
        "A mix, instrument, or parameter adjustment does not authorize reorganizing sections"
    ));
    assert!(system.contains("960000 ticks per quarter note"));
    booted.runtime.close_session().unwrap();
}

#[test]
fn registered_sample_discovery_is_available_for_composition_and_arrangement() {
    // Scripted choices prove prompt injection and activation, not model initiative.
    for prompt in [
        "Compose a four-bar laid-back groove at the current tempo.",
        "Give the chorus a light organic percussion layer without changing the melody.",
    ] {
        let directory = tempfile::tempdir().unwrap();
        let booted = boot_for_test(directory.path());
        let provider = ScriptedProvider::new(vec![
            call("find_tools", json!({"query": "registered samples"})),
            finish("候補を確認しました。"),
        ]);
        run_scripted_with_route(&booted.facade, &provider, prompt, edit_route());
        let instructions = provider.system_instructions.lock().unwrap();
        assert!(instructions[0].contains("## Registered samples"));
        assert!(instructions[0].contains("明示的な検索指示を待たず登録サンプル"));
        let requests = provider.requests.lock().unwrap();
        for method in [
            "search_loop_library",
            "inspect_loop_library_item",
            "load_loop_into_track",
            "get_import_status",
        ] {
            assert!(requests[1].0.iter().any(|name| name == method), "{method}");
        }
        booted.runtime.close_session().unwrap();
    }
}

#[test]
fn sample_guidance_does_not_force_imports_for_gain_or_explicit_no_samples() {
    for (prompt, responses) in [
        (
            "Lower Bass by exactly 2 dB.",
            vec![
                call("set_track_mix", json!({"track":"Bass", "gain_db":-2.0})),
                finish("ゲインを変更しました。"),
            ],
        ),
        (
            "Compose a short lead with Float Synth only; no samples.",
            vec![
                call(
                    "create_midi_part",
                    json!({"name":"Lead","instrument":"Float Synth","bars":"1-1","notes":"1:1 C4 1 80"}),
                ),
                finish("Float Synthで作成しました。"),
            ],
        ),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let booted = boot_for_test(directory.path());
        booted
            .facade
            .agent_call(
                "create_midi_part".into(),
                json!({
                    "name":"Bass", "instrument":"Float Synth", "bars":"1-1", "notes":"1:1 C2 4 80"
                }),
            )
            .unwrap();
        let provider = ScriptedProvider::new(responses);
        let result = run_scripted_with_route(&booted.facade, &provider, prompt, edit_route());
        assert_eq!(
            run_artifact(&result).status,
            "completed",
            "{}",
            result.response.text
        );
        assert!(
            project_snapshot(&booted.facade)
                .tracks()
                .iter()
                .all(|track| { track.kind() != float_core::TrackKind::Audio })
        );
        let instructions = provider.system_instructions.lock().unwrap();
        assert!(instructions[0].contains("simple gain/parameter edits"));
        assert!(instructions[0].contains("no samples"));
        assert!(instructions[0].contains("never replace a requested instrument with a sample"));
        booted.runtime.close_session().unwrap();
    }
}

#[test]
fn command_schema_errors_name_the_failing_field() {
    let decode = |events: Value| {
        serde_path_to_error::deserialize::<_, float_core::Batch>(json!({
            "label": "program change",
            "commands": [{"kind": "add_midi_events", "payload": {
                "clip": "252dca05-a2ff-4362-a468-4c7e463f1303",
                "events": events
            }}]
        }))
        .map(|_| ())
        .map_err(|error| command_schema_error(&error))
    };
    // The shape models sent: the event kind as a string, not a tagged object.
    let flat = decode(json!([{"at": 0, "channel": 0, "kind": "program_change", "program": 32}]))
        .unwrap_err();
    assert!(flat.contains("commands[0]"), "{flat}");
    assert!(flat.contains("tagged by their own `kind`"), "{flat}");
    decode(json!([{"at": 0, "channel": 0, "kind": {"kind": "program_change", "program": 32}}]))
        .unwrap();
}

#[test]
fn reasoning_exhaustion_disables_reasoning_and_guides_recovery() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let exhausted = || {
        Ok(ToolChatResponse {
            text: String::new(),
            tool_calls: Vec::new(),
            provider_echo: None,
            telemetry: Some(crate::ai_provider::AiGenerationTelemetry {
                input_tokens: Some(4096),
                output_tokens: Some(8192),
                reasoning_tokens: Some(8191),
                duration_ms: Some(100),
                reasoning_mode: Some(crate::ai_provider::ReasoningMode::Default),
                max_output_tokens: Some(8192),
                cap_applied: true,
            }),
            recovered_from_text: false,
            incomplete_reason: Some(
                "LM Studio response did not complete (status: incomplete)".into(),
            ),
        })
    };
    let provider = ScriptedProvider::new(vec![
        exhausted(),
        call(
            "create_midi_part",
            json!({"name": "Bass", "instrument": "Float Synth", "bars": "1-1", "notes": "1:1 C2 4 100"}),
        ),
        finish("Created the bass part."),
    ]);
    let result = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(run(
            &booted.facade,
            &provider,
            AiProviderKind::LmStudio,
            "http://localhost".into(),
            "test-model".into(),
            None,
            vec![AiChatRole {
                role: "user".into(),
                content: "Create a bass part".into(),
            }],
            Duration::from_secs(60),
            CancellationToken::new(),
            edit_route(),
            None,
            None,
            None,
            None,
            PartnerEnvironment {
                config_dir: None,
                reasoning: true,
            },
        ))
        .unwrap();
    assert_eq!(run_artifact(&result).status, "completed");
    assert_eq!(
        *provider.reasoning_requests.lock().unwrap(),
        vec![true, false, false]
    );
    let requests = provider.requests.lock().unwrap();
    assert!(requests[1].1.iter().any(|message| matches!(
        message,
        HarnessMessage::User { content } if content.contains("Reasoning is now disabled")
    )));
    booted.runtime.close_session().unwrap();
}

#[test]
fn partial_runs_report_applied_edits_and_plan_progress_in_reply() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call(
            "update_plan",
            json!({"steps": [
                {"text": "ドラムを作成する", "status": "done"},
                {"text": "マスタリングを行う", "status": "in_progress"}
            ]}),
        ),
        call(
            "create_midi_part",
            json!({"name": "Drums", "instrument": "Float Drums", "bars": "1-1", "notes": "1:1 C2 1 110"}),
        ),
        Err("The AI provider timed out.".into()),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "ドラムを作ってマスタリングして",
        RoutePlan {
            response_language: "ja-JP".into(),
            ..edit_route()
        },
    );
    assert_eq!(run_artifact(&result).status, "partial");
    assert!(
        result
            .response
            .text
            .contains("ここまでに適用した編集（1件）"),
        "{}",
        result.response.text
    );
    assert!(
        result.response.text.contains("計画 1/2 ステップ完了"),
        "{}",
        result.response.text
    );
    assert!(
        result.response.text.contains("Drums"),
        "{}",
        result.response.text
    );
    assert!(
        result
            .response
            .text
            .contains("未完了の計画ステップ:\n- マスタリングを行う")
    );
    assert!(!result.response.text.contains("ドラムを作成する"));
    booted.runtime.close_session().unwrap();
}

#[test]
fn partner_run_needing_input_reports_remaining_plan_without_edits() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![
        call(
            "update_plan",
            json!({"steps": [
                {"text": "Inspect the arrangement", "status": "done"},
                {"text": "Review the bridge", "status": "in_progress"},
                {"text": "Check the ending", "status": "pending"},
                {"text": "Compare the references", "status": "blocked"}
            ]}),
        ),
        call(
            "ask_user",
            json!({"question": "Which reference should I use?"}),
        ),
    ]);
    let result = run_scripted_with_route(
        &booted.facade,
        &provider,
        "Review the arrangement",
        RoutePlan {
            response_language: "en".into(),
            ..read_only_route()
        },
    );
    assert_eq!(run_artifact(&result).status, "needsinput");
    let text = result.response.text;
    assert!(text.contains("Which reference should I use?"));
    assert!(text.contains("1/4 plan steps completed"));
    assert!(text.contains(
        "Remaining plan steps:\n- Review the bridge\n- Check the ending\n- Compare the references"
    ));
    assert!(!text.contains("Inspect the arrangement"));
    assert!(!text.contains("Edits applied before stopping"));
    booted.runtime.close_session().unwrap();
}

#[test]
fn prompt_examples_match_commands_and_the_builtin_drum_map() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![call("ask_user", json!({"question":"Which part?"}))]);
    run_scripted_with_route(
        &booted.facade,
        &provider,
        "Create a drum part",
        edit_route(),
    );
    let instructions = provider.system_instructions.lock().unwrap();
    let prompt = &instructions[0];
    let map = prompt
        .lines()
        .find(|line| line.starts_with("Float Drums pad map"))
        .unwrap();
    let notes: Vec<u8> = map
        .split_once(": ")
        .unwrap()
        .1
        .split('(')
        .skip(1)
        .map(|s| s.split(')').next().unwrap().parse().unwrap())
        .collect();
    let actual: Vec<u8> = (0..float_dsp::DRUM_PAD_COUNT)
        .map(|slot| float_dsp::drum_pad_note(slot).unwrap())
        .collect();
    assert_eq!(notes, actual);
    let examples = prompt
        .lines()
        .find(|line| line.starts_with("- Common raw Commands"))
        .unwrap();
    for kind in ["set_tempo", "add_marker", "add_track"] {
        let payload = examples
            .split(&format!("{kind} (`"))
            .nth(1)
            .unwrap()
            .split('`')
            .next()
            .unwrap();
        let payload: Value = serde_json::from_str(
            &payload.replace("<uuid>", "00000000-0000-0000-0000-000000000001"),
        )
        .unwrap();
        serde_json::from_value::<float_core::Command>(json!({"kind":kind,"payload":payload}))
            .unwrap();
    }
    booted.runtime.close_session().unwrap();
}
