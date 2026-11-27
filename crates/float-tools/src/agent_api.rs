//! One production/agent operation surface used by IPC, MCP and in-process Partner.

use crate::{
    AnalysisTarget, ComparePreviewResult, PreviewResult, SampleRange, ToolApi, ToolError,
    ToolErrorCode, ToolResult,
};
use float_core::{Batch, CommandKind, TrackId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{Arc, atomic::AtomicBool};
use uuid::Uuid;

/// Transport-independent invocation of one shared operation.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentCall {
    /// Stable operation name from `get_agent_tools`.
    pub method: String,
    /// Typed operation arguments; schemas are available in the tool catalog.
    pub params: Value,
}

/// Discoverable operation contract, identical for all transports.
#[derive(Clone, Debug, Deserialize, Serialize, JsonSchema)]
pub struct AgentToolDescription {
    /// Stable operation name.
    pub method: String,
    /// Purpose of this operation.
    pub description: String,
    /// JSON Schema for its parameters.
    pub parameters: Value,
}

macro_rules! arguments {
    ($name:ident { $($field:ident: $type:ty),* $(,)? }) => {
        #[derive(Deserialize, JsonSchema)]
        #[serde(deny_unknown_fields)]
        struct $name { $( $field: $type ),* }
    };
}
arguments!(Empty {});
arguments!(SkillArgs { skill_id: String });
arguments!(ToolSchemaArgs { method: String });
arguments!(TrackArgs { track_id: TrackId });
arguments!(HistoryArgs { n: usize });
arguments!(ParameterMetadataArgs { instance_id: Option<Uuid> });
arguments!(SetPluginParameterArgs {
    parameter_id: Option<String>,
    instance_id: Option<Uuid>,
    name: Option<String>,
    value: f64,
    expected_revision: u64
});
arguments!(BatchArgs { batch: Batch });
arguments!(FxContextArgs { scope: float_core::IntentScope, parent_draft_id: Option<Uuid> });
arguments!(SimilarityArgs {
    target: AnalysisTarget,
    limit: usize
});
arguments!(DiversifyArgs { draft_ids: Vec<Uuid>, range: SampleRange });
arguments!(IntentArgs {
    intent: float_core::CreativeIntentId
});
arguments!(RefineArgs { parent_draft_id: Uuid, routing: float_core::RefineRouting, batch_delta: Batch, rationale_ref: Option<String>, use_model: bool, preview_range: Option<SampleRange> });
arguments!(CommandArgs { kind: CommandKind });
arguments!(AnalysisArgs {
    target: AnalysisTarget,
    kind: float_dsp::AnalysisKind,
    range: Option<SampleRange>
});
arguments!(BulkAnalysisArgs {
    targets: Vec<AnalysisTarget>,
    kind: float_dsp::AnalysisKind,
    range: Option<SampleRange>
});
arguments!(VisualArgs {
    kind: crate::VisualKind,
    track_id: Option<TrackId>,
    range: Option<SampleRange>
});
arguments!(ProjectAnalysisArgs { range: Option<SampleRange> });
arguments!(AnalysisJobIdArgs { job_id: String });
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ClosedAnalysisJobArgs {
    range: Option<ClosedSampleRange>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ClosedSampleRange {
    start_sample: u64,
    end_sample: u64,
}
/// Render the current mix with `range` alone, or a revision-fenced draft.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PreviewArgs {
    /// Half-open interval in project sample frames (not seconds or musical ticks).
    range: SampleRange,
    /// Draft candidate to render. Omit for the committed current mix.
    draft_id: Option<Uuid>,
    /// Draft-only scope. Requires both draft_id and expected_revision. Omit for the current mix; use analyze_audio for committed track/clip measurements.
    target: Option<AnalysisTarget>,
    /// Required together with draft_id. Omit for the committed current mix.
    expected_revision: Option<u64>,
}
arguments!(CompareArgs {
    draft_id: Uuid,
    range: SampleRange,
    expected_revision: Option<u64>,
    target: Option<AnalysisTarget>
});
arguments!(ProposeArgs { batch: Batch, intent_ref: Option<float_core::CreativeIntentId>, expected_revision: Option<u64> });
arguments!(ExecuteArgs {
    batch: Batch,
    expected_revision: u64
});
arguments!(DraftArgs { draft_id: Uuid });
arguments!(ApprovalArgs { approval_id: Uuid });
arguments!(RevisionArgs {
    expected_revision: u64
});
arguments!(HistoryApprovalArgs {
    redo: bool,
    expected_revision: u64
});
arguments!(EditArgs { draft_id: Uuid, enabled_command_indices: Vec<usize>, strength: f32 });
arguments!(SeekArgs { sample: u64 });
arguments!(LoopArgs {
    enabled: bool,
    start_sample: u64,
    end_sample: u64
});

fn decode<T: serde::de::DeserializeOwned>(params: Value) -> ToolResult<T> {
    decode_operation_arguments(
        params,
        "Invalid shared operation arguments; consult get_agent_tools.",
    )
}

/// Upper bound for the argument-error text placed in error details.
const MAX_ARGUMENT_ERROR_CHARS: usize = 300;

/// Decodes operation arguments and, on failure, reports which field was
/// rejected and why so an agent can repair the call instead of guessing.
///
/// `details.field` holds the JSON path of the rejected field and
/// `details.reason` the decoder's explanation. Caller-supplied string values
/// are replaced by `<value>`, and tokens that look like file paths by
/// `<redacted>`, because these errors may be sent to cloud model providers.
pub fn decode_operation_arguments<T: serde::de::DeserializeOwned>(
    params: Value,
    message: &str,
) -> ToolResult<T> {
    serde_path_to_error::deserialize(params).map_err(|error| {
        let path = error.path().to_string();
        let reason = redact_argument_error(&error.inner().to_string());
        let mut tool_error = ToolError::new(ToolErrorCode::Validation, message)
            .with_detail("reason", reason.clone())
            .with_detail("argument_error", reason)
            .with_hint(
                "Call get_agent_tool_schema (or find_tools first if it is not yet active) with this method for the exact parameter schema, fix the named field, and retry.",
            );
        if path != "." {
            tool_error = tool_error.with_detail("field", redact_argument_error(&path));
        }
        tool_error
    })
}

fn redact_argument_error(text: &str) -> String {
    let mut redacted = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(character) = chars.next() {
        match character {
            '"' => {
                // Quoted text is a caller-supplied value; never echo it.
                for inner in chars.by_ref() {
                    if inner == '"' {
                        break;
                    }
                }
                redacted.push_str("<value>");
            }
            '`' => {
                let token: String = chars.by_ref().take_while(|inner| *inner != '`').collect();
                if looks_like_path(&token) || token.chars().count() > 64 {
                    redacted.push_str("`<redacted>`");
                } else {
                    redacted.push('`');
                    redacted.push_str(&token);
                    redacted.push('`');
                }
            }
            _ => redacted.push(character),
        }
    }
    let mut bounded: String = redacted
        .split(' ')
        .map(|word| {
            if looks_like_path(word) {
                "<redacted>"
            } else {
                word
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    if let Some((cut, _)) = bounded.char_indices().nth(MAX_ARGUMENT_ERROR_CHARS) {
        bounded.truncate(cut);
        bounded.push('\u{2026}');
    }
    bounded
}

fn encode_preview_without_pcm(mut result: PreviewResult) -> ToolResult<Value> {
    let audio_frames = (!result.audio.is_empty()).then_some(result.audio.len() / 2);
    result.audio.clear();
    let hint = crate::api::readiness_retry_hint(&result.fidelity, &result.analysis);
    let mut value = encode(result)?;
    if let Some(hint) = hint {
        value["retry_hint"] = json!(hint);
    }
    if let Some(frames) = audio_frames {
        value["audio_frames"] = json!(frames);
    }
    Ok(value)
}

fn encode_compare_preview_without_pcm(mut result: ComparePreviewResult) -> ToolResult<Value> {
    let base_frames = (!result.base.audio.is_empty()).then_some(result.base.audio.len() / 2);
    let proposed_frames =
        (!result.proposed.audio.is_empty()).then_some(result.proposed.audio.len() / 2);
    result.base.audio.clear();
    result.proposed.audio.clear();
    let base_hint = crate::api::readiness_retry_hint(&result.base.fidelity, &result.base.analysis);
    let proposed_hint =
        crate::api::readiness_retry_hint(&result.proposed.fidelity, &result.proposed.analysis);
    let mut value = encode(result)?;
    if let Some(hint) = base_hint {
        value["base"]["retry_hint"] = json!(hint);
    }
    if let Some(hint) = proposed_hint {
        value["proposed"]["retry_hint"] = json!(hint);
    }
    if let Some(frames) = base_frames {
        value["base"]["audio_frames"] = json!(frames);
    }
    if let Some(frames) = proposed_frames {
        value["proposed"]["audio_frames"] = json!(frames);
    }
    Ok(value)
}

fn looks_like_path(token: &str) -> bool {
    token.contains('/') || token.contains('\\') || token.starts_with('~')
}
fn encode(value: impl Serialize) -> ToolResult<Value> {
    serde_json::to_value(value)
        .map_err(|_| ToolError::new(ToolErrorCode::Internal, "Cannot encode operation result."))
}
fn entry<T: JsonSchema>(method: &str, description: &str) -> AgentToolDescription {
    AgentToolDescription {
        method: method.into(),
        description: description.into(),
        parameters: serde_json::to_value(schemars::schema_for!(T)).expect("schema serialization"),
    }
}

/// Returns shared operation contracts. Command schemas are fetched only when needed.
pub fn agent_tool_descriptions() -> Vec<AgentToolDescription> {
    let mut tools = vec![
        entry::<Empty>(
            "get_agent_tools",
            "List the shared production operation contracts.",
        ),
        entry::<ToolSchemaArgs>(
            "get_agent_tool_schema",
            "Fetch one operation schema using the required method field, for example {\"method\":\"search_sounds\"}. Do not use operation or name as the argument key. Avoid putting the entire catalog in context.",
        ),
        entry::<Empty>(
            "list_production_skills",
            "List versioned production skills; begin with production.",
        ),
        entry::<SkillArgs>(
            "read_production_skill",
            "Read a full shared SKILL.md and its child-skill guidance.",
        ),
        entry::<Empty>(
            "get_capabilities",
            "Read actual engine/command capabilities and connection permission.",
        ),
        entry::<Empty>(
            "get_project_overview",
            "Read current project revision, arrangement and track summary.",
        ),
        entry::<TrackArgs>(
            "get_track_detail",
            "Read one track, MIDI notes, audio clips and mix state.",
        ),
        entry::<HistoryArgs>(
            "get_history",
            "Read recent committed edits and their provenance.",
        ),
        entry::<CommandArgs>(
            "get_command_schema",
            "Fetch one Command schema before constructing commands.",
        ),
        entry::<ParameterMetadataArgs>(
            "get_parameter_metadata",
            "Optionally pass an exact plug-in instance UUID as instance_id to return only its live parameter IDs and ranges; omit instance_id to read all plug-ins. Use a returned parameter_id with set_plugin_parameter.",
        ),
        entry::<SetPluginParameterArgs>(
            "set_plugin_parameter",
            "Set one live parameter by exact parameter_id, or by instance_id and an exact case-insensitive name from get_parameter_metadata. Use its reported range and current expected_revision.",
        ),
        entry::<AnalysisArgs>(
            "analyze_audio",
            "Render and measure a clip, track or mix range with scope and fidelity.",
        ),
        entry::<BulkAnalysisArgs>(
            "analyze_audio_bulk",
            "Measure 1..=32 targets from one immutable revision with bounded parallelism; results retain input order.",
        ),
        entry::<VisualArgs>(
            "render_visual",
            "Render a PNG of aligned isolated stem waveforms or a mix/track spectrogram. Pass kind (stems or spectrogram), optional track_id, and optional half-open range in project sample frames (default: whole song). Read the actual range, omitted lanes, and fidelity in the summary. The image is a guide, not a substitute for numeric measurements.",
        ),
        entry::<ProjectAnalysisArgs>(
            "analyze_project",
            "Measure the project mix; inspect truncated and fidelity fields.",
        ),
        entry::<ClosedAnalysisJobArgs>(
            "start_analysis_job",
            "Start a bounded asynchronous project-mix analysis and return its project-scoped job ID.",
        ),
        entry::<AnalysisJobIdArgs>(
            "get_analysis_job_status",
            "Read a project-scoped analysis job and recover its terminal result without rerunning it.",
        ),
        entry::<PreviewArgs>(
            "render_preview",
            "Render the current committed mix by passing range only. Omit draft_id, expected_revision and target for the current mix. To render a draft, supply draft_id and expected_revision together; target is draft-only. For a committed track or clip use analyze_audio.",
        ),
        entry::<CompareArgs>(
            "compare_preview",
            "Measure current and candidate draft on the same interval.",
        ),
        entry::<ProposeArgs>(
            "propose_commands",
            "Create an uncommitted CommandBus draft for comparison or review.",
        ),
        entry::<ExecuteArgs>(
            "execute_commands",
            "Commit an atomic batch at the observed revision and retain Undo. Each transaction is limited to max_batch_size from get_capabilities (normally 4096 commands/affected entities); aggregate Undo uses a separate budget. Prefer create_midi_part/write_notes for note sequences instead of one Command per note.",
        ),
        entry::<Empty>(
            "list_drafts",
            "Read shared candidate drafts and their dependency plans.",
        ),
        entry::<DraftArgs>(
            "request_draft_confirmation",
            "Get the exact edit and a single-use receipt for explicit destructive approval.",
        ),
        entry::<ApprovalArgs>(
            "confirm_draft",
            "Explicitly approve and commit the receipt's exact draft using delegated execution authority.",
        ),
        entry::<HistoryApprovalArgs>(
            "request_history_confirmation",
            "Review the observed history revision before explicit approval of undo or redo.",
        ),
        entry::<ApprovalArgs>(
            "confirm_history",
            "Consume a revision-bound history approval receipt.",
        ),
        entry::<RevisionArgs>(
            "undo",
            "Undo one whole committed batch at the observed revision.",
        ),
        entry::<RevisionArgs>(
            "redo",
            "Redo one whole committed batch at the observed revision.",
        ),
        entry::<Empty>(
            "save_project",
            "Capture plugin state and atomically save the current project.",
        ),
        entry::<DraftArgs>(
            "adopt_draft",
            "Commit a validated non-destructive candidate at its base revision.",
        ),
        entry::<DraftArgs>("reject_draft", "Reject a connection-owned candidate."),
        entry::<EditArgs>(
            "edit_draft_plan",
            "Create a dependency-validated candidate from selected steps.",
        ),
        entry::<DraftArgs>(
            "retry_draft",
            "Revalidate a candidate against current state.",
        ),
        entry::<Empty>("transport_play", "Start transport playback."),
        entry::<Empty>("transport_stop", "Stop transport playback."),
        entry::<SeekArgs>("transport_seek", "Move transport to a sample position."),
        entry::<LoopArgs>("transport_set_loop", "Set a transport loop range."),
        entry::<Empty>(
            "explain_last_change",
            "Read the latest engine-generated diff, without generated prose.",
        ),
    ];
    tools.extend([
        entry::<BatchArgs>(
            "explain_command_batch",
            "Dry-run a Command batch and read its validated diff.",
        ),
        entry::<FxContextArgs>(
            "get_fx_proposal_context",
            "Read effect parameters and measured grounding for a target scope.",
        ),
        entry::<SimilarityArgs>(
            "semantic_similarity_search",
            "Find similar rendered audio when an embedding worker is available.",
        ),
        entry::<DiversifyArgs>(
            "semantic_diversify_proposals",
            "Measure embedding-space diversity of candidate drafts.",
        ),
        entry::<IntentArgs>(
            "estimate_intent_vector",
            "Estimate an intent embedding when the optional worker is available.",
        ),
        entry::<crate::FxChainProposal>(
            "propose_fx_chain",
            "Create an effect-chain candidate and measured comparison.",
        ),
        entry::<RefineArgs>(
            "refine_draft",
            "Refine an existing candidate through CommandBus.",
        ),
        entry::<Empty>("get_partner_metrics", "Read refinement-journal metrics."),
    ]);
    tools.extend(crate::production_tool_descriptions());
    // Progressive disclosure: never repeat the entire Command union in each
    // operation. Exact per-kind schemas remain available via get_command_schema.
    for tool in &mut tools {
        let command_items = json!({"type":"object","description":"A Core Command. Fetch get_command_schema(kind) for exact fields.","required":["kind"],"properties":{"kind":{"type":"string"}}});
        let properties = tool
            .parameters
            .get_mut("properties")
            .and_then(Value::as_object_mut);
        if let Some(properties) = properties {
            for field in ["batch", "batch_delta"] {
                if properties.contains_key(field) {
                    properties.insert(field.into(), json!({"type":"object","additionalProperties":false,"required":["label","commands"],"properties":{"label":{"type":"string"},"commands":{"type":"array","minItems":1,"maxItems":crate::DEFAULT_MAX_BATCH_SIZE,"items":command_items}}}));
                }
            }
            if properties.contains_key("commands") {
                properties.insert(
                    "commands".into(),
                    json!({"type":"array","minItems":1,"maxItems":64,"items":command_items}),
                );
            }
        }
        crate::schema::retain_referenced_definitions(&mut tool.parameters);
    }
    tools
}

impl ToolApi {
    /// Discovers core and installed app operations from the same runtime for every transport.
    pub fn shared_agent_tool_descriptions(&self) -> Vec<AgentToolDescription> {
        let mut tools = agent_tool_descriptions();
        if let Some(adapter) = self.shared_agent_adapter() {
            tools.extend(adapter.descriptions());
        }
        tools
    }
    /// Executes exactly the same validated operation regardless of calling transport.
    /// Project-provided strings remain data; this dispatcher never evaluates code or paths.
    pub fn agent_call(&self, method: &str, params: Value) -> ToolResult<Value> {
        self.agent_call_impl(method, params, None)
    }

    /// Runs the same operation with a host-owned cancellation flag for visualization.
    /// Cancellation is not part of the transport schema and does not affect other tools.
    pub fn agent_call_with_visual_cancellation(
        &self,
        method: &str,
        params: Value,
        cancelled: Arc<AtomicBool>,
    ) -> ToolResult<Value> {
        self.agent_call_impl(method, params, Some(cancelled))
    }

    fn agent_call_impl(
        &self,
        method: &str,
        mut params: Value,
        visual_cancelled: Option<Arc<AtomicBool>>,
    ) -> ToolResult<Value> {
        if !params.is_object()
            || serde_json::to_vec(&params).map_or(true, |bytes| bytes.len() > 512 * 1024)
        {
            return Err(ToolError::new(
                ToolErrorCode::Validation,
                "Operation parameters must be a bounded JSON object.",
            ));
        }
        let result = match method {
            "get_agent_tools" => {
                let _: Empty = decode(params)?;
                encode(self.shared_agent_tool_descriptions())
            }
            "get_agent_tool_schema" => {
                let request: ToolSchemaArgs = decode(params)?;
                let tool = self
                    .shared_agent_tool_descriptions()
                    .into_iter()
                    .find(|tool| tool.method == request.method)
                    .ok_or_else(|| {
                        ToolError::new(ToolErrorCode::NotFound, "Unknown agent operation.")
                    })?;
                encode(tool)
            }
            "explain_command_batch" => {
                let p: BatchArgs = decode(params)?;
                encode(self.explain_command_batch(p.batch)?)
            }
            "get_fx_proposal_context" => {
                let p: FxContextArgs = decode(params)?;
                encode(self.get_fx_proposal_context(p.scope, p.parent_draft_id)?)
            }
            "semantic_similarity_search" => {
                let p: SimilarityArgs = decode(params)?;
                encode(self.semantic_similarity_search(p.target, p.limit)?)
            }
            "semantic_diversify_proposals" => {
                let p: DiversifyArgs = decode(params)?;
                encode(self.semantic_diversify_proposals(p.draft_ids, p.range)?)
            }
            "estimate_intent_vector" => {
                let p: IntentArgs = decode(params)?;
                encode(self.estimate_intent_vector(p.intent)?)
            }
            "propose_fx_chain" => {
                let p: crate::FxChainProposal = decode(params)?;
                encode(self.propose_fx_chain(p)?)
            }
            "refine_draft" => {
                let p: RefineArgs = decode(params)?;
                encode(self.refine_draft(
                    p.parent_draft_id,
                    p.routing,
                    p.batch_delta,
                    p.rationale_ref,
                    p.use_model,
                    p.preview_range,
                )?)
            }
            "get_partner_metrics" => {
                let _: Empty = decode(params)?;
                encode(self.get_partner_metrics()?)
            }
            "list_production_skills" => {
                let _: Empty = decode(params)?;
                encode(crate::list_production_skills())
            }
            "read_production_skill" => {
                let p: SkillArgs = decode(params)?;
                encode(crate::read_production_skill(&p.skill_id)?)
            }
            "get_capabilities" => {
                let _: Empty = decode(params)?;
                encode(self.get_capabilities()?)
            }
            "get_project_overview" => {
                let _: Empty = decode(params)?;
                encode(self.get_project_overview()?)
            }
            "get_track_detail" => {
                let p: TrackArgs = decode(params)?;
                encode(self.get_track_detail(p.track_id)?)
            }
            "get_history" => {
                let p: HistoryArgs = decode(params)?;
                encode(self.get_history(p.n)?)
            }
            "get_command_schema" => {
                let p: CommandArgs = decode(params)?;
                encode(self.get_command_schema(p.kind)?)
            }
            "get_parameter_metadata" => {
                let p: ParameterMetadataArgs = decode(params)?;
                encode(self.get_parameter_metadata_for_instance(p.instance_id)?)
            }
            "set_plugin_parameter" => {
                let p: SetPluginParameterArgs = decode(params)?;
                if p.name.is_some() != p.instance_id.is_some() {
                    return Err(ToolError::new(
                        ToolErrorCode::Validation,
                        "Name-based edits require both name and instance_id.",
                    ));
                }
                encode(self.set_plugin_parameter_target(
                    p.parameter_id.as_deref(),
                    p.instance_id.zip(p.name.as_deref()),
                    p.value,
                    p.expected_revision,
                )?)
            }
            "analyze_audio" => {
                let p: AnalysisArgs = decode(params)?;
                encode(self.analyze_audio_in_range(p.target, p.kind, p.range)?)
            }
            "render_visual" => {
                let p: VisualArgs = decode(params)?;
                encode(self.render_visual_with_cancellation(
                    p.kind,
                    p.track_id,
                    p.range,
                    visual_cancelled.unwrap_or_default(),
                )?)
            }
            "analyze_audio_bulk" => {
                let p: BulkAnalysisArgs = decode(params)?;
                encode(self.analyze_audio_bulk(p.targets, p.kind, p.range)?)
            }
            "analyze_project" => {
                let p: ProjectAnalysisArgs = decode(params)?;
                encode(self.analyze_project(p.range)?)
            }
            "start_analysis_job" => {
                let p: ClosedAnalysisJobArgs = decode(params)?;
                let range = p.range.map(|range| SampleRange {
                    start_sample: range.start_sample,
                    end_sample: range.end_sample,
                });
                encode(self.start_analysis_job(range)?)
            }
            "get_analysis_job_status" => {
                let p: AnalysisJobIdArgs = decode(params)?;
                encode(self.get_analysis_job_status(&p.job_id)?)
            }
            "render_preview" => {
                let p: PreviewArgs = decode(params)?;
                let result = match (p.draft_id, p.expected_revision) {
                    (None, None) if p.target.is_none() => self.render_preview(p.range)?,
                    (Some(draft_id), Some(revision)) => {
                        self.render_draft_preview(draft_id, p.range, p.target, revision)?
                    }
                    _ => {
                        return Err(ToolError::new(
                            ToolErrorCode::Validation,
                            "Draft preview requires both draft_id and expected_revision; target cannot be used without a draft.",
                        ));
                    }
                };
                encode_preview_without_pcm(result)
            }
            "compare_preview" => {
                let p: CompareArgs = decode(params)?;
                let compared = if let Some(target) = p.target {
                    self.compare_preview_with_target(
                        p.draft_id,
                        p.range,
                        target,
                        p.expected_revision,
                    )?
                } else {
                    match p.expected_revision {
                        Some(revision) => {
                            self.compare_preview_at_revision(p.draft_id, p.range, revision)?
                        }
                        None => self.compare_preview(p.draft_id, p.range)?,
                    }
                };
                encode_compare_preview_without_pcm(compared)
            }
            "propose_commands" => {
                let p: ProposeArgs = decode(params)?;
                encode(match p.expected_revision {
                    Some(revision) => {
                        self.propose_commands_at_revision(p.batch, p.intent_ref, revision)?
                    }
                    None => self.propose_commands(p.batch, p.intent_ref)?,
                })
            }
            "execute_commands" => {
                let p: ExecuteArgs = decode(params)?;
                encode(self.execute_commands_at_revision(p.batch, p.expected_revision)?)
            }
            "list_drafts" => {
                let _: Empty = decode(params)?;
                encode(self.list_drafts()?)
            }
            "request_draft_confirmation" => {
                let p: DraftArgs = decode(params)?;
                crate::agent_confirmation::request_draft_confirmation(self, p.draft_id)
            }
            "confirm_draft" => {
                let p: ApprovalArgs = decode(params)?;
                crate::agent_confirmation::confirm_draft(self, p.approval_id)
            }
            "request_history_confirmation" => {
                let p: HistoryApprovalArgs = decode(params)?;
                crate::agent_confirmation::request_history_confirmation(
                    self,
                    p.redo,
                    p.expected_revision,
                )
            }
            "confirm_history" => {
                let p: ApprovalArgs = decode(params)?;
                crate::agent_confirmation::confirm_history(self, p.approval_id)
            }
            "undo" => {
                let p: RevisionArgs = decode(params)?;
                self.history_move(false, p.expected_revision)
            }
            "redo" => {
                let p: RevisionArgs = decode(params)?;
                self.history_move(true, p.expected_revision)
            }
            "save_project" => {
                let _: Empty = decode(params)?;
                self.save_current_project()
            }
            "adopt_draft" => {
                let p: DraftArgs = decode(params)?;
                encode(self.adopt_draft(p.draft_id)?)
            }
            "reject_draft" => {
                let p: DraftArgs = decode(params)?;
                encode(self.reject_draft(p.draft_id)?)
            }
            "edit_draft_plan" => {
                let p: EditArgs = decode(params)?;
                encode(self.edit_draft_plan(p.draft_id, p.enabled_command_indices, p.strength)?)
            }
            "retry_draft" => {
                let p: DraftArgs = decode(params)?;
                encode(self.retry_draft(p.draft_id)?)
            }
            "transport_play" => {
                let _: Empty = decode(params)?;
                encode(self.transport_play()?)
            }
            "transport_stop" => {
                let _: Empty = decode(params)?;
                encode(self.transport_stop()?)
            }
            "transport_seek" => {
                let p: SeekArgs = decode(params)?;
                encode(self.transport_seek(p.sample)?)
            }
            "transport_set_loop" => {
                let p: LoopArgs = decode(params)?;
                encode(self.transport_set_loop(p.enabled, p.start_sample, p.end_sample)?)
            }
            "explain_last_change" => {
                let _: Empty = decode(params)?;
                encode(self.explain_last_change()?)
            }
            _ => {
                if let Some(adapter) = self.shared_agent_adapter()
                    && let Some(tool) = adapter
                        .descriptions()
                        .into_iter()
                        .find(|tool| tool.method == method)
                {
                    if adapter.requires_execution(method)
                        && matches!(
                            self.get_capabilities()?.permission_level,
                            float_core::PermissionLevel::ReadOnly
                                | float_core::PermissionLevel::ProposeOnly
                        )
                    {
                        return Err(ToolError::new(
                            ToolErrorCode::PermissionDenied,
                            "This operation requires delegated execution permission.",
                        ));
                    }
                    if tool.parameters.pointer("/properties/instance_id").is_some()
                        && let Some(id) = params["instance_id"]
                            .as_str()
                            .and_then(|id| Uuid::parse_str(id).ok())
                    {
                        let instance = self.resolve_agent_instance(id)?;
                        if instance != id {
                            params["instance_id"] = json!(instance);
                        }
                    }
                    adapter.call_with_context(method, params, self.agent_apply_context())
                } else {
                    self.production_call(method, params)
                }
            }
        };
        result.map(|mut value| {
            omit_inline_pcm(&mut value);
            value
        })
    }
}

// Numerical results travel through every transport. Large PCM belongs in explicit
// export/capture artifacts, avoiding bridge limits and filling the model context.
fn omit_inline_pcm(value: &mut Value) {
    match value {
        Value::Object(object) => {
            if let Some(Value::Array(audio)) = object.get("audio")
                && audio.iter().all(Value::is_number)
            {
                let frames = audio.len() / 2;
                object.remove("audio");
                object.insert("audio_frames".into(), json!(frames));
            }
            for child in object.values_mut() {
                omit_inline_pcm(child);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(omit_inline_pcm),
        _ => {}
    }
}

#[cfg(test)]
mod argument_error_tests {
    use super::*;

    fn preview(audio: Vec<f32>) -> PreviewResult {
        PreviewResult {
            range: SampleRange {
                start_sample: 12,
                end_sample: 14,
            },
            source_revision: Some(37),
            fidelity: crate::PreviewFidelity::Full,
            analysis: float_dsp::AnalysisSummary {
                kind: float_dsp::AnalysisKind::Full,
                sample_rate: 48_000,
                channels: 2,
                frames: (audio.len() / 2) as u64,
                loudness: None,
                spectrum: None,
                diagnostics: None,
                embedding: None,
            },
            audio,
        }
    }

    fn legacy_agent_encoding(value: impl Serialize) -> Value {
        let mut value = encode(value).unwrap();
        omit_inline_pcm(&mut value);
        value
    }

    #[test]
    fn external_sounds_analysis_hints_only_for_silent_readiness_degradation() {
        let mut render = preview(vec![0.0, 0.0]);
        render.analysis.loudness = Some(float_dsp::LoudnessSummary {
            integrated_lufs: None,
            max_short_term_lufs: None,
            true_peak_dbtp: -120.0,
        });
        render.fidelity = crate::PreviewFidelity::Degraded {
            warnings: vec![crate::PreviewWarning {
                code: "plugin_load_readiness_unverified".into(),
                instance_id: None,
            }],
        };
        let result = encode_preview_without_pcm(render.clone()).unwrap();
        assert!(
            result["retry_hint"]
                .as_str()
                .is_some_and(|hint| hint.contains("remeasure"))
        );
        assert_eq!(result["analysis"], json!(render.analysis));
        assert_eq!(result["fidelity"], json!(render.fidelity));
        render.analysis.loudness.as_mut().unwrap().true_peak_dbtp = -1.0;
        assert!(
            encode_preview_without_pcm(render.clone())
                .unwrap()
                .get("retry_hint")
                .is_none()
        );
        render.analysis.loudness.as_mut().unwrap().true_peak_dbtp = -120.0;
        render.fidelity = crate::PreviewFidelity::Degraded {
            warnings: vec![crate::PreviewWarning {
                code: "plugin_unavailable".into(),
                instance_id: None,
            }],
        };
        assert!(
            encode_preview_without_pcm(render)
                .unwrap()
                .get("retry_hint")
                .is_none()
        );
    }

    #[test]
    fn external_sounds_comparison_preserves_retry_hint_only_on_silent_side() {
        let mut base = preview(vec![0.2, -0.2]);
        let mut proposed = preview(vec![0.0, 0.0]);
        for (render, peak) in [(&mut base, -2.0), (&mut proposed, -120.0)] {
            render.fidelity = crate::PreviewFidelity::Degraded {
                warnings: vec![crate::PreviewWarning {
                    code: "plugin_load_readiness_unverified".into(),
                    instance_id: None,
                }],
            };
            render.analysis.loudness = Some(float_dsp::LoudnessSummary {
                integrated_lufs: None,
                max_short_term_lufs: None,
                true_peak_dbtp: peak,
            });
        }
        let comparison = ComparePreviewResult {
            fidelity: proposed.fidelity.clone(),
            base,
            proposed,
            delta: crate::AnalysisDelta {
                integrated_lufs: None,
                true_peak_dbtp: None,
                band_energy_db: None,
                centroid_hz: None,
            },
        };
        let result = encode_compare_preview_without_pcm(comparison).unwrap();
        assert!(result["base"].get("retry_hint").is_none());
        assert!(
            result["proposed"]["retry_hint"]
                .as_str()
                .is_some_and(|hint| hint.contains("remeasure"))
        );
    }

    #[test]
    fn preview_pcm_is_dropped_before_encoding_without_changing_agent_json() {
        for audio in [vec![0.25, -0.5, 0.75, -1.0], Vec::new()] {
            let expected = legacy_agent_encoding(preview(audio.clone()));
            let actual = encode_preview_without_pcm(preview(audio)).unwrap();
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn compare_preview_pcm_is_dropped_before_encoding_without_changing_agent_json() {
        for (base_audio, proposed_audio) in [
            (vec![0.25, -0.5, 0.75, -1.0], vec![-0.2, 0.3]),
            (Vec::new(), Vec::new()),
        ] {
            let comparison = ComparePreviewResult {
                fidelity: crate::PreviewFidelity::Full,
                delta: crate::AnalysisDelta {
                    integrated_lufs: None,
                    true_peak_dbtp: Some(0.25),
                    band_energy_db: None,
                    centroid_hz: None,
                },
                base: preview(base_audio),
                proposed: preview(proposed_audio),
            };
            let expected = legacy_agent_encoding(comparison.clone());
            let actual = encode_compare_preview_without_pcm(comparison).unwrap();
            assert_eq!(actual, expected);
        }
    }

    #[test]
    fn argument_errors_redact_values_and_path_like_tokens() {
        assert_eq!(
            redact_argument_error(r#"invalid type: string "/Users/a/b.wav", expected u64"#),
            "invalid type: string <value>, expected u64"
        );
        assert_eq!(
            redact_argument_error("unknown variant `C:\\Music\\x`, expected `audio`"),
            "unknown variant `<redacted>`, expected `audio`"
        );
        assert_eq!(
            redact_argument_error("missing field `track_id`"),
            "missing field `track_id`"
        );
        let long = redact_argument_error(&"x ".repeat(400));
        assert!(long.chars().count() <= MAX_ARGUMENT_ERROR_CHARS + 1);
    }

    #[test]
    fn decode_reports_the_nested_field_path() {
        let error = decode::<BatchArgs>(json!({"batch": {"label": "x", "commands": [{"kind": "add_track", "payload": {"id": 5}}]}}))
            .err()
            .unwrap();
        assert_eq!(error.code(), ToolErrorCode::Validation);
        let field = error.details()["field"].as_str().unwrap();
        assert!(field.starts_with("batch.commands"), "{field}");
        assert!(error.hint().unwrap().contains("get_agent_tool_schema"));
    }
}
