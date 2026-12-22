//! Loop tests with a scripted provider. Passing here does not mean a live
//! model succeeds; live checks run through `scripts/ai_partner_accept.py`.

use super::*;

use crate::ai_provider::{AiModelInfo, BoxFuture};
use crate::ai_tools::ToolChatResponse;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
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
        assert!(!request.require_tool);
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
    prose(message, None)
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
    let admitted = booted
        .runtime
        .service()
        .observe_next_offline_render_admission()
        .unwrap();
    let (observed_busy, released, result) = std::thread::scope(|scope| {
        let run_cancel = cancellation.clone();
        let worker = scope
            .spawn(|| run_scripted(facade, &provider, "Show the arrangement", None, run_cancel));
        // A probe can take the same slot. Wait for the real render to acquire
        // it before issuing any probes that could race with admission.
        admitted
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|error| {
                cancellation.cancel();
                panic!("render did not acquire the analysis slot: {error}");
            });
        let before_stop = probe();
        let until = std::time::Instant::now() + Duration::from_secs(2);
        cancellation.cancel();
        let observed_busy = match before_stop {
            Ok(_) => false,
            Err(error) if is_busy(&error) => true,
            Err(error) => panic!("Continued. probe error: {error:?}"),
        };
        let released = loop {
            if std::time::Instant::now() >= until {
                break false;
            }
            match probe() {
                Ok(_) => break std::time::Instant::now() <= until,
                Err(error) if is_busy(&error) => {}
                Err(error) => panic!("Continued. probe error: {error:?}"),
            }
            std::thread::sleep(Duration::from_millis(10));
        };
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

fn run_scripted(
    facade: &crate::facade::DesktopFacade,
    provider: &ScriptedProvider,
    prompt: &str,
    config_dir: Option<&std::path::Path>,
    cancellation: CancellationToken,
) -> ChatAiResult {
    run_scoped(facade, provider, prompt, config_dir, cancellation, None)
}

fn run_messages(
    facade: &crate::facade::DesktopFacade,
    provider: &ScriptedProvider,
    messages: Vec<AiChatRole>,
) -> ChatAiResult {
    run_messages_config(facade, provider, messages, None)
}
fn run_messages_config(
    facade: &crate::facade::DesktopFacade,
    provider: &ScriptedProvider,
    messages: Vec<AiChatRole>,
    config_dir: Option<&std::path::Path>,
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
            Duration::from_secs(60),
            CancellationToken::new(),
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

#[test]
fn compacts_old_history_and_continues_with_latest_request() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![finish("Continued successfully.")]);
    let old = "old verbose discussion ".repeat(10_000);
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
    let result = run_messages(&booted.facade, &provider, messages);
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
    let result = run_scripted(
        &booted.facade,
        &provider,
        "Inspect the project",
        None,
        CancellationToken::new(),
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
fn incomplete_summary_with_text_does_not_replace_history() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let mut provider = ScriptedProvider::new(vec![finish("Continued.")]);
    provider.summary_incomplete_reason = Some("Gemini stopped with MAX_TOKENS".into());
    let messages = [
        ("user", "Original goal".to_owned()),
        ("assistant", "old discussion ".repeat(14_000)),
        ("user", "Continue the mix".to_owned()),
    ]
    .into_iter()
    .map(|(role, content)| AiChatRole {
        role: role.into(),
        content,
    })
    .collect();
    let result = run_messages(&booted.facade, &provider, messages);
    assert_eq!(provider.summary_requests.lock().unwrap().len(), 1);
    assert_eq!(result.response.text, "Continued.");
    assert!(!provider.requests.lock().unwrap()[0].1.iter().any(
        |m| matches!(m,HarnessMessage::Assistant { text,.. } if text.contains("Keep the drums dry"))
    ));
    booted.runtime.close_session().unwrap();
}
#[test]
fn failed_compaction_trims_history_and_continues() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let mut provider = ScriptedProvider::new(vec![finish("Continued.")]);
    provider.summary_error = true;
    let messages = vec![
        AiChatRole {
            role: "user".into(),
            content: "Original goal".into(),
        },
        AiChatRole {
            role: "assistant".into(),
            content: "old discussion ".repeat(14_000),
        },
        AiChatRole {
            role: "user".into(),
            content: "Continue the mix".into(),
        },
    ];
    let result = run_messages(&booted.facade, &provider, messages);
    assert_eq!(result.response.text, "Continued.");
    assert_eq!(provider.summary_requests.lock().unwrap().len(), 1);
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert!(
        matches!(requests[0].1.last(), Some(HarnessMessage::User{ content }) if content == "Continue the mix")
    );
    assert!(!requests[0].1.iter().any(
        |m| matches!(m,HarnessMessage::Assistant {text,..} if text.contains("old discussion"))
    ));
    booted.runtime.close_session().unwrap();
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
    on_progress: Option<crate::command_core::AiProgressCallback>,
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
            on_progress,
            scope_track,
            None,
            PartnerEnvironment {
                config_dir: config_dir.map(std::path::Path::to_path_buf),
                ..PartnerEnvironment::default()
            },
        ))
        .unwrap()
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

    assert!(artifact.content.get("verification").is_none());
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
    let on_progress: crate::command_core::AiProgressCallback = Arc::new(move |update| {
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

fn scripted_read(index: usize) -> (&'static str, Value) {
    ("find_tools", json!({"query": format!("zznomatch{index}")}))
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
    let result = run_scripted(
        &booted.facade,
        &provider,
        "Inspect the project",
        None,
        CancellationToken::new(),
    );
    let artifact = run_artifact(&result);
    assert_eq!(artifact.status, "completed", "{}", result.response.text);
    assert_eq!(artifact.content["model_calls"], 42);
    assert_eq!(artifact.content["tool_calls"], 82);
    assert!(
        result
            .response
            .text
            .contains("Finished the long read-only analysis.")
    );
    let requests = provider.requests.lock().unwrap();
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
    let batch = (0..81).map(scripted_read).collect();
    let provider = ScriptedProvider::new(vec![calls(batch), finish("The whole batch ran.")]);
    let result = run_scripted(
        &booted.facade,
        &provider,
        "Inspect the project",
        None,
        CancellationToken::new(),
    );
    let artifact = run_artifact(&result);
    assert_eq!(artifact.status, "completed", "{}", result.response.text);
    assert_eq!(artifact.content["model_calls"], 2);
    assert_eq!(artifact.content["tool_calls"], 81);
    assert!(result.response.text.contains("The whole batch ran."));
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
        call("start_recording", json!({})),
        finish("Recording started."),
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
    assert_eq!(artifact.content["edits"].as_array().unwrap().len(), 2);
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
    let on_progress: crate::command_core::AiProgressCallback = Arc::new(move |update| {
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
fn autonomous_loop_corrects_an_error_and_returns_only_the_model_reply() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let before = booted.facade.revision().unwrap();
    let reply = "メロディーを追加しました。\n";
    let provider = ScriptedProvider::new(vec![
        call(
            "create_midi_part",
            json!({"name":"Lead", "instrument":"Float Synth", "bars":"1-1", "notes":"invalid"}),
        ),
        call(
            "create_midi_part",
            json!({"name":"Lead", "instrument":"Float Synth", "bars":"1-1", "notes":MELODY}),
        ),
        prose(reply, None),
    ]);
    let result = run_scripted(
        &booted.facade,
        &provider,
        "メロディーを追加",
        None,
        CancellationToken::new(),
    );
    assert_eq!(result.response.text, reply);
    assert_eq!(booted.facade.revision().unwrap(), before + 1);
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    for name in [
        "undo",
        "redo",
        "execute_commands",
        "propose_commands",
        "measure_mix",
        "update_plan",
    ] {
        assert!(requests[0].0.iter().any(|tool| tool == name), "{name}");
    }
    assert!(requests[1].1.iter().any(|message| matches!(message, HarnessMessage::ToolResult { is_error: true, content, .. } if !content.is_empty())));
    assert!(requests[2].1.iter().any(|message| matches!(message, HarnessMessage::ToolResult { is_error: false, content, .. } if content.contains("committed"))));
    booted.runtime.close_session().unwrap();
}

#[test]
fn autonomous_loop_keeps_going_after_ten_identical_tool_errors() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let mut turns = (0..10)
        .map(|_| call("read_observation", json!({"id":999})))
        .collect::<Vec<_>>();
    turns.push(prose("別の方法を使います。", None));
    let provider = ScriptedProvider::new(turns);
    let result = run_scripted(
        &booted.facade,
        &provider,
        "確認して",
        None,
        CancellationToken::new(),
    );
    assert_eq!(result.response.text, "別の方法を使います。");
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 11);
    let errors = requests[10]
        .1
        .iter()
        .filter_map(|m| match m {
            HarnessMessage::ToolResult {
                is_error: true,
                content,
                ..
            } => Some(content),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(errors.len(), 10);
    assert!(errors[9].contains("別の方法"));
    booted.runtime.close_session().unwrap();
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
fn external_sounds_direct_edit_resolves_id_past_catalog_limit() {
    use crate::plugin_catalog::{PluginCatalogEntry, PluginCatalogManager};
    use float_plugin::{BackendKind, PluginCapability};

    let directory = tempfile::tempdir().unwrap();
    let catalog = PluginCatalogManager::default();
    let instrument = "vst3:FFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF";
    let mut entries: Vec<_> = (0..1600)
        .map(|i| PluginCatalogEntry {
            id: format!("vst3:{i:032X}"),
            backend: BackendKind::Vst3,
            support: BackendKind::Vst3.support_level(),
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
        support: BackendKind::Vst3.support_level(),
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
    run_scripted(
        &booted.facade,
        &provider,
        "Create a lead part",
        None,
        CancellationToken::new(),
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
    assert!(content.contains("committed"), "{content}");
    assert_eq!(booted.facade.revision().unwrap(), start_revision + 1);
    booted.runtime.close_session().unwrap();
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
    assert_eq!(run_artifact(&result).status, "completed");
    assert!(
        project_snapshot(&booted.facade)
            .tracks()
            .iter()
            .any(|track| track.name() == "Bass")
    );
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
    responses.push(finish("Capture finished. What next?"));
    let provider = ScriptedProvider::new(responses).before_request(7, move || {
        facade.set_sound_capture_active_for_test(false);
    });
    let result = run_scripted(
        &booted.facade,
        &provider,
        "Check the sound capture",
        None,
        CancellationToken::new(),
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
        finish("Should I record a new take?"),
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
fn a_draft_request_builds_one_draft_and_never_commits() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let before = booted.facade.query_state().unwrap();
    let provider = ScriptedProvider::new(vec![
        call(
            "propose_commands",
            json!({"batch":{"label":"Add Counter", "commands":[{"kind":"add_track","payload":{"id":uuid::Uuid::new_v4(),"name":"Counter","kind":"midi"}}]},"expected_revision":before.revision}),
        ),
        call("project_summary", json!({})),
        finish("Here is a proposal."),
    ]);
    let result = run_scripted(
        &booted.facade,
        &provider,
        "トラックの追加を提案してください",
        None,
        CancellationToken::new(),
    );
    let after = booted.facade.query_state().unwrap();
    assert_eq!(after.revision, before.revision, "the project never changed");
    assert_eq!(after.tracks.len(), before.tracks.len());
    let draft_id = result.draft_id.expect("one Draft");
    let drafts = booted
        .facade
        .agent_call("list_drafts".into(), json!({}))
        .unwrap();
    assert!(drafts.to_string().contains(&draft_id.to_string()));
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
        let result = run_scripted(
            &booted.facade,
            &provider,
            "Adjust the Keys level",
            None,
            CancellationToken::new(),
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
        HarnessMessage::User { content } if content.contains("shorter response")
    )));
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
    run_scripted(
        &booted.facade,
        &provider,
        "Import audio",
        None,
        CancellationToken::new(),
    );
    let requests = provider.requests.lock().unwrap();
    assert!(requests[2].0.iter().any(|n| n == "get_import_status"));
    assert!(requests[2].1.iter().any(|m| matches!(m, HarnessMessage::ToolResult { name, content, is_error:false, .. } if name == "import_media_new_track" && content.contains("next_action") && content.contains("get_import_status"))));
    booted.runtime.close_session().unwrap();
}
#[test]
fn prompt_examples_match_commands_and_the_builtin_drum_map() {
    let directory = tempfile::tempdir().unwrap();
    let booted = boot_for_test(directory.path());
    let provider = ScriptedProvider::new(vec![finish("Which part?")]);
    run_scripted(
        &booted.facade,
        &provider,
        "Create a drum part",
        None,
        CancellationToken::new(),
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
#[test]
fn external_sounds_comparison_guidance_reaches_the_scripted_provider() {
    let directory = tempfile::tempdir().unwrap();
    let catalog = crate::plugin_catalog::PluginCatalogManager::default();
    catalog.publish_test_catalog(
        (0..2)
            .map(|i| crate::plugin_catalog::PluginCatalogEntry {
                id: format!("vst3:instrument-{i}"),
                backend: float_plugin::BackendKind::Vst3,
                support: float_plugin::BackendKind::Vst3.support_level(),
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
    run_scripted(
        &booted.facade,
        &provider,
        "Choose a lead instrument",
        None,
        CancellationToken::new(),
    );
    let instructions = provider.system_instructions.lock().unwrap();
    assert!(instructions.iter().any(|s| {
        s.contains("prefer installed external instruments over built-ins")
            && s.contains("open_plugin_editor")
            && s.contains("save_plugin_preset")
            && s.contains("do not stop to ask the user to choose a sound")
    }));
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
