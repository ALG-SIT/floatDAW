//! GUI コマンドと自動化 RPC が共有する処理。
use crate::ai_planning::ChatAiResult;
use crate::session::DesktopRuntime;
use float_core::Batch;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

pub(crate) fn headless_status() -> serde_json::Value {
    serde_json::json!({
        "current_version": env!("CARGO_PKG_VERSION"),
        "unavailable": "desktop_only",
        "offer": null,
    })
}

// Facade calls wait synchronously for the serialized Service thread. Foreign
// plug-in initialization and state capture can take seconds; never occupy an
// async executor thread while waiting, even for nominally cheap snapshots.
async fn run_service_call<T: Send + 'static>(
    operation: &'static str,
    call: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(call)
        .await
        .map_err(|_| format!("{operation} worker failed"))?
}

/// Saves a template without changing the open project.
pub fn save_template_snapshot(
    runtime: &DesktopRuntime,
    config_dir: &std::path::Path,
    name: &str,
    description: &str,
) -> Result<float_tools::ProjectTemplateEntry, String> {
    // Engine save captures external plugin state through its CommandBus before
    // persistence. Loading this committed generation avoids a later edit racing
    // between snapshot acquisition and state-blob capture.
    runtime
        .facade
        .save_complete_project()
        .map_err(error_string)?;
    let loaded = float_persist::load_project(runtime.facade.project_dir())
        .into_loaded()
        .ok_or_else(|| "the saved project could not be read".to_owned())?;
    float_tools::save_project_template(
        config_dir,
        runtime.facade.project_dir(),
        loaded.project(),
        name,
        description,
        crate::headless::APP_VERSION,
    )
    .map_err(error_string)
}

/// Reports storage used by the current project.
pub fn project_storage_json(facade: &crate::facade::DesktopFacade) -> serde_json::Value {
    serde_json::json!({
        "form": if facade.is_directory_project() { "directory" } else { "single_file" },
        "path": facade.document_path(),
    })
}

#[allow(clippy::too_many_arguments)]
/// Refines a proposed edit against its base revision.
pub async fn refine_ai_draft_core(
    facade: &crate::facade::DesktopFacade,
    provider_boundary: &dyn crate::ai_provider::AiProvider,
    secret: Option<crate::secrets::RedactedSecret>,
    cancellation_token: tokio_util::sync::CancellationToken,
    parent_draft_id: Uuid,
    routing: float_core::RefineRouting,
    feedback: String,
    provider: crate::ai_provider::AiProviderKind,
    endpoint: String,
    model: String,
    timeout: Duration,
    on_progress: Option<AiProgressCallback>,
) -> Result<RefineAiResult, String> {
    notify_ai_progress(&on_progress, "context_preparation");
    let facade = facade.clone();
    let parent_batch = {
        let facade = facade.clone();
        run_service_call("refine_ai_draft parent", move || {
            facade
                .draft_source_batch(parent_draft_id)
                .map_err(error_string)
        })
        .await?
    };
    let (schema, instruction, model_route) = if routing == float_core::RefineRouting::Adjust {
        (
            serde_json::to_value(schemars::schema_for!(AiRefineStrengthPlan))
                .map_err(|error| format!("Failed to build refine schema: {error}"))?,
            "Return a refine strength between 0 and 1. A request such as 'more subtle' or 'less' must reduce strength; 'stronger' may increase it. Return only the typed tool arguments. The app preserves every parent command, ID, and kind and validates the result.".to_owned(),
            "llm_strength_then_optional_onnx",
        )
    } else {
        let parent_json = serde_json::to_string(&parent_batch)
            .map_err(|error| format!("Failed to serialize parent draft: {error}"))?;
        let constraint = match routing {
            float_core::RefineRouting::Extend => {
                "Preserve every parent command in order and append only the minimum commands required by the feedback."
            }
            float_core::RefineRouting::Replace => {
                "Return a coherent replacement batch. Reuse existing entity IDs only where the parent already targets them."
            }
            float_core::RefineRouting::Adjust => unreachable!(),
        };
        (
            serde_json::to_value(schemars::schema_for!(Batch))
                .map_err(|error| format!("Failed to build refine schema: {error}"))?,
            format!(
                "Refine the trusted parent Draft from the user's feedback. {constraint} Do not invent media IDs. Return only the typed tool arguments.\nParent Batch:\n{parent_json}"
            ),
            "llm_structural_refine",
        )
    };

    let mut messages = vec![crate::ai_provider::AiChatRole {
        role: "user".to_owned(),
        content: feedback.to_owned(),
    }];
    let mut last_error = String::new();
    let mut retained_text = String::new();
    for attempt in 0..=1 {
        notify_ai_progress(&on_progress, "generation");
        let response = tokio::select! {
            result = provider_boundary.chat(
                &provider,
                &endpoint,
                &model,
                secret.as_ref(),
                &messages,
                Some(&instruction),
                Some(schema.clone()),
                None,
                timeout,
                false,
            ) => result,
            _ = cancellation_token.cancelled() => {
                return Err("AI request was cancelled by user".to_owned());
            }
        }?;
        if !response.text.trim().is_empty() {
            if !retained_text.is_empty() {
                retained_text.push_str("\n\n");
            }
            retained_text.push_str(response.text.trim());
        }
        notify_ai_progress(&on_progress, "validation");
        let candidate = response
            .proposed_batch
            .ok_or_else(|| "AI refine response did not contain typed tool arguments".to_owned());
        let proposal = match candidate {
            Ok(value) if routing == float_core::RefineRouting::Adjust => {
                match serde_json::from_value::<AiRefineStrengthPlan>(value)
                    .map_err(|error| format!("Invalid refine strength plan: {error}"))
                {
                    Ok(plan) => {
                        let facade = facade.clone();
                        let rationale = feedback.clone();
                        run_service_call("refine_ai_draft strength", move || {
                            facade
                                .refine_draft_strength(
                                    parent_draft_id,
                                    plan.strength,
                                    Some(rationale),
                                )
                                .map_err(error_string)
                        })
                        .await
                    }
                    Err(error) => Err(error),
                }
            }
            Ok(value) => match serde_json::from_value::<Batch>(value)
                .map_err(|error| format!("Invalid refined batch: {error}"))
            {
                Ok(batch) => {
                    let facade = facade.clone();
                    let rationale = feedback.clone();
                    run_service_call("refine_ai_draft batch", move || {
                        facade
                            .refine_draft_with_model(
                                parent_draft_id,
                                routing,
                                batch,
                                Some(rationale),
                            )
                            .map_err(error_string)
                    })
                    .await
                }
                Err(error) => Err(error),
            },
            Err(error) => Err(error),
        };
        match proposal {
            Ok(proposal) => {
                return Ok(RefineAiResult {
                    draft_id: proposal.draft_id,
                    base_revision: proposal.base_revision,
                    diff: proposal.diff,
                    text: retained_text,
                    model_route,
                });
            }
            Err(error) if attempt == 0 => {
                last_error = error;
                messages.push(crate::ai_provider::AiChatRole {
                    role: "user".to_owned(),
                    content: format!(
                        "The first refine result failed validation: {}. Repair only that failure and return typed tool arguments again.",
                        last_error
                    ),
                });
            }
            Err(error) => return Err(format!("AI refine failed after one repair: {error}")),
        }
    }
    Err(format!("AI refine failed: {last_error}"))
}

/// Converts a displayable failure to the command error payload.
pub fn error_string(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// Renders a proposal failure including the Tool API's structured detail.
///
/// `ToolError`'s `Display` writes only the controlled summary, so a rejected AI
/// batch reaches the UI as a bare "The command batch failed validation." The
/// `reason` and `hint` fields are the only parts that say which command was
/// wrong, so the proposal boundary expands them.
pub fn proposal_error_string(error: &crate::facade::DesktopError) -> String {
    let crate::facade::DesktopError::Tool(tool_error) = error else {
        return error.to_string();
    };

    let mut rendered = tool_error.message().to_string();
    if let Some(reason) = tool_error.details().get("reason").and_then(|v| v.as_str()) {
        rendered.push_str(" (");
        rendered.push_str(reason);
        rendered.push(')');
    }
    for (key, value) in tool_error.details() {
        if key != "reason" {
            rendered.push_str(&format!(" [{key}={value}]"));
        }
    }
    if let Some(hint) = tool_error.hint() {
        rendered.push(' ');
        rendered.push_str(hint);
    }
    rendered
}

const PREVIEW_AUDIO_EXTENSIONS: &[&str] = &[
    "wav", "wave", "aif", "aiff", "aifc", "flac", "mp3", "m4a", "mp4", "aac", "alac", "caf",
];
const MAX_PREVIEW_AUDIO_BYTES: u64 = 256 * 1024 * 1024;

/// Reads preview audio after validating its path and size.
pub fn read_audio_preview_bytes(path: &std::path::Path) -> Result<Vec<u8>, String> {
    if !path.is_absolute() {
        return Err("Preview path must be absolute".to_owned());
    }
    let canonical = path
        .canonicalize()
        .map_err(|_| "Preview file does not exist".to_owned())?;
    let extension = canonical
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !PREVIEW_AUDIO_EXTENSIONS.contains(&extension.as_str()) {
        return Err("Preview file is not a supported audio format".to_owned());
    }
    let metadata = std::fs::metadata(&canonical).map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("Preview path is not a file".to_owned());
    }
    if metadata.len() > MAX_PREVIEW_AUDIO_BYTES {
        return Err("Preview file is too large".to_owned());
    }
    std::fs::read(&canonical).map_err(|error| error.to_string())
}

/// Opens the provider usage page in the system browser.
pub async fn open_chatgpt_usage() -> Result<(), String> {
    const URL: &str = "https://chatgpt.com/settings/usage";
    #[cfg(target_os = "macos")]
    let mut command = tokio::process::Command::new("/usr/bin/open");
    #[cfg(target_os = "windows")]
    let mut command = tokio::process::Command::new("explorer.exe");
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut command = tokio::process::Command::new("xdg-open");

    let status = command
        .arg(URL)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .await
        .map_err(|_| "Could not open ChatGPT usage settings".to_owned())?;
    if cfg!(target_os = "windows") || status.success() {
        Ok(())
    } else {
        Err("Could not open ChatGPT usage settings".into())
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub(crate) struct AiProgressPlanStep {
    pub text: String,
    pub status: String,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
/// Serializable progress emitted during an AI operation.
pub struct AiProgressUpdate {
    /// Current execution stage.
    pub stage: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Current plan when supplied by the provider.
    pub(crate) plan: Option<Vec<AiProgressPlanStep>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Short description of progress.
    pub summary: Option<String>,
    /// Stage-specific fields (turn, delta, step_id, tool, ok, keep_text),
    /// flattened into the event payload.
    #[serde(flatten)]
    pub detail: Option<serde_json::Map<String, serde_json::Value>>,
}

/// Receives progress for one AI request.
pub type AiProgressCallback = Arc<dyn Fn(AiProgressUpdate) + Send + Sync>;

#[derive(Clone, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct AiRefineStrengthPlan {
    /// Relative intensity for the parent commands, from no change to full strength.
    strength: f32,
}

#[derive(serde::Serialize)]
/// Updated draft returned by a refinement request.
pub struct RefineAiResult {
    /// Identifier of the refined draft.
    pub draft_id: Uuid,
    /// Project revision on which the draft is based.
    pub base_revision: u64,
    /// Proposed changes relative to that revision.
    pub diff: float_core::StructuredDiff,
    /// Provider explanation retained in the conversation lineage.
    pub text: String,
    /// Whether the optional local ONNX path was eligible for this adjustment.
    pub model_route: &'static str,
}

fn notify_ai_progress(callback: &Option<AiProgressCallback>, stage: &str) {
    if let Some(callback) = callback {
        callback(AiProgressUpdate {
            stage: stage.to_owned(),
            plan: None,
            summary: None,
            detail: None,
        });
    }
}

#[allow(clippy::too_many_arguments)]
/// Runs a Partner turn with the supplied provider and request lifetime.
pub async fn chat_ai_core(
    facade: &crate::DesktopFacade,
    provider_boundary: &dyn crate::ai_provider::AiProvider,
    raw_secret: Option<String>,
    cancellation_token: tokio_util::sync::CancellationToken,
    provider: crate::ai_provider::AiProviderKind,
    endpoint: Option<String>,
    model: String,
    messages: Vec<crate::ai_provider::AiChatRole>,
    scope_track_id: Option<String>,
    scope_clip_id: Option<String>,
    on_progress: Option<AiProgressCallback>,
    partner_environment: crate::partner::PartnerEnvironment,
) -> Result<ChatAiResult, String> {
    let redacted = raw_secret.map(crate::secrets::RedactedSecret);
    let ep = endpoint.unwrap_or_default();
    notify_ai_progress(&on_progress, "context_preparation");
    crate::partner::run(
        facade,
        provider_boundary,
        provider,
        ep,
        model,
        redacted,
        messages,
        crate::ai_provider::NO_AI_TIME_LIMIT,
        cancellation_token,
        on_progress,
        scope_track_id,
        scope_clip_id,
        partner_environment,
    )
    .await
}

#[cfg(test)]
mod template_tests {
    use super::save_template_snapshot;
    use float_core::{TrackId, TrackKind};
    use uuid::Uuid;
    #[test]
    fn template_save_rejects_incomplete_vendor_state_and_keeps_current_project() {
        let directory = tempfile::tempdir().unwrap();
        let booted = crate::boot::boot_legacy_fixture(
            &crate::boot::BootOptions {
                project_dir: directory.path().join("template-source.floatproj"),
                force_new: true,
                app_version: "template-test".into(),
                config_dir: directory.path().to_path_buf(),
                work_root: directory.path().join("work"),
                audio: crate::AudioMode::Null,
                plugin_catalog: None,
            },
            &crate::boot::NonInteractivePrompter {
                on_unclean: crate::boot::UncleanShutdownPolicy::Discard,
                on_backup: crate::boot::BackupPolicy::Abort,
            },
        )
        .unwrap();
        let track = TrackId::from_uuid(Uuid::new_v4());
        booted
            .facade
            .apply_batch(float_core::Batch::new(
                "Missing vendor",
                vec![
                    float_core::Command::AddTrack(float_core::AddTrack {
                        id: track,
                        kind: TrackKind::Audio,
                        name: "Source".into(),
                    }),
                    float_core::Command::InsertEffect(float_core::InsertEffect {
                        track,
                        instance: float_core::InstanceId::from_uuid(Uuid::new_v4()),
                        plugin_id: "vst3:dev.floatdaw.missing-gui-audit-plugin".into(),
                        at: 0,
                    }),
                ],
            ))
            .unwrap();
        let before = booted.facade.query_state().unwrap();
        let templates = float_tools::list_project_templates(directory.path()).unwrap();
        assert!(
            save_template_snapshot(&booted.runtime, directory.path(), "Incomplete", "").is_err()
        );
        assert_eq!(
            float_tools::list_project_templates(directory.path())
                .unwrap()
                .len(),
            templates.len()
        );
        let after = booted.facade.query_state().unwrap();
        assert_eq!(after.project_path, before.project_path);
        assert_eq!(after.tracks[0].track_id, track);
        assert!(after.has_unsaved_changes);
        booted.runtime.close_session().unwrap();
    }
}
