//! v3 §6.2 single Tool API implementation and v3 §11 permission boundary.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use float_core::{
    Actor, Batch, COMMAND_KINDS, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement,
    CommandAvailability, CommandCapability, CommandError, CommandImpl, CommandKind, CommandPolicy,
    Db, DiffOperation, HistoryEntry, HistoryEntryId, PermissionClass, PermissionLevel, Project,
    ProjectRevision, StructuredDiff, TempoSegment, TimeSignature, Timestamp, TrackId, TrackKind,
    command_capability,
};
use float_engine::{
    EngineServiceError, EngineServiceThread, EngineServiceThreadError, GraphCompileError,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{COMMAND_SCHEMA_VERSION, command_schema};

/// Current semver of the in-process Tool API contract.
pub const TOOL_API_VERSION: &str = "0.1.0";
/// MCP protocol revision used by the Phase 0 stdio server.
pub const MCP_PROTOCOL_VERSION: &str = "2025-11-25";
/// Default Core safety budget for one external batch.
pub const DEFAULT_MAX_BATCH_SIZE: usize = 64;

/// Machine-readable Tool API error categories.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolErrorCode {
    /// A typed command is unavailable in this implementation phase.
    NotAvailable,
    /// Input failed command or project validation.
    Validation,
    /// A referenced entity or draft does not exist.
    NotFound,
    /// The connection policy forbids the requested operation.
    PermissionDenied,
    /// A destructive action needs a future trusted UI confirmation.
    ConfirmationRequired,
    /// A proposal no longer matches the current committed revision.
    StaleDraft,
    /// Playback graph compilation rejected the proposed state.
    CompileFailed,
    /// A committed write could not be persisted.
    PersistenceFailed,
    /// The Service thread or Tool API invariant failed.
    Internal,
}

/// Structured error returned by every Tool API operation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ToolError {
    code: ToolErrorCode,
    message: String,
    details: BTreeMap<String, Value>,
    hint: Option<String>,
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ToolError {}

impl ToolError {
    /// Creates an error with a controlled, project-independent message.
    pub fn new(code: ToolErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: BTreeMap::new(),
            hint: None,
        }
    }

    /// Returns the stable error category.
    pub const fn code(&self) -> ToolErrorCode {
        self.code
    }

    /// Returns the controlled summary.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Returns machine-readable error context.
    pub const fn details(&self) -> &BTreeMap<String, Value> {
        &self.details
    }

    /// Returns a controlled recovery suggestion.
    pub fn hint(&self) -> Option<&str> {
        self.hint.as_deref()
    }

    /// Adds one machine-readable detail field.
    pub fn with_detail(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.details.insert(key.into(), value.into());
        self
    }

    /// Adds one controlled recovery suggestion.
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub(crate) fn not_available(kind: CommandKind, planned_phase: Option<u8>) -> Self {
        let mut error = Self::new(
            ToolErrorCode::NotAvailable,
            "The requested command is not available in this build.",
        )
        .with_detail("command_kind", json!(kind))
        .with_hint("Call get_capabilities and choose an allowed command kind.");
        if let Some(phase) = planned_phase {
            error = error.with_detail("planned_phase", json!(phase));
        }
        error
    }
}

/// Convenience result type for the Tool API.
pub type ToolResult<T> = Result<T, ToolError>;

/// Optional persistence target used by the standalone Phase 0 server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectPersistence {
    project_dir: PathBuf,
    app_version: String,
}

impl ProjectPersistence {
    /// Creates a post-commit atomic-save target.
    pub fn new(project_dir: impl Into<PathBuf>, app_version: impl Into<String>) -> Self {
        Self {
            project_dir: project_dir.into(),
            app_version: app_version.into(),
        }
    }
}

#[derive(Clone)]
struct StoredDraft {
    session_id: String,
    batch: Batch,
    base_revision: ProjectRevision,
    destructive: bool,
    diff: StructuredDiff,
}

/// Process-wide proposal store shared by MCP connections and the trusted desktop UI.
#[derive(Clone, Default)]
pub struct DraftStore {
    drafts: Arc<Mutex<HashMap<Uuid, StoredDraft>>>,
}

impl DraftStore {
    /// Returns all pending drafts in stable identifier order.
    pub fn list(&self) -> ToolResult<Vec<DraftView>> {
        let mut drafts: Vec<_> = self
            .lock()?
            .iter()
            .map(|(draft_id, draft)| DraftView {
                draft_id: *draft_id,
                session_id: draft.session_id.clone(),
                label: draft.batch.label.clone(),
                base_revision: draft.base_revision.get(),
                destructive: draft.destructive,
                diff: draft.diff.clone(),
            })
            .collect();
        drafts.sort_by_key(|draft| draft.draft_id);
        Ok(drafts)
    }

    fn lock(&self) -> ToolResult<MutexGuard<'_, HashMap<Uuid, StoredDraft>>> {
        self.drafts.lock().map_err(|_| {
            ToolError::new(
                ToolErrorCode::Internal,
                "The process-wide draft store could not be accessed.",
            )
        })
    }
}

/// v3 §6.2 single semantic implementation shared by MCP and future Tauri IPC.
pub struct ToolApi {
    service: Arc<EngineServiceThread>,
    session_id: String,
    policy: CommandPolicy,
    drafts: DraftStore,
    persistence: Option<ProjectPersistence>,
}

impl ToolApi {
    /// Creates one connection-scoped Tool API and AI audit session.
    pub fn new(
        service: Arc<EngineServiceThread>,
        session_id: impl Into<String>,
        permission_level: PermissionLevel,
        persistence: Option<ProjectPersistence>,
    ) -> Self {
        Self::new_with_draft_store(
            service,
            session_id,
            permission_level,
            persistence,
            DraftStore::default(),
        )
    }

    /// Creates a connection-scoped API backed by a process-wide proposal store.
    pub fn new_with_draft_store(
        service: Arc<EngineServiceThread>,
        session_id: impl Into<String>,
        permission_level: PermissionLevel,
        persistence: Option<ProjectPersistence>,
        drafts: DraftStore,
    ) -> Self {
        Self {
            service,
            session_id: session_id.into(),
            policy: CommandPolicy::for_level(permission_level, DEFAULT_MAX_BATCH_SIZE),
            drafts,
            persistence,
        }
    }

    /// Returns the connection-scoped AI session identifier.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Returns the process-wide proposal store used by this connection.
    pub fn draft_store(&self) -> DraftStore {
        self.drafts.clone()
    }

    /// Returns tempo, meter, sample rate, tracks, length, and recent mixed-actor history.
    pub fn get_project_overview(&self) -> ToolResult<ProjectOverview> {
        let snapshot = self.snapshot()?;
        let project = snapshot.project();
        let signature = project.meta().time_signature();
        let tracks = project
            .tracks()
            .iter()
            .map(|track| TrackSummary {
                track_id: track.id(),
                kind: track.kind(),
                name: track.name().to_owned(),
                clip_count: track.clips().len(),
                gain_db: track.volume(),
                pan: track.pan().get(),
                mute: track.mute(),
                solo: track.solo(),
            })
            .collect();
        Ok(ProjectOverview {
            revision: snapshot.revision().get(),
            sample_rate: project.meta().sample_rate(),
            tempo_segments: project.meta().tempo_map().segments().to_vec(),
            time_signature: TimeSignatureView::from(signature),
            tracks,
            length_samples: project_length_samples(project),
            recent_history: history_views(snapshot.history(), 10),
        })
    }

    /// Returns clip placement/extent/fades/gain plus one track's mix state.
    pub fn get_track_detail(&self, track_id: TrackId) -> ToolResult<TrackDetail> {
        let snapshot = self.snapshot()?;
        let track = snapshot
            .project()
            .track(track_id)
            .ok_or_else(|| not_found("track", json!(track_id)))?;
        Ok(TrackDetail {
            track_id: track.id(),
            kind: track.kind(),
            name: track.name().to_owned(),
            gain_db: track.volume(),
            pan: track.pan().get(),
            mute: track.mute(),
            solo: track.solo(),
            clips: track
                .clips()
                .iter()
                .map(|clip| ClipDetail {
                    clip_id: clip.id,
                    placement: clip.placement,
                    extent: clip.extent,
                    content: clip.content.clone(),
                    fades: clip.fades,
                    gain_db: clip.gain,
                })
                .collect(),
        })
    }

    /// Returns the newest `n` committed User and AI operations.
    pub fn get_history(&self, n: usize) -> ToolResult<HistoryResult> {
        let snapshot = self.snapshot()?;
        Ok(HistoryResult {
            revision: snapshot.revision().get(),
            entries: history_views(snapshot.history(), n.min(100)),
        })
    }

    /// Runs the transactional pipeline and stores an uncommitted compiled draft.
    pub fn propose_commands(&self, batch: Batch) -> ToolResult<ProposalResult> {
        let draft = self
            .service
            .propose_batch(
                batch.clone(),
                float_core::ApplyContext::propose(
                    self.actor(),
                    now_timestamp(),
                    self.policy.clone(),
                ),
            )
            .map_err(map_service_thread_error)?;
        let destructive = batch_is_destructive(&batch)
            || draft.structured_diff().impact().destructive_effects() > 0;
        let draft_id = Uuid::new_v4();
        self.drafts.lock()?.insert(
            draft_id,
            StoredDraft {
                session_id: self.session_id.clone(),
                batch,
                base_revision: draft.base_revision(),
                destructive,
                diff: draft.structured_diff().clone(),
            },
        );
        Ok(ProposalResult {
            draft_id,
            base_revision: draft.base_revision().get(),
            diff: draft.structured_diff().clone(),
        })
    }

    /// Immediately commits a safe batch when this connection is ExecuteSafe.
    pub fn execute_commands(&self, batch: Batch) -> ToolResult<CommitView> {
        let result = self
            .service
            .apply_batch(
                batch,
                float_core::ApplyContext::execute(
                    self.actor(),
                    now_timestamp(),
                    self.policy.clone(),
                ),
            )
            .map_err(map_service_thread_error)?;
        self.persist_after_commit()?;
        Ok(CommitView::from(result))
    }

    /// Commits a non-stale safe draft for an ExecuteSafe connection.
    pub fn adopt_draft(&self, draft_id: Uuid) -> ToolResult<CommitView> {
        if self.policy.permission_level() == PermissionLevel::ProposeOnly {
            return Err(ToolError::new(
                ToolErrorCode::PermissionDenied,
                "ProposeOnly connections cannot adopt drafts.",
            )
            .with_detail("draft_id", json!(draft_id))
            .with_hint("Wait for a user to adopt the proposal in the Float DAW UI."));
        }
        let draft = self
            .drafts
            .lock()?
            .get(&draft_id)
            .cloned()
            .ok_or_else(|| not_found("draft", json!(draft_id)))?;
        if draft.session_id != self.session_id {
            return Err(not_found("draft", json!(draft_id)));
        }
        if draft.destructive {
            return Err(ToolError::new(
                ToolErrorCode::ConfirmationRequired,
                "Destructive draft adoption requires the trusted Float DAW UI.",
            )
            .with_detail("draft_id", json!(draft_id))
            .with_hint("Wait for a user to review the native confirmation dialog."));
        }
        let result = self
            .service
            .apply_batch_at_revision(
                draft.batch,
                draft.base_revision,
                float_core::ApplyContext::execute(
                    self.actor(),
                    now_timestamp(),
                    CommandPolicy::for_level(PermissionLevel::ExecuteSafe, DEFAULT_MAX_BATCH_SIZE),
                ),
            )
            .map_err(map_service_thread_error)?;
        self.drafts.lock()?.remove(&draft_id);
        self.persist_after_commit()?;
        Ok(CommitView::from(result))
    }

    /// Commits a proposal after a trusted UI decision.
    ///
    /// The `confirmed` value is intentionally accepted only by this in-process method.
    /// No MCP or WebView request type contains a caller-controlled confirmation field.
    pub fn adopt_draft_from_trusted_ui(
        &self,
        draft_id: Uuid,
        confirmed: bool,
    ) -> ToolResult<CommitView> {
        let draft = self
            .drafts
            .lock()?
            .get(&draft_id)
            .cloned()
            .ok_or_else(|| not_found("draft", json!(draft_id)))?;
        if draft.destructive && !confirmed {
            return Err(ToolError::new(
                ToolErrorCode::ConfirmationRequired,
                "The destructive proposal was not confirmed by the native UI.",
            )
            .with_detail("draft_id", json!(draft_id)));
        }
        let policy_level = if draft.destructive {
            PermissionLevel::ExecuteDestructiveRequiresConfirm
        } else {
            PermissionLevel::ExecuteSafe
        };
        let result = self
            .service
            .apply_batch_at_revision(
                draft.batch,
                draft.base_revision,
                float_core::ApplyContext::execute(
                    Actor::AI {
                        session_id: draft.session_id,
                    },
                    now_timestamp(),
                    CommandPolicy::for_level(policy_level, DEFAULT_MAX_BATCH_SIZE),
                )
                .with_confirmation(confirmed),
            )
            .map_err(map_service_thread_error)?;
        self.drafts.lock()?.remove(&draft_id);
        self.persist_after_commit()?;
        Ok(CommitView::from(result))
    }

    /// Lists all process-wide pending proposals for the trusted desktop UI.
    pub fn list_drafts(&self) -> ToolResult<Vec<DraftView>> {
        self.drafts.list()
    }

    /// Discards one connection-owned proposal.
    pub fn reject_draft(&self, draft_id: Uuid) -> ToolResult<RejectDraftResult> {
        let mut drafts = self.drafts.lock()?;
        let owned = drafts
            .get(&draft_id)
            .is_some_and(|draft| draft.session_id == self.session_id);
        let removed = owned.then(|| drafts.remove(&draft_id)).flatten();
        if removed.is_none() {
            return Err(not_found("draft", json!(draft_id)));
        }
        Ok(RejectDraftResult {
            draft_id,
            rejected: true,
        })
    }

    /// Discards any pending proposal after a trusted UI decision.
    pub fn reject_draft_from_trusted_ui(&self, draft_id: Uuid) -> ToolResult<RejectDraftResult> {
        let removed = self.drafts.lock()?.remove(&draft_id);
        if removed.is_none() {
            return Err(not_found("draft", json!(draft_id)));
        }
        Ok(RejectDraftResult {
            draft_id,
            rejected: true,
        })
    }

    /// Starts the runtime transport without creating a project Command.
    pub fn transport_play(&self) -> ToolResult<TransportStateView> {
        let transport = self.service.transport();
        transport.play();
        Ok(TransportStateView::from_transport(&transport))
    }

    /// Stops the runtime transport without creating a project Command.
    pub fn transport_stop(&self) -> ToolResult<TransportStateView> {
        let transport = self.service.transport();
        transport.stop();
        Ok(TransportStateView::from_transport(&transport))
    }

    /// Seeks the runtime transport to an absolute project sample.
    pub fn transport_seek(&self, sample: u64) -> ToolResult<TransportStateView> {
        let transport = self.service.transport();
        transport.seek(sample);
        Ok(TransportStateView::from_transport(&transport))
    }

    /// Returns Tool/Command/Project versions and the full capability catalog.
    pub fn get_capabilities(&self) -> ToolResult<Capabilities> {
        let availability: Vec<_> = COMMAND_KINDS
            .iter()
            .copied()
            .map(command_capability)
            .collect();
        let allowed_command_kinds = availability
            .iter()
            .filter_map(|capability| match capability.availability() {
                CommandAvailability::Available | CommandAvailability::ProposeOnly => {
                    Some(capability.kind())
                }
                CommandAvailability::Planned { .. } | CommandAvailability::Disabled { .. } => None,
            })
            .collect();
        Ok(Capabilities {
            tool_api_version: TOOL_API_VERSION.to_owned(),
            command_schema_version: COMMAND_SCHEMA_VERSION,
            project_schema_version: float_persist::SCHEMA_VERSION,
            mcp_protocol_version: MCP_PROTOCOL_VERSION.to_owned(),
            permission_level: self.policy.permission_level(),
            allowed_command_kinds,
            availability,
        })
    }

    /// Returns the full tagged JSON Schema for one published Command kind.
    pub fn get_command_schema(&self, kind: CommandKind) -> ToolResult<CommandSchemaResult> {
        Ok(CommandSchemaResult {
            kind,
            command_schema_version: COMMAND_SCHEMA_VERSION,
            schema: command_schema(kind)?,
        })
    }

    fn actor(&self) -> Actor {
        Actor::AI {
            session_id: self.session_id.clone(),
        }
    }

    fn snapshot(&self) -> ToolResult<float_engine::EngineSnapshot> {
        self.service.snapshot().map_err(map_service_thread_error)
    }

    fn persist_after_commit(&self) -> ToolResult<()> {
        let Some(persistence) = &self.persistence else {
            return Ok(());
        };
        self.service
            .save_project(
                persistence.project_dir.clone(),
                persistence.app_version.clone(),
            )
            .map(|_| ())
            .map_err(|error| {
                ToolError::new(
                    ToolErrorCode::PersistenceFailed,
                    "The command committed, but the project save failed.",
                )
                .with_detail("commit_applied", json!(true))
                .with_detail("reason", json!(error.to_string()))
                .with_hint("Retry after resolving project storage access.")
            })
    }
}

/// Project overview returned as structured data.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectOverview {
    /// Current committed revision.
    pub revision: u64,
    /// Project timeline sample rate.
    pub sample_rate: u32,
    /// Ordered anchored tempo sections.
    pub tempo_segments: Vec<TempoSegment>,
    /// Project meter.
    pub time_signature: TimeSignatureView,
    /// Track summaries with untrusted names isolated as data.
    pub tracks: Vec<TrackSummary>,
    /// Maximum resolved clip end in project samples.
    pub length_samples: u64,
    /// Newest-first mixed User/AI history.
    pub recent_history: Vec<HistoryEntryView>,
}

/// JSON view of a time signature.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TimeSignatureView {
    /// Beats per measure.
    pub numerator: u8,
    /// Beat-note denominator.
    pub denominator: u8,
}

impl From<TimeSignature> for TimeSignatureView {
    fn from(value: TimeSignature) -> Self {
        Self {
            numerator: value.numerator(),
            denominator: value.denominator(),
        }
    }
}

/// One track in a project overview.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TrackSummary {
    /// Stable track identifier.
    pub track_id: TrackId,
    /// Track role.
    pub kind: TrackKind,
    /// Untrusted project-provided track name.
    pub name: String,
    /// Number of clips on the track.
    pub clip_count: usize,
    /// Track gain in decibels.
    pub gain_db: Db,
    /// Normalized stereo pan.
    pub pan: f64,
    /// Mute state.
    pub mute: bool,
    /// Solo state.
    pub solo: bool,
}

/// Detailed structured track state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TrackDetail {
    /// Stable track identifier.
    pub track_id: TrackId,
    /// Track role.
    pub kind: TrackKind,
    /// Untrusted project-provided track name.
    pub name: String,
    /// Track gain in decibels.
    pub gain_db: Db,
    /// Normalized stereo pan.
    pub pan: f64,
    /// Mute state.
    pub mute: bool,
    /// Solo state.
    pub solo: bool,
    /// Ordered clip state.
    pub clips: Vec<ClipDetail>,
}

/// Detailed clip state without explanatory prose.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ClipDetail {
    /// Stable clip identifier.
    pub clip_id: ClipId,
    /// Typed timeline placement.
    pub placement: ClipPlacement,
    /// Typed timeline extent.
    pub extent: ClipExtent,
    /// Typed source content.
    pub content: ClipContent,
    /// Optional edge fades.
    pub fades: ClipFades,
    /// Clip gain in decibels.
    pub gain_db: Db,
}

/// Newest-first history query result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HistoryResult {
    /// Current project revision.
    pub revision: u64,
    /// Requested committed entries.
    pub entries: Vec<HistoryEntryView>,
}

/// One committed history item with structured diff facts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HistoryEntryView {
    /// Monotonic history identifier.
    pub history_entry_id: HistoryEntryId,
    /// User or connection-scoped AI actor.
    pub actor: Actor,
    /// Untrusted project/history label stored only as data.
    pub label: String,
    /// Caller-supplied timestamp.
    pub timestamp: i64,
    /// Compact machine-readable counts.
    pub diff_summary: DiffSummary,
    /// Complete structured diff.
    pub diff: StructuredDiff,
}

/// Compact structured diff counts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiffSummary {
    /// Number of ordered changes.
    pub change_count: usize,
    /// Number of materially affected entities.
    pub affected_entities: usize,
    /// Number of destructive effects.
    pub destructive_effects: usize,
    /// Ordered semantic operations.
    pub operations: Vec<DiffOperation>,
}

/// Result of proposal generation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProposalResult {
    /// Connection-owned opaque draft identifier.
    pub draft_id: Uuid,
    /// Revision used to validate the proposal.
    pub base_revision: u64,
    /// Structured proposed change.
    pub diff: StructuredDiff,
}

/// One process-wide pending proposal visible to the trusted desktop UI.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DraftView {
    /// Opaque proposal identifier.
    pub draft_id: Uuid,
    /// AI session that created the proposal.
    pub session_id: String,
    /// Untrusted proposal label.
    pub label: String,
    /// Revision used to validate the proposal.
    pub base_revision: u64,
    /// Whether native confirmation is required before adoption.
    pub destructive: bool,
    /// Complete proposed structured change.
    pub diff: StructuredDiff,
}

/// Result of a committed execute or adopt operation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CommitView {
    /// New project revision.
    pub revision: u64,
    /// Appended history identifier.
    pub history_entry_id: HistoryEntryId,
    /// Structured committed change.
    pub diff: StructuredDiff,
}

impl From<float_core::CommitResult> for CommitView {
    fn from(value: float_core::CommitResult) -> Self {
        Self {
            revision: value.revision().get(),
            history_entry_id: value.history_entry(),
            diff: value.structured_diff().clone(),
        }
    }
}

/// Result of discarding a draft.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RejectDraftResult {
    /// Discarded draft identifier.
    pub draft_id: Uuid,
    /// Always true for a successful rejection.
    pub rejected: bool,
}

/// Runtime-only transport state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TransportStateView {
    /// Whether timeline advancement is enabled.
    pub playing: bool,
    /// Current absolute project sample.
    pub position_sample: u64,
}

impl TransportStateView {
    fn from_transport(transport: &float_engine::TransportControl) -> Self {
        Self {
            playing: transport.is_playing(),
            position_sample: transport.position(),
        }
    }
}

/// Tool API and command capability negotiation result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Capabilities {
    /// Tool API semantic version.
    pub tool_api_version: String,
    /// Stable command envelope schema version.
    pub command_schema_version: u32,
    /// Project persistence schema version.
    pub project_schema_version: u32,
    /// MCP protocol revision selected by the server.
    pub mcp_protocol_version: String,
    /// Connection policy enforced by Core.
    pub permission_level: PermissionLevel,
    /// Command kinds published to the client.
    pub allowed_command_kinds: Vec<CommandKind>,
    /// Full catalog, including Planned kinds hidden from command schemas.
    pub availability: Vec<CommandCapability>,
}

/// One command kind's JSON Schema document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CommandSchemaResult {
    /// Requested command kind.
    pub kind: CommandKind,
    /// Stable command envelope schema version.
    pub command_schema_version: u32,
    /// Full JSON Schema for the tagged Command envelope.
    pub schema: Value,
}

fn history_views(history: &[HistoryEntry], n: usize) -> Vec<HistoryEntryView> {
    history
        .iter()
        .rev()
        .take(n)
        .map(|entry| {
            let diff = entry.structured_diff();
            HistoryEntryView {
                history_entry_id: entry.id(),
                actor: entry.actor().clone(),
                label: entry.label().to_owned(),
                timestamp: entry.timestamp().get(),
                diff_summary: DiffSummary {
                    change_count: diff.changes().len(),
                    affected_entities: diff.impact().affected_entities(),
                    destructive_effects: diff.impact().destructive_effects(),
                    operations: diff
                        .changes()
                        .iter()
                        .map(|change| change.operation)
                        .collect(),
                },
                diff: diff.clone(),
            }
        })
        .collect()
}

fn project_length_samples(project: &Project) -> u64 {
    project
        .tracks()
        .iter()
        .flat_map(|track| track.clips())
        .map(|clip| {
            let map = project.meta().tempo_map();
            let start = clip.placement.resolve_to_sample(map);
            let length = match clip.extent {
                ClipExtent::Samples { len } => len,
                ClipExtent::Musical { len } => {
                    let start_beat = match clip.placement {
                        ClipPlacement::Musical { start } => start,
                        ClipPlacement::Absolute { start } => map.sample_to_beat(start),
                    };
                    start_beat
                        .checked_add(len.get())
                        .map(|end| map.beat_to_sample(end).get().saturating_sub(start.get()))
                        .unwrap_or(i64::MAX)
                }
            };
            start.get().saturating_add(length).max(0) as u64
        })
        .max()
        .unwrap_or(0)
}

fn batch_is_destructive(batch: &Batch) -> bool {
    batch.commands.iter().any(|command| {
        command_capability(command.kind()).permission_class() == PermissionClass::Destructive
    })
}

fn now_timestamp() -> Timestamp {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    Timestamp::new(i64::try_from(millis).unwrap_or(i64::MAX))
}

fn not_found(target_type: &'static str, target_id: Value) -> ToolError {
    ToolError::new(
        ToolErrorCode::NotFound,
        "The requested target was not found.",
    )
    .with_detail("target_type", json!(target_type))
    .with_detail("target_id", target_id)
    .with_hint("Refresh project state and retry with an existing identifier.")
}

fn map_service_thread_error(error: EngineServiceThreadError) -> ToolError {
    match error {
        EngineServiceThreadError::Service(error) => map_service_error(error),
        EngineServiceThreadError::RtAlreadyDetached
        | EngineServiceThreadError::Disconnected
        | EngineServiceThreadError::Panicked => ToolError::new(
            ToolErrorCode::Internal,
            "The Float DAW Service thread is unavailable.",
        )
        .with_detail("reason", json!(error.to_string())),
    }
}

fn map_service_error(error: EngineServiceError) -> ToolError {
    match error {
        EngineServiceError::Command(error) => map_command_error(error),
        EngineServiceError::Graph(GraphCompileError::MissingMedia(media)) => ToolError::new(
            ToolErrorCode::CompileFailed,
            "The proposed project references media that is not loaded for playback.",
        )
        .with_detail("media_id", json!(media))
        .with_hint("Use an existing loaded media asset or repair the project proxy."),
        EngineServiceError::Graph(error) => ToolError::new(
            ToolErrorCode::CompileFailed,
            "The proposed project could not produce a Phase 0 playback graph.",
        )
        .with_detail("reason", json!(error.to_string())),
        EngineServiceError::Save(error) => ToolError::new(
            ToolErrorCode::PersistenceFailed,
            "The project could not be saved.",
        )
        .with_detail("reason", json!(error.to_string())),
        error => ToolError::new(
            ToolErrorCode::Internal,
            "The Float DAW Service could not complete the operation.",
        )
        .with_detail("reason", json!(error.to_string())),
    }
}

fn map_command_error(error: CommandError) -> ToolError {
    match error {
        CommandError::NotAvailable {
            kind,
            planned_phase,
        } => ToolError::not_available(kind, planned_phase),
        CommandError::TrackNotFound(id) => not_found("track", json!(id)),
        CommandError::ClipNotFound(id) => not_found("clip", json!(id)),
        CommandError::MediaNotFound(id) => not_found("media", json!(id)),
        CommandError::StaleDraft { base, current } => ToolError::new(
            ToolErrorCode::StaleDraft,
            "The draft was based on an older project revision.",
        )
        .with_detail("base_revision", json!(base))
        .with_detail("current_revision", json!(current))
        .with_hint("Generate a new proposal against the current project revision."),
        CommandError::ReadOnly | CommandError::ExecuteNotAllowed => ToolError::new(
            ToolErrorCode::PermissionDenied,
            "The connection policy does not allow direct execution.",
        )
        .with_hint("Use propose_commands, or restart with ExecuteSafe permission."),
        CommandError::DestructiveNotAllowed => ToolError::new(
            ToolErrorCode::PermissionDenied,
            "The connection policy does not allow destructive execution.",
        )
        .with_hint("Use propose_commands and wait for a trusted UI confirmation flow."),
        CommandError::ConfirmationRequired { kind } => {
            let mut result = ToolError::new(
                ToolErrorCode::ConfirmationRequired,
                "The operation requires trusted UI confirmation.",
            )
            .with_hint("Use the future Float DAW UI confirmation flow.");
            if let Some(kind) = kind {
                result = result.with_detail("command_kind", json!(kind));
            }
            result
        }
        CommandError::ProposeOnly { kind } => ToolError::new(
            ToolErrorCode::PermissionDenied,
            "This command kind may only be proposed.",
        )
        .with_detail("command_kind", json!(kind))
        .with_hint("Submit the batch with propose_commands."),
        error => ToolError::new(
            ToolErrorCode::Validation,
            "The command batch failed validation.",
        )
        .with_detail("reason", json!(error.to_string()))
        .with_hint("Inspect identifiers and the command schema, then correct the batch."),
    }
}
