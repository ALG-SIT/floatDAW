//! One production/agent operation surface used by IPC, MCP and in-process Partner.

use crate::{AnalysisTarget, SampleRange, ToolApi, ToolError, ToolErrorCode, ToolResult};
use float_core::{Batch, CommandKind, TrackId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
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
    kind: float_dsp::AnalysisKind
});
arguments!(ProjectAnalysisArgs { range: Option<SampleRange> });
arguments!(PreviewArgs { range: SampleRange });
arguments!(CompareArgs {
    draft_id: Uuid,
    range: SampleRange
});
arguments!(ProposeArgs { batch: Batch, intent_ref: Option<float_core::CreativeIntentId> });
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
    serde_json::from_value(params).map_err(|_| {
        ToolError::new(
            ToolErrorCode::Validation,
            "Invalid shared operation arguments; consult get_agent_tools.",
        )
    })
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
            "Fetch one operation's parameter schema as needed; avoid putting the entire catalog in context.",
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
        entry::<Empty>(
            "get_parameter_metadata",
            "Read valid parameter identifiers and ranges.",
        ),
        entry::<AnalysisArgs>(
            "analyze_audio",
            "Render and measure a clip, track or mix range with scope and fidelity.",
        ),
        entry::<ProjectAnalysisArgs>(
            "analyze_project",
            "Measure the project mix; inspect truncated and fidelity fields.",
        ),
        entry::<PreviewArgs>(
            "render_preview",
            "Render a bounded interval without changing the project.",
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
            "Commit an atomic batch at the observed revision and retain Undo.",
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
                    properties.insert(field.into(), json!({"type":"object","additionalProperties":false,"required":["label","commands"],"properties":{"label":{"type":"string"},"commands":{"type":"array","minItems":1,"maxItems":64,"items":command_items}}}));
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
                let _: Empty = decode(params)?;
                encode(self.get_parameter_metadata()?)
            }
            "analyze_audio" => {
                let p: AnalysisArgs = decode(params)?;
                encode(self.analyze_audio(p.target, p.kind)?)
            }
            "analyze_project" => {
                let p: ProjectAnalysisArgs = decode(params)?;
                encode(self.analyze_project(p.range)?)
            }
            "render_preview" => {
                let p: PreviewArgs = decode(params)?;
                encode(self.render_preview(p.range)?)
            }
            "compare_preview" => {
                let p: CompareArgs = decode(params)?;
                encode(self.compare_preview(p.draft_id, p.range)?)
            }
            "propose_commands" => {
                let p: ProposeArgs = decode(params)?;
                encode(self.propose_commands(p.batch, p.intent_ref)?)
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
                    && adapter
                        .descriptions()
                        .iter()
                        .any(|tool| tool.method == method)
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
