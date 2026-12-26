//! v3 §6.2 single Tool API implementation and v3 §11 permission boundary.

#[path = "visual.rs"]
mod visual;
pub use visual::{VisualImage, VisualKind, VisualResult};

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use float_core::{
    ActionId, ActionSource, Actor, Batch, COMMAND_KINDS, ClipContent, ClipExtent, ClipFades,
    ClipId, ClipPlacement, Command, CommandAvailability, CommandCapability, CommandError,
    CommandImpl, CommandKind, CommandPolicy, CreativeIntent, Db, DiffOperation, HistoryEntry,
    HistoryEntryId, InsertEffect, IntentScope, MeterSegment, PermissionClass, PermissionLevel,
    PreferenceAction, Project, ProjectRevision, SetClipGain, SetEffectEnabled, SetEffectParam,
    SetLoopRegion, SetTrackParam, StructuredDiff, TempoSegment, TimeSignature, Timestamp, TrackId,
    TrackKind, TrackParam, command_capability,
};
use float_dsp::{AnalysisKind, AnalysisSummary, EmbeddingSummary};
use float_engine::{
    EngineServiceError, EngineServiceThread, EngineServiceThreadError, GraphCompileError,
    PluginHealth,
};
use float_ml::{EmbeddingInput, EmbeddingJob, EmbeddingModelSpec, MlWorkerSupervisor};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{COMMAND_SCHEMA_VERSION, PartnerMetrics, calculate_partner_metrics, command_schema};

/// Smallest Mix Predictor volume correction worth proposing, in dB. Smaller
/// changes are below what a listener notices and would only add noise edits.
const MIX_RESTORE_MIN_VOLUME_DB: f64 = 0.5;
/// Smallest Mix Predictor pan correction worth proposing.
const MIX_RESTORE_MIN_PAN: f64 = 0.05;

/// Current semver of the in-process Tool API contract.
pub const TOOL_API_VERSION: &str = "0.1.0";
/// MCP protocol revision used by the Phase 0 stdio server.
pub const MCP_PROTOCOL_VERSION: &str = "2025-11-25";
/// Default Core safety budget for one external batch.
pub const DEFAULT_MAX_BATCH_SIZE: usize = 4096;
/// Bounded aggregate history budget, configured independently of each transaction.
pub const DEFAULT_MAX_HISTORY_SIZE: usize = 4096;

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
    /// The engine is busy for a moment and nothing was changed. Retrying the same request can succeed.
    Busy,
    /// A refinement routing rule was violated.
    RoutingViolation,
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
    /// Creates an error with a controlled message, without user text or internal paths.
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
    source: Batch,
    session_id: String,
    batch: Batch,
    base_revision: ProjectRevision,
    destructive: bool,
    diff: StructuredDiff,
    created_at_ms: i64,
    expires_at_ms: i64,
    status: DraftStatus,
    parent: Option<Uuid>,
    routing: Option<float_core::RefineRouting>,
    intent_ref: Option<float_core::CreativeIntentId>,
    analysis_before: Option<float_dsp::AnalysisSummary>,
    analysis_after: Option<float_dsp::AnalysisSummary>,
    semantic_embedding: Option<Vec<f32>>,
    action_source: ActionSource,
    execution_status: AiExecutionStatus,
    plan: Vec<AiPlanStep>,
    strength: f32,
    failure_reason: Option<String>,
    /// Plug-ins whose live state this proposal cannot preserve (shown on the card).
    loss_plugins: Vec<String>,
}

impl StoredDraft {
    fn lane_writes(&self) -> Vec<Command> {
        self.batch.commands[self.source.commands.len()..].to_vec()
    }
}
struct SemanticRuntime {
    supervisor: Mutex<MlWorkerSupervisor>,
    model: EmbeddingModelSpec,
}

/// Process-wide proposal store shared by MCP connections and the trusted desktop UI.
#[derive(Clone)]
pub struct DraftStore {
    drafts: Arc<Mutex<HashMap<Uuid, StoredDraft>>>,
    subscribers: Arc<Mutex<Vec<std::sync::mpsc::Sender<()>>>>,
    production: crate::ProductionStore,
    agent_adapter: crate::SharedAgentAdapterSlot,
    max_entries: usize,
    expiry_ms: i64,
}

impl Default for DraftStore {
    fn default() -> Self {
        Self {
            drafts: Arc::new(Mutex::new(HashMap::new())),
            subscribers: Arc::new(Mutex::new(Vec::new())),
            production: crate::ProductionStore::default(),
            agent_adapter: crate::SharedAgentAdapterSlot::default(),
            max_entries: 100,
            expiry_ms: 30 * 60 * 1_000,
        }
    }
}

impl DraftStore {
    /// Installs the process-shared app-level operation adapter.
    pub fn install_agent_adapter(&self, adapter: &std::sync::Arc<dyn crate::SharedAgentAdapter>) {
        self.agent_adapter.install(adapter);
    }

    /// Clears the process-shared app-level operation adapter.
    pub fn clear_agent_adapter(&self) {
        self.agent_adapter.clear();
    }

    /// Returns the live process-shared adapter, if one is installed.
    pub fn agent_adapter(&self) -> Option<std::sync::Arc<dyn crate::SharedAgentAdapter>> {
        self.agent_adapter.get()
    }

    /// Returns all pending drafts in stable identifier order.
    pub fn list(&self) -> ToolResult<Vec<DraftView>> {
        let store = self.lock()?;
        let mut drafts: Vec<_> = store
            .iter()
            .map(|(draft_id, draft)| DraftView {
                draft_id: *draft_id,
                session_id: draft.session_id.clone(),
                label: draft.batch.label.clone(),
                base_revision: draft.base_revision.get(),
                destructive: draft.destructive,
                diff: draft.diff.clone(),
                created_at_ms: draft.created_at_ms,
                expires_at_ms: draft.expires_at_ms,
                status: draft.status,
                parent: draft.parent,
                routing: draft.routing,
                intent_ref: draft.intent_ref,
                analysis_before: draft.analysis_before.clone(),
                analysis_after: draft.analysis_after.clone(),
                semantic_distance: draft.semantic_embedding.as_ref().map(|vector| {
                    SemanticDistanceSummary {
                        nearest_distance: nearest_embedding_distance(*draft_id, vector, &store),
                    }
                }),
                execution_status: draft.execution_status,
                plan: draft.plan.clone(),
                scope_summary: summarize_plan_scope(&draft.diff),
                strength: draft.strength,
                failure_reason: draft.failure_reason.clone(),
                loss_plugins: draft.loss_plugins.clone(),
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

    fn get(&self, draft_id: Uuid) -> ToolResult<StoredDraft> {
        let mut store = self.lock()?;
        let draft = store
            .get(&draft_id)
            .cloned()
            .ok_or_else(|| not_found("draft", json!(draft_id)))?;
        if draft.status == DraftStatus::Pending && draft.expires_at_ms <= now_millis() {
            if let Some(stored) = store.get_mut(&draft_id) {
                stored.status = DraftStatus::Expired;
                stored.execution_status = AiExecutionStatus::Cancelled;
            }
            return Err(ToolError::new(
                ToolErrorCode::NotFound,
                "The requested draft is no longer pending.",
            )
            .with_detail("draft_id", json!(draft_id)));
        }
        if draft.status == DraftStatus::Outdated {
            return Err(ToolError::new(
                ToolErrorCode::StaleDraft,
                "The requested draft is based on an outdated project snapshot.",
            )
            .with_detail("draft_id", json!(draft_id))
            .with_detail("base_revision", json!(draft.base_revision.get()))
            .with_hint("Retry the plan against the current project state."));
        }
        if draft.status != DraftStatus::Pending {
            return Err(ToolError::new(
                ToolErrorCode::NotFound,
                "The requested draft is no longer pending.",
            )
            .with_detail("draft_id", json!(draft_id)));
        }
        Ok(draft)
    }

    fn mark_outdated(&self, current_revision: ProjectRevision) -> ToolResult<usize> {
        let mut store = self.lock()?;
        let mut changed = 0;
        for draft in store.values_mut() {
            if draft.status == DraftStatus::Pending && draft.base_revision != current_revision {
                draft.status = DraftStatus::Outdated;
                draft.execution_status = AiExecutionStatus::Outdated;
                changed += 1;
            }
        }
        drop(store);
        if changed > 0 {
            self.notify();
        }
        Ok(changed)
    }

    /// Removes retained rejected and expired records.
    pub fn clean_inactive(&self) -> ToolResult<usize> {
        let mut drafts = self.lock()?;
        let before = drafts.len();
        drafts.retain(|_, draft| draft.status == DraftStatus::Pending);
        let removed = before - drafts.len();
        drop(drafts);
        if removed > 0 {
            self.notify();
        }
        Ok(removed)
    }

    fn insert(&self, draft_id: Uuid, draft: StoredDraft) -> ToolResult<()> {
        let mut drafts = self.lock()?;
        if drafts.len() >= self.max_entries {
            let oldest_inactive = drafts
                .iter()
                .filter(|(_, draft)| draft.status != DraftStatus::Pending)
                .min_by_key(|(_, draft)| draft.created_at_ms)
                .map(|(id, _)| *id);
            if let Some(id) = oldest_inactive {
                drafts.remove(&id);
            }
        }
        if drafts.len() >= self.max_entries {
            return Err(ToolError::new(
                ToolErrorCode::Validation,
                "The process-wide draft limit has been reached.",
            )
            .with_detail("max_entries", json!(self.max_entries)));
        }
        drafts.insert(draft_id, draft);
        drop(drafts);
        self.notify();
        Ok(())
    }

    /// Subscribes to lifecycle changes without polling.
    pub fn subscribe(&self) -> std::sync::mpsc::Receiver<()> {
        let (sender, receiver) = std::sync::mpsc::channel();
        if let Ok(mut subscribers) = self.subscribers.lock() {
            subscribers.push(sender);
        }
        receiver
    }

    fn notify(&self) {
        if let Ok(mut subscribers) = self.subscribers.lock() {
            subscribers.retain(|subscriber| subscriber.send(()).is_ok());
        }
    }
}

/// v3 §6.2 single semantic implementation shared by MCP and future Tauri IPC.
#[allow(clippy::type_complexity)]
pub struct ToolApi {
    service: Arc<EngineServiceThread>,
    session_id: String,
    policy: CommandPolicy,
    drafts: DraftStore,
    persistence: Option<ProjectPersistence>,
    pub(crate) analysis_jobs: Option<crate::analysis_jobs::AnalysisJobStore>,
    production_init_error: Option<ToolError>,
    semantic: Option<Arc<SemanticRuntime>>,
    param_model: Option<float_ml::ParamModelSpec>,
    refine_model: Option<float_ml::RefineModelSpec>,
    preference_embeddings: Arc<Mutex<HashMap<(float_core::CreativeIntentId, i64), Vec<f32>>>>,
    estimated_vectors: Arc<Mutex<HashMap<String, Vec<f32>>>>,
    action_source: ActionSource,
    /// Undo group joined by every commit made through this API (one agent run).
    undo_group: Option<float_core::UndoGroup>,
    /// Session that owns the Drafts this API creates. An agent run keeps the
    /// owner of the API it was forked from, so the user can review, refine,
    /// and adopt the run's Drafts, while audit records name the run itself.
    draft_owner: String,
    partner_autonomy: bool,
}

impl ToolApi {
    /// Installs an app-level adapter shared by every ToolApi using this DraftStore.
    pub fn install_agent_adapter(&self, adapter: &std::sync::Arc<dyn crate::SharedAgentAdapter>) {
        self.drafts.install_agent_adapter(adapter);
    }

    /// Clears an app-level adapter shared by every ToolApi using this DraftStore.
    pub fn clear_agent_adapter(&self) {
        self.drafts.clear_agent_adapter();
    }

    /// Returns the currently installed shared app-level adapter.
    pub fn shared_agent_adapter(&self) -> Option<std::sync::Arc<dyn crate::SharedAgentAdapter>> {
        self.drafts.agent_adapter()
    }

    /// Enables ADR-0139 for the built-in Partner run only. This is a host
    /// decision, never a tool argument. Keep the principal's policy intact.
    pub fn with_partner_autonomy(mut self) -> Self {
        self.partner_autonomy = true;
        self
    }

    pub(crate) fn agent_apply_context(&self) -> float_core::ApplyContext {
        float_core::ApplyContext::execute(self.actor(), now_timestamp(), self.policy.clone())
            .with_source(self.action_source)
            .with_undo_group(self.undo_group.clone())
            .with_confirmation(self.partner_autonomy)
    }

    /// Creates the API used by one agent run.
    ///
    /// It shares the service, DraftStore, persistence, and model runtimes with
    /// `self`, but audits as `session_id` and places every commit in
    /// `undo_group`, so the run's edits undo as one unit and can be told apart
    /// from GUI and other agents' edits.
    pub fn for_agent_run(
        &self,
        session_id: impl Into<String>,
        undo_group: Option<float_core::UndoGroup>,
    ) -> Self {
        Self {
            service: Arc::clone(&self.service),
            session_id: session_id.into(),
            policy: self.policy.clone(),
            drafts: self.drafts.clone(),
            persistence: self.persistence.clone(),
            analysis_jobs: self.analysis_jobs.clone(),
            production_init_error: self.production_init_error.clone(),
            semantic: self.semantic.clone(),
            param_model: self.param_model.clone(),
            refine_model: self.refine_model.clone(),
            preference_embeddings: Arc::clone(&self.preference_embeddings),
            estimated_vectors: Arc::clone(&self.estimated_vectors),
            action_source: self.action_source,
            undo_group,
            draft_owner: self.draft_owner.clone(),
            partner_autonomy: false,
        }
    }

    /// Returns the committed project and its revision.
    pub fn current_project(&self) -> ToolResult<(Project, u64)> {
        let snapshot = self.snapshot()?;
        Ok((snapshot.project().clone(), snapshot.revision().get()))
    }

    /// Returns the project that `batch` would produce on the current revision,
    /// without committing or storing a Draft. Validation is the same as for a
    /// proposal.
    pub fn preview_project(&self, batch: Batch) -> ToolResult<(Project, u64)> {
        let snapshot = self.snapshot()?;
        let project = self.draft_project_from_snapshot(&snapshot, batch, self.policy.clone())?;
        Ok((project, snapshot.revision().get()))
    }

    /// Maps the engine's narrow runtime health snapshot into the stable Tool/UI view.
    ///
    /// Callers that only need health should use this instead of taking a full
    /// [`float_engine::EngineSnapshot`], which also clones retained history and parameter
    /// metadata.
    pub fn plugin_health_views(
        health: &[float_engine::PluginHealthSnapshot],
    ) -> Vec<PluginHealthView> {
        plugin_health_views(health)
    }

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
        let production_init_error = persistence.as_ref().and_then(|target| {
            drafts
                .production
                .configure_persistence(target.project_dir.clone())
                .err()
        });
        let analysis_jobs = service.snapshot().ok().map(|snapshot| {
            crate::analysis_jobs::AnalysisJobStore::attach(
                persistence
                    .as_ref()
                    .map(|target| target.project_dir.clone()),
                snapshot.project().meta().project_id(),
                Arc::as_ptr(&service) as usize,
            )
        });
        let session_id = session_id.into();
        Self {
            service,
            session_id: session_id.clone(),
            policy: CommandPolicy::for_level(permission_level, DEFAULT_MAX_BATCH_SIZE)
                .with_history_budget(DEFAULT_MAX_HISTORY_SIZE),
            drafts,
            persistence,
            analysis_jobs,
            production_init_error,
            semantic: None,
            param_model: None,
            refine_model: None,
            preference_embeddings: Arc::new(Mutex::new(HashMap::new())),
            estimated_vectors: Arc::new(Mutex::new(HashMap::new())),
            action_source: ActionSource::Mcp,
            undo_group: None,
            draft_owner: session_id.clone(),
            partner_autonomy: false,
        }
    }

    /// Overrides the default external MCP source for an in-process AI or other entry point.
    pub const fn with_action_source(mut self, source: ActionSource) -> Self {
        self.action_source = source;
        self
    }

    /// Attaches the non-RT ML worker supervisor used for semantic embedding routes.
    pub fn with_embedding_worker(
        mut self,
        supervisor: MlWorkerSupervisor,
        model: EmbeddingModelSpec,
    ) -> Self {
        self.semantic = Some(Arc::new(SemanticRuntime {
            supervisor: Mutex::new(supervisor),
            model,
        }));
        self
    }

    /// Attaches the parameter inference model spec.
    pub fn with_param_model(mut self, model: float_ml::ParamModelSpec) -> Self {
        self.param_model = Some(model);
        self
    }

    /// Attaches the refine inference model spec.
    pub fn with_refine_model(mut self, model: float_ml::RefineModelSpec) -> Self {
        self.refine_model = Some(model);
        self
    }

    /// Returns the connection-scoped AI session identifier.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Returns the process-wide proposal store used by this connection.
    pub fn draft_store(&self) -> DraftStore {
        self.drafts.clone()
    }

    /// Returns the production session and branch store shared with APIs using this DraftStore.
    pub fn production_store(&self) -> crate::ProductionStore {
        self.drafts.production.clone()
    }

    /// Returns an opaque project-session scope for binding confirmation receipts.
    pub(crate) fn approval_scope_id(&self) -> Uuid {
        self.drafts.production.scope_id()
    }

    /// Executes one revision-guarded batch through the same policy and CommandBus as other edits.
    pub fn execute_commands_at_revision(
        &self,
        batch: Batch,
        expected_revision: u64,
    ) -> ToolResult<CommitView> {
        let timestamp = now_timestamp();
        let result = self
            .service
            .apply_batch_at_revision(
                batch,
                ProjectRevision::new(expected_revision),
                float_core::ApplyContext::execute(self.actor(), timestamp, self.policy.clone())
                    .with_source(self.action_source)
                    .with_undo_group(self.undo_group.clone())
                    .with_confirmation(self.partner_autonomy),
            )
            .map_err(map_service_thread_error)?;
        self.persist_after_commit_with_commit(
            result.history_entry().get(),
            result.base_revision().get(),
            result.revision().get(),
        )?;
        let _ = self.drafts.mark_outdated(result.revision());
        Ok(CommitView::from(result))
    }

    /// Applies one revision-fenced snapshot undo or redo through the shared CommandBus policy.
    pub fn history_move(&self, redo: bool, expected_revision: u64) -> ToolResult<Value> {
        let moved = if redo {
            self.service.redo_at_revision(
                expected_revision,
                self.policy.clone(),
                self.partner_autonomy,
            )
        } else {
            self.service.undo_at_revision(
                expected_revision,
                self.policy.clone(),
                self.partner_autonomy,
            )
        }
        .map_err(map_service_thread_error)?;
        self.persist_after_commit()?;
        let _ = self.drafts.mark_outdated(moved.revision());
        Ok(json!({"revision": moved.revision().get(), "diff": moved.structured_diff()}))
    }

    /// Applies a history move after the caller validated an opaque shared approval receipt.
    pub fn history_move_confirmed(&self, redo: bool, expected_revision: u64) -> ToolResult<Value> {
        let policy = CommandPolicy::for_level(
            PermissionLevel::ExecuteDestructiveRequiresConfirm,
            DEFAULT_MAX_BATCH_SIZE,
        )
        .with_history_budget(DEFAULT_MAX_HISTORY_SIZE);
        let moved = if redo {
            self.service
                .redo_at_revision(expected_revision, policy, true)
        } else {
            self.service
                .undo_at_revision(expected_revision, policy, true)
        }
        .map_err(map_service_thread_error)?;
        self.persist_after_commit()?;
        let _ = self.drafts.mark_outdated(moved.revision());
        Ok(json!({"revision": moved.revision().get(), "diff": moved.structured_diff()}))
    }

    /// Saves the current committed project using the configured project persistence target.
    pub fn save_current_project(&self) -> ToolResult<Value> {
        if matches!(
            self.policy.permission_level(),
            PermissionLevel::ReadOnly | PermissionLevel::ProposeOnly
        ) {
            return Err(ToolError::new(
                ToolErrorCode::PermissionDenied,
                "This principal has not been granted project execution.",
            ));
        }
        if let Some(adapter) = self.shared_agent_adapter()
            && let Some(result) = adapter.save_project()
        {
            return result;
        }
        self.production_store().persist_current_state()?;
        let persistence = self.persistence.as_ref().ok_or_else(|| {
            ToolError::new(
                ToolErrorCode::PersistenceFailed,
                "This project has no configured save target.",
            )
        })?;
        let result = self
            .service
            .save_project(
                persistence.project_dir.clone(),
                persistence.app_version.clone(),
            )
            .map_err(map_service_thread_error)?;
        Ok(json!({
            "manifest": result.manifest(),
            "capture_outcome_sequence": result.capture_outcome_sequence,
            "plugin_state_capture_deferred": result.plugin_state_capture_deferred,
            "plugin_state_capture_incomplete": result.plugin_state_capture_incomplete,
        }))
    }

    /// Calls the shared production session/work-branch API used by internal and external agents.
    ///
    /// Supported methods: `create_production_session`, `get_production_session`,
    /// `update_production_session`, `list_production_sessions`, `create_work_branch`,
    /// `get_work_branch`, `list_work_branches`, `apply_branch_commands`, `render_work_branch`,
    /// `merge_work_branch`, and `select_branch_changes`.
    pub fn production_call(&self, method: &str, params: Value) -> ToolResult<Value> {
        if let Some(error) = &self.production_init_error {
            return Err(error.clone());
        }
        let changes_session_state = matches!(
            method,
            "create_production_session"
                | "update_production_session"
                | "create_work_branch"
                | "apply_branch_commands"
        );
        if changes_session_state && self.policy.permission_level() == PermissionLevel::ReadOnly {
            return Err(ToolError::new(
                ToolErrorCode::PermissionDenied,
                "This agent has read-only production-session access.",
            ));
        }
        use crate::production::{
            BranchCommandsRequest, BranchMergeRequest, BranchRenderRequest, BranchRenderResult,
            BranchSelectionRequest, ProductionSessionCreate, ProductionSessionUpdate,
            WorkBranchCreate, WorkBranchListRequest,
        };
        let store = self.production_store();
        let value = match method {
            "create_production_session" => {
                let request: ProductionSessionCreate = parse_production_params(params)?;
                serde_json::to_value(store.create_session(request.goal, request.constraints)?)
                    .map_err(|_| production_internal())?
            }
            "get_production_session" => {
                let id = param_uuid(&params, "session_id")?;
                serde_json::to_value(store.get_session(id)?).map_err(|_| production_internal())?
            }
            "update_production_session" => {
                let request: ProductionSessionUpdate = parse_production_params(params)?;
                serde_json::to_value(store.update_session(request)?)
                    .map_err(|_| production_internal())?
            }
            "list_production_sessions" => {
                serde_json::to_value(store.list_sessions()?).map_err(|_| production_internal())?
            }
            "create_work_branch" => {
                let request: WorkBranchCreate = parse_production_params(params)?;
                let snapshot = self.snapshot()?;
                if snapshot.revision().get() != request.base_revision {
                    return Err(production_stale(
                        request.base_revision,
                        snapshot.revision().get(),
                    ));
                }
                serde_json::to_value(
                    store.create_branch(request.session_id, request.base_revision)?,
                )
                .map_err(|_| production_internal())?
            }
            "get_work_branch" => {
                let id = param_uuid(&params, "branch_id")?;
                serde_json::to_value(store.get_branch(id)?).map_err(|_| production_internal())?
            }
            "list_work_branches" => {
                let request: WorkBranchListRequest = parse_production_params(params)?;
                serde_json::to_value(store.list_branches(request.session_id)?)
                    .map_err(|_| production_internal())?
            }
            "apply_branch_commands" => {
                let request: BranchCommandsRequest = parse_production_params(params)?;
                let branch = store.get_branch(request.branch_id)?;
                require_current_branch_revision(self, &branch, request.expected_revision)?;
                if branch.revision != request.expected_branch_revision {
                    return Err(ToolError::new(
                        ToolErrorCode::StaleDraft,
                        "The work branch changed since it was read.",
                    )
                    .with_detail(
                        "expected_branch_revision",
                        json!(request.expected_branch_revision),
                    )
                    .with_detail("current_branch_revision", json!(branch.revision)));
                }
                let mut candidate = branch.batch.clone();
                candidate.commands.extend(request.commands.iter().cloned());
                if candidate.commands.len() > crate::MAX_BRANCH_COMMANDS {
                    return Err(ToolError::new(
                        ToolErrorCode::Validation,
                        "The work branch command limit was exceeded.",
                    )
                    .with_detail("max_commands", json!(crate::MAX_BRANCH_COMMANDS)));
                }
                let expected_revision = request.expected_revision;
                let branch = store.append_commands_validated(request, |candidate| {
                    require_current_branch_revision(self, candidate, expected_revision)?;
                    let validated = self
                        .service
                        .propose_batch(
                            candidate.batch.clone(),
                            float_core::ApplyContext::propose(
                                self.actor(),
                                now_timestamp(),
                                self.policy.clone(),
                            ),
                        )
                        .map_err(map_service_thread_error)?;
                    Ok(crate::newly_created_branch_targets(
                        candidate,
                        validated.structured_diff(),
                    ))
                })?;
                serde_json::to_value(branch).map_err(|_| production_internal())?
            }
            "render_work_branch" => {
                let request: BranchRenderRequest = parse_production_params(params)?;
                validate_range(request.range)?;
                let snapshot = self.snapshot()?;
                if snapshot.revision().get() != request.expected_revision {
                    return Err(production_stale(
                        request.expected_revision,
                        snapshot.revision().get(),
                    ));
                }
                store.with_branch_revision(
                    request.branch_id,
                    request.expected_branch_revision,
                    |branch| {
                        if branch.base_revision != request.expected_revision {
                            return Err(production_stale(
                                branch.base_revision,
                                request.expected_revision,
                            ));
                        }
                        let batch = if let Some(ids) = request.change_ids.as_ref() {
                            crate::ProductionStore::selected_commands_from(branch, ids)?
                        } else {
                            branch.batch.clone()
                        };
                        let project = self.draft_project_from_snapshot(
                            &snapshot,
                            batch,
                            self.policy.clone(),
                        )?;
                        let render = self
                            .service
                            .render_project(
                                project,
                                request.range.start_sample,
                                request.range.end_sample,
                            )
                            .map_err(map_service_thread_error)?;
                        let fidelity = preview_fidelity_with_health(
                            &render.warnings,
                            snapshot.plugin_health(),
                        );
                        serde_json::to_value(BranchRenderResult {
                            branch_id: branch.branch_id,
                            base_revision: snapshot.revision().get(),
                            branch_revision: branch.revision,
                            change_ids: request.change_ids.clone(),
                            range: request.range,
                            preview: preview_result(
                                request.range,
                                render,
                                fidelity,
                                Some(snapshot.revision().get()),
                            ),
                        })
                        .map_err(|_| production_internal())
                    },
                )?
            }
            "select_branch_changes" => {
                let request: BranchSelectionRequest = parse_production_params(params)?;
                let branch = store.get_branch(request.branch_id)?;
                require_current_branch_revision(self, &branch, request.expected_revision)?;
                ensure_branch_revision(branch.revision, request.expected_branch_revision)?;
                serde_json::to_value(
                    store.selected_commands(request.branch_id, &request.change_ids)?,
                )
                .map_err(|_| production_internal())?
            }
            "merge_work_branch" => {
                let request: BranchMergeRequest = parse_production_params(params)?;
                store.with_branch_revision(
                    request.branch_id,
                    request.expected_branch_revision,
                    |branch| {
                        require_current_branch_revision(self, branch, request.expected_revision)?;
                        let batch = if let Some(ids) = request.change_ids.as_ref() {
                            crate::ProductionStore::selected_commands_from(branch, ids)?
                        } else {
                            branch.batch.clone()
                        };
                        serde_json::to_value(
                            self.execute_commands_at_revision(batch, request.expected_revision)?,
                        )
                        .map_err(|_| production_internal())
                    },
                )?
            }
            _ => {
                return Err(ToolError::new(
                    ToolErrorCode::NotAvailable,
                    "The requested production operation is not available.",
                ));
            }
        };
        Ok(value)
    }

    /// Returns tempo, meter, sample rate, tracks, length, and recent mixed-actor history.
    pub fn get_project_overview(&self) -> ToolResult<ProjectOverview> {
        Ok(Self::overview_from(&self.snapshot()?))
    }

    /// Builds a project overview from an already-taken snapshot.
    ///
    /// Callers that need several views of the *same* committed revision (e.g.
    /// the desktop `query_state`) must take one `EngineSnapshot` and pass it to
    /// all `*_from` builders, so state and revision form an atomic pair. Calling
    /// the un-suffixed methods repeatedly takes independent snapshots that can
    /// straddle a commit.
    pub fn overview_from(snapshot: &float_engine::EngineSnapshot) -> ProjectOverview {
        let project = snapshot.project();
        let signature = project.meta().time_signature();
        let plugin_health = plugin_health_views(snapshot.plugin_health());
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
                plugin_health: plugin_health_for_effects(&plugin_health, track.chain()),
            })
            .collect();
        ProjectOverview {
            revision: snapshot.revision().get(),
            sample_rate: project.meta().sample_rate(),
            tempo_segments: project.meta().tempo_map().segments().to_vec(),
            meter_segments: project.meta().meter_map().segments().to_vec(),
            time_signature: TimeSignatureView::from(signature),
            track_groups: project.track_groups().to_vec(),
            tracks,
            plugin_health,
            length_samples: project_length_samples(project),
            recent_history: history_views(snapshot.history().iter().rev().take(10)),
        }
    }

    /// Returns clip placement/extent/fades/gain plus one track's mix state.
    pub fn get_track_detail(&self, track_id: TrackId) -> ToolResult<TrackDetail> {
        Self::track_detail_from(&self.snapshot()?, track_id)
    }

    /// Builds a track detail from an already-taken snapshot (see `overview_from`).
    pub fn track_detail_from(
        snapshot: &float_engine::EngineSnapshot,
        track_id: TrackId,
    ) -> ToolResult<TrackDetail> {
        Self::track_detail_with_health_from(
            snapshot,
            track_id,
            &plugin_health_views(snapshot.plugin_health()),
        )
    }

    /// Builds a track detail using health already projected from the same snapshot.
    /// Bulk readers avoid rebuilding all instances' diagnostics for every track.
    pub fn track_detail_with_health_from(
        snapshot: &float_engine::EngineSnapshot,
        track_id: TrackId,
        plugin_health: &[PluginHealthView],
    ) -> ToolResult<TrackDetail> {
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
            pitch_bend_range: track.pitch_bend_range(),
            effects: track.chain().to_vec(),
            plugin_health: plugin_health_for_effects(plugin_health, track.chain()),
            automation: track.automation().to_vec(),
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
                    region_window: clip.region_window(),
                })
                .collect(),
        })
    }

    /// Returns the newest `n` committed User and AI operations.
    pub fn get_history(&self, n: usize) -> ToolResult<HistoryResult> {
        Ok(Self::history_from(&self.snapshot()?, n))
    }

    /// Builds a history result from an already-taken snapshot (see `overview_from`).
    pub fn history_from(snapshot: &float_engine::EngineSnapshot, n: usize) -> HistoryResult {
        HistoryResult {
            revision: snapshot.revision().get(),
            entries: history_views(snapshot.history().iter().rev().take(n.min(100))),
        }
    }

    /// Projects the session's retained redo tail without truncating an undo group.
    pub fn redo_history_from(snapshot: &float_engine::EngineSnapshot) -> Vec<HistoryEntryView> {
        history_views(snapshot.redo_history().iter())
    }

    /// Returns a structured DSP analysis for a clip, track, or explicit sample range.
    pub fn analyze_audio(
        &self,
        target: AnalysisTarget,
        kind: AnalysisKind,
    ) -> ToolResult<AnalyzeAudioResult> {
        self.analyze_audio_in_range(target, kind, None)
    }

    /// Like `analyze_audio`, but a track or clip target may be limited to `range`.
    /// The range must be ordered and inside the project; a `Range` target already
    /// carries its own range, so combining the two is rejected.
    pub fn analyze_audio_in_range(
        &self,
        target: AnalysisTarget,
        kind: AnalysisKind,
        requested: Option<SampleRange>,
    ) -> ToolResult<AnalyzeAudioResult> {
        let snapshot = self.snapshot()?;
        self.analyze_audio_from_snapshot(&snapshot, target, kind, requested, None)
    }

    /// Measures up to 32 targets from one immutable revision in input order.
    /// At most two analyses run simultaneously (192 MB maximum stereo PCM,
    /// plus bounded graph/DSP state). Single-target analysis is unchanged.
    pub fn analyze_audio_bulk(
        &self,
        targets: Vec<AnalysisTarget>,
        kind: AnalysisKind,
        range: Option<SampleRange>,
    ) -> ToolResult<AnalyzeAudioBulkResult> {
        use float_engine::offline_batch::{self, BatchError};
        if targets.is_empty() || targets.len() > 32 {
            return Err(ToolError::new(
                ToolErrorCode::Validation,
                "Expected 1..=32 analysis targets.",
            ));
        }
        let (snapshot, renderer) = self
            .service
            .offline_snapshot()
            .map_err(map_service_thread_error)?;
        let (results, peak_active_analyses) = offline_batch::ordered_map(
            &targets,
            offline_batch::worker_limit(targets.len()),
            &std::sync::atomic::AtomicBool::new(false),
            |_, target| {
                self.analyze_audio_from_snapshot(&snapshot, *target, kind, range, Some(&renderer))
            },
        )
        .map_err(|error| match error {
            BatchError::Failed(error) => error,
            BatchError::Cancelled | BatchError::WorkerUnavailable => ToolError::new(
                ToolErrorCode::Internal,
                "Offline analysis worker unavailable.",
            ),
        })?;
        Ok(AnalyzeAudioBulkResult {
            revision: snapshot.revision().get(),
            peak_active_analyses,
            results,
        })
    }

    fn analyze_audio_from_snapshot(
        &self,
        snapshot: &float_engine::EngineSnapshot,
        target: AnalysisTarget,
        kind: AnalysisKind,
        requested: Option<SampleRange>,
        renderer: Option<&float_engine::OfflineSnapshotRenderer>,
    ) -> ToolResult<AnalyzeAudioResult> {
        let range = match requested {
            None => resolve_analysis_range(snapshot.project(), target)?,
            Some(range) => {
                if matches!(target, AnalysisTarget::Range { .. }) {
                    return Err(range_error(
                        "A range target already carries its range; omit `range`.",
                    ));
                }
                // Check identity independently of the target's full extent: a
                // bounded excerpt of a long song must not inherit its render cap.
                match target {
                    AnalysisTarget::Track { track_id } => {
                        snapshot
                            .project()
                            .track(track_id)
                            .ok_or_else(|| not_found("track", json!(track_id)))?;
                    }
                    AnalysisTarget::Clip { clip_id } => {
                        snapshot
                            .project()
                            .clip(clip_id)
                            .ok_or_else(|| not_found("clip", json!(clip_id)))?;
                    }
                    AnalysisTarget::Range { .. } => unreachable!("range targets rejected above"),
                }
                let project_end = project_end_sample(snapshot.project());
                if range.start_sample >= range.end_sample {
                    return Err(range_error(
                        "`range` must end after it starts (start_sample < end_sample).",
                    ));
                }
                if range.start_sample >= project_end || range.end_sample > project_end {
                    return Err(range_error(format!(
                        "`range` must lie inside the project, which ends at sample {project_end}."
                    )));
                }
                validate_range(range)?;
                range
            }
        };
        let (render, isolated_track, render_scope, fidelity) =
            self.render_analysis_target(snapshot, target, range, renderer, false)?;
        if kind == AnalysisKind::Embedding {
            let embedding = self.embed_rendered_audio(&render.samples, render.sample_rate);
            return Ok(AnalyzeAudioResult {
                target,
                revision: snapshot.revision().get(),
                range,
                isolated_track,
                render_scope,
                fidelity,
                retry_hint: None,
                analysis: AnalysisSummary {
                    kind,
                    sample_rate: render.sample_rate,
                    channels: 2,
                    frames: (render.samples.len() / 2) as u64,
                    loudness: None,
                    spectrum: None,
                    diagnostics: None,
                    embedding,
                },
            });
        }
        let (analysis, retry_hint) = analyze_rendered_audio(&render, kind, &fidelity);
        Ok(AnalyzeAudioResult {
            target,
            revision: snapshot.revision().get(),
            range,
            isolated_track,
            render_scope,
            fidelity,
            analysis,
            retry_hint: retry_hint.map(str::to_owned),
        })
    }

    fn render_analysis_target(
        &self,
        snapshot: &float_engine::EngineSnapshot,
        target: AnalysisTarget,
        range: SampleRange,
        renderer: Option<&float_engine::OfflineSnapshotRenderer>,
        compact_visual_sources: bool,
    ) -> ToolResult<(
        float_engine::OfflineRender,
        Option<TrackId>,
        AnalysisRenderScope,
        PreviewFidelity,
    )> {
        let render_project = |project: Project, range: SampleRange, target: Option<TrackId>| {
            if let Some(renderer) = renderer {
                renderer
                    .render_project_target(&project, range.start_sample, range.end_sample, target)
                    .map_err(map_service_error)
            } else {
                self.service
                    .render_project_target(project, range.start_sample, range.end_sample, target)
                    .map_err(map_service_thread_error)
            }
        };
        let (render, isolated_track, render_scope) = match target {
            AnalysisTarget::Track { track_id } => {
                let track = snapshot
                    .project()
                    .track(track_id)
                    .ok_or_else(|| not_found("track", json!(track_id)))?;
                if matches!(
                    track.kind(),
                    float_core::TrackKind::Bus | float_core::TrackKind::Master
                ) {
                    let is_master = track.kind() == float_core::TrackKind::Master;
                    let render = render_project(
                        snapshot.project().clone(),
                        range,
                        (!is_master).then_some(track_id),
                    )?;
                    (
                        render,
                        (!is_master).then_some(track_id),
                        if is_master {
                            AnalysisRenderScope::ProjectMix
                        } else {
                            AnalysisRenderScope::IsolatedTrack
                        },
                    )
                } else {
                    let batch = track_isolation_batch(snapshot.project(), track_id)?;
                    // Isolation only proposes changes on a detached snapshot; it must
                    // not inherit (or change) the live caller's edit permission.
                    let mut project = self.draft_project_from_snapshot(
                        snapshot,
                        batch,
                        CommandPolicy::for_level(
                            PermissionLevel::ProposeOnly,
                            DEFAULT_MAX_BATCH_SIZE,
                        ),
                    )?;
                    if compact_visual_sources {
                        visual::compact_isolated_source(&mut project, track_id);
                    }
                    let render = render_project(project, range, None)?;
                    (render, Some(track_id), AnalysisRenderScope::IsolatedTrack)
                }
            }
            AnalysisTarget::Clip { clip_id } => {
                let (track_id, _) = snapshot
                    .project()
                    .clip(clip_id)
                    .ok_or_else(|| not_found("clip", json!(clip_id)))?;
                let batch = clip_isolation_batch(snapshot.project(), track_id, clip_id)?;
                let project = self.draft_project_from_snapshot(
                    snapshot,
                    batch,
                    CommandPolicy::for_level(
                        PermissionLevel::ExecuteDestructiveRequiresConfirm,
                        DEFAULT_MAX_BATCH_SIZE,
                    ),
                )?;
                let render = render_project(project, range, None)?;
                (render, Some(track_id), AnalysisRenderScope::IsolatedClip)
            }
            AnalysisTarget::Range { .. } => (
                render_project(snapshot.project().clone(), range, None)?,
                None,
                AnalysisRenderScope::ProjectMix,
            ),
        };
        let mut fidelity = preview_fidelity_with_health(&render.warnings, snapshot.plugin_health());
        if render_scope != AnalysisRenderScope::ProjectMix
            && let Some(track_id) = isolated_track
            && snapshot
                .project()
                .track(track_id)
                .is_some_and(|track| matches!(track.kind(), TrackKind::Audio | TrackKind::Midi))
        {
            fidelity = scope_fidelity_to_track(fidelity, snapshot.project(), track_id);
        }
        Ok((render, isolated_track, render_scope, fidelity))
    }

    /// Renders and analyzes the whole mix (or an explicit range) without mutating the
    /// project. Unlike `analyze_audio`, the default range spans every track and the
    /// result carries stereo-image metrics plus the project revision it was measured at.
    /// Ranges longer than the analysis budget are clamped and flagged `truncated`.
    pub fn analyze_project(&self, range: Option<SampleRange>) -> ToolResult<ProjectAnalysisResult> {
        let snapshot = self.snapshot()?;
        let project = snapshot.project();
        let project_end = project_end_sample(project);
        let requested = match range {
            Some(range) => range,
            None => SampleRange {
                start_sample: 0,
                end_sample: project_end,
            },
        };
        if requested.start_sample >= requested.end_sample {
            return Err(ToolError::new(
                ToolErrorCode::Validation,
                "There is no audio to analyze in the requested range.",
            ));
        }
        let (range, truncated) = bounded_project_analysis_range(requested)?;
        let render = self
            .service
            .render_project(
                snapshot.project().clone(),
                range.start_sample,
                range.end_sample,
            )
            .map_err(map_service_thread_error)?;
        let fidelity = preview_fidelity_with_health(&render.warnings, snapshot.plugin_health());
        let stereo = stereo_summary(&render.samples);
        let (analysis, short_term_series) = float_dsp::analyze_interleaved_with_short_term_series(
            &render.samples,
            2,
            render.sample_rate,
        );
        let retry_hint = readiness_retry_hint(&fidelity, &analysis).map(str::to_owned);
        Ok(ProjectAnalysisResult {
            revision: snapshot.revision().get(),
            range,
            project_end_sample: project_end,
            truncated,
            fidelity,
            analysis,
            retry_hint,
            short_term_series,
            stereo,
        })
    }

    fn embed_rendered_audio(&self, samples: &[f32], sample_rate: u32) -> Option<EmbeddingSummary> {
        let semantic = self.semantic.as_ref()?;
        let mut supervisor = semantic.supervisor.lock().ok()?;
        let mut hasher = blake3::Hasher::new();
        hasher.update(&sample_rate.to_le_bytes());
        hasher.update(&2_u16.to_le_bytes());
        for sample in samples {
            hasher.update(&sample.to_le_bytes());
        }
        let proxy_hash = hasher.finalize().to_hex().to_string();
        let output = supervisor
            .embed(EmbeddingJob {
                model: semantic.model.clone(),
                input: EmbeddingInput::Pcm {
                    samples: samples.to_vec(),
                    sample_rate_hz: sample_rate,
                    channels: 2,
                    proxy_hash,
                },
            })
            .ok()?;
        Some(EmbeddingSummary {
            vector: output.vector,
            model_id: output.model_id,
            model_version: output.model_version,
            ep_id: output.ep_id,
            cache_key: output.cache_key,
            cache_hit: output.cache_hit,
        })
    }

    /// Renders and analyzes the current state without mutating the project.
    pub fn render_preview(&self, range: SampleRange) -> ToolResult<PreviewResult> {
        validate_range(range)?;
        let snapshot = self.snapshot()?;
        let render = self
            .service
            .render_project(
                snapshot.project().clone(),
                range.start_sample,
                range.end_sample,
            )
            .map_err(map_service_thread_error)?;
        let fidelity = preview_fidelity_with_health(&render.warnings, snapshot.plugin_health());
        Ok(preview_result(
            range,
            render,
            fidelity,
            Some(snapshot.revision().get()),
        ))
    }

    /// Renders only a stored draft's proposed output from one revision-fenced snapshot.
    /// Track targets isolate Audio/MIDI tracks, render Bus returns directly, and use
    /// the full mix for Master tracks. This does not write analysis into the draft.
    pub fn render_draft_preview(
        &self,
        draft_id: Uuid,
        range: SampleRange,
        target: Option<AnalysisTarget>,
        expected_revision: u64,
    ) -> ToolResult<PreviewResult> {
        validate_range(range)?;
        if target.is_some_and(|target| !matches!(target, AnalysisTarget::Track { .. })) {
            return Err(ToolError::new(
                ToolErrorCode::Validation,
                "A draft preview target must identify a track.",
            ));
        }
        let snapshot = self.snapshot()?;
        let current_revision = snapshot.revision().get();
        if current_revision != expected_revision {
            return Err(production_stale(expected_revision, current_revision));
        }
        let draft = self.drafts.get(draft_id)?;
        if draft.base_revision.get() != expected_revision {
            return Err(production_stale(
                draft.base_revision.get(),
                expected_revision,
            ));
        }

        let mut batch = draft.batch;
        let initial_project =
            self.draft_project_from_snapshot(&snapshot, batch.clone(), self.policy.clone())?;
        let render_target = if let Some(AnalysisTarget::Track { track_id }) = target {
            let track = initial_project
                .track(track_id)
                .ok_or_else(|| not_found("track", json!(track_id)))?;
            match track.kind() {
                TrackKind::Audio | TrackKind::Midi => {
                    batch
                        .commands
                        .extend(track_isolation_batch(&initial_project, track_id)?.commands);
                    None
                }
                TrackKind::Bus => Some(track_id),
                TrackKind::Master => None,
            }
        } else {
            None
        };
        let proposed_project =
            self.draft_project_from_snapshot(&snapshot, batch, self.policy.clone())?;
        let isolated = match target {
            Some(AnalysisTarget::Track { track_id }) if render_target.is_none() => proposed_project
                .track(track_id)
                .filter(|track| matches!(track.kind(), TrackKind::Audio | TrackKind::Midi))
                .map(|_| (track_id, proposed_project.clone())),
            _ => None,
        };
        let render = self
            .service
            .render_project_target(
                proposed_project,
                range.start_sample,
                range.end_sample,
                render_target,
            )
            .map_err(map_service_thread_error)?;
        let mut fidelity = preview_fidelity(&render.warnings);
        if let Some((track_id, project)) = isolated {
            fidelity = scope_fidelity_to_track(fidelity, &project, track_id);
        }
        Ok(preview_result(
            range,
            render,
            fidelity,
            Some(current_revision),
        ))
    }

    /// Compares the current state with a stored draft. The draft is rendered from
    /// its dry-run Project snapshot and is never committed or published to RT.
    pub fn compare_preview(
        &self,
        draft_id: Uuid,
        range: SampleRange,
    ) -> ToolResult<ComparePreviewResult> {
        self.compare_preview_inner(draft_id, range, None, None)
    }

    /// Compares a stored draft only when it and the current project match the observed revision.
    pub fn compare_preview_at_revision(
        &self,
        draft_id: Uuid,
        range: SampleRange,
        expected_revision: u64,
    ) -> ToolResult<ComparePreviewResult> {
        self.compare_preview_inner(draft_id, range, Some(expected_revision), None)
    }

    /// Compares a draft while rendering a specific track output, including Bus returns.
    /// The same target and captured project revision are used for both renders.
    pub fn compare_preview_with_target(
        &self,
        draft_id: Uuid,
        range: SampleRange,
        target: AnalysisTarget,
        expected_revision: Option<u64>,
    ) -> ToolResult<ComparePreviewResult> {
        if !matches!(target, AnalysisTarget::Track { .. }) {
            return Err(ToolError::new(
                ToolErrorCode::Validation,
                "A compare target must identify a track.",
            ));
        }
        self.compare_preview_inner(draft_id, range, expected_revision, Some(target))
    }

    fn compare_preview_inner(
        &self,
        draft_id: Uuid,
        range: SampleRange,
        expected_revision: Option<u64>,
        target: Option<AnalysisTarget>,
    ) -> ToolResult<ComparePreviewResult> {
        validate_range(range)?;
        let draft = self.drafts.get(draft_id)?;
        let snapshot = self.snapshot()?;
        let current = snapshot.revision().get();
        if let Some(expected) = expected_revision {
            if current != expected {
                return Err(production_stale(expected, current));
            }
            if draft.base_revision.get() != expected {
                return Err(production_stale(draft.base_revision.get(), expected));
            }
        }
        let mut proposed_batch = draft.batch;
        let initial_proposed_project = self.draft_project_from_snapshot(
            &snapshot,
            proposed_batch.clone(),
            self.policy.clone(),
        )?;
        let (base, proposed_target) = if let Some(AnalysisTarget::Track { track_id }) = target {
            let proposed_track = initial_proposed_project
                .track(track_id)
                .ok_or_else(|| not_found("track", json!(track_id)))?;
            let target_kind = proposed_track.kind();
            let base_track = snapshot.project().track(track_id);
            let baseline_matches = base_track.is_some_and(|track| track.kind() == target_kind);
            let proposed_target =
                (target_kind == float_core::TrackKind::Bus).then_some(proposed_track.id());
            let base_target = (target_kind == float_core::TrackKind::Bus && baseline_matches)
                .then_some(proposed_track.id());
            let base = if baseline_matches {
                let base_project = if matches!(
                    target_kind,
                    float_core::TrackKind::Audio | float_core::TrackKind::Midi
                ) {
                    self.draft_project_from_snapshot(
                        &snapshot,
                        track_isolation_batch(snapshot.project(), track_id)?,
                        self.policy.clone(),
                    )?
                } else {
                    snapshot.project().clone()
                };
                self.service
                    .render_project_target(
                        base_project,
                        range.start_sample,
                        range.end_sample,
                        base_target,
                    )
                    .map_err(map_service_thread_error)?
            } else {
                empty_analysis_render(snapshot.project(), range)
            };
            if matches!(
                target_kind,
                float_core::TrackKind::Audio | float_core::TrackKind::Midi
            ) {
                proposed_batch
                    .commands
                    .extend(track_isolation_batch(&initial_proposed_project, track_id)?.commands);
            }
            (base, proposed_target)
        } else {
            let base = self
                .service
                .render_project(
                    snapshot.project().clone(),
                    range.start_sample,
                    range.end_sample,
                )
                .map_err(map_service_thread_error)?;
            (base, None)
        };
        let proposed_project =
            self.draft_project_from_snapshot(&snapshot, proposed_batch, self.policy.clone())?;
        let proposed = self
            .service
            .render_project_target(
                proposed_project,
                range.start_sample,
                range.end_sample,
                proposed_target,
            )
            .map_err(map_service_thread_error)?;
        let mut base_fidelity =
            preview_fidelity_with_health(&base.warnings, snapshot.plugin_health());
        let mut proposed_fidelity = preview_fidelity(&proposed.warnings);
        if let Some(AnalysisTarget::Track { track_id }) = target
            && initial_proposed_project
                .track(track_id)
                .is_some_and(|track| matches!(track.kind(), TrackKind::Audio | TrackKind::Midi))
        {
            base_fidelity = scope_fidelity_to_track(base_fidelity, snapshot.project(), track_id);
            proposed_fidelity =
                scope_fidelity_to_track(proposed_fidelity, &initial_proposed_project, track_id);
        }
        let base = preview_result(range, base, base_fidelity, Some(snapshot.revision().get()));
        let proposed = preview_result(
            range,
            proposed,
            proposed_fidelity,
            Some(snapshot.revision().get()),
        );
        let fidelity = merge_fidelity(&base.fidelity, &proposed.fidelity);
        let base_analysis = base.analysis.clone();
        let proposed_analysis = proposed.analysis.clone();

        if target.is_none()
            && let Ok(mut store) = self.drafts.lock()
            && let Some(d) = store.get_mut(&draft_id)
        {
            d.analysis_before = Some(base_analysis);
            d.analysis_after = Some(proposed_analysis);
        }

        Ok(ComparePreviewResult {
            fidelity,
            delta: AnalysisDelta::between(&base.analysis, &proposed.analysis),
            base,
            proposed,
        })
    }

    /// Resolves an automatic preview sample range for a stored draft from its structured diff.
    pub fn resolve_draft_preview_range(&self, draft_id: Uuid) -> ToolResult<SampleRange> {
        let draft = self.drafts.get(draft_id)?;
        let snapshot = self.snapshot()?;
        let sample_rate = snapshot.project().meta().sample_rate();
        let max_duration_samples = (sample_rate as u64) * 10;
        let range =
            resolve_preview_range_from_diff(&draft.diff, snapshot.project(), max_duration_samples);
        validate_range(range)?;
        Ok(range)
    }

    /// Renders PCM stereo audio for a specific preview target (base or proposed) over a sample range.
    pub fn render_preview_audio(
        &self,
        draft_id: Uuid,
        target: PreviewAudioTarget,
        range: SampleRange,
    ) -> ToolResult<Vec<f32>> {
        validate_range(range)?;
        match target {
            PreviewAudioTarget::Base => {
                let render = self
                    .service
                    .render_current(range.start_sample, range.end_sample)
                    .map_err(map_service_thread_error)?;
                Ok(render.samples)
            }
            PreviewAudioTarget::Proposed => {
                let draft = self.drafts.get(draft_id)?;
                let writes = draft.lane_writes();
                let (_proposed_draft, proposed) = self
                    .service
                    .render_draft(
                        draft.batch,
                        float_core::ApplyContext::propose(
                            Actor::AI {
                                session_id: draft.session_id,
                            },
                            now_timestamp(),
                            self.policy.clone(),
                        )
                        .frozen(writes),
                        range.start_sample,
                        range.end_sample,
                    )
                    .map_err(map_service_thread_error)?;
                Ok(proposed.samples)
            }
        }
    }

    /// Returns the last committed engine-owned structured diff without prose.
    pub fn explain_last_change(&self) -> ToolResult<ExplainResult> {
        let snapshot = self.snapshot()?;
        let entry = snapshot.history().last().ok_or_else(|| {
            ToolError::new(
                ToolErrorCode::NotFound,
                "There is no committed change to explain.",
            )
        })?;
        Ok(ExplainResult {
            base_revision: snapshot.revision().get().saturating_sub(1),
            diff: entry.structured_diff().clone(),
        })
    }

    /// Dry-runs a batch and returns its engine-owned structured diff without commit.
    pub fn explain_command_batch(&self, batch: Batch) -> ToolResult<ExplainResult> {
        let draft = self
            .service
            .propose_batch(
                batch,
                float_core::ApplyContext::propose(
                    self.actor(),
                    now_timestamp(),
                    self.policy.clone(),
                )
                .with_source(self.action_source),
            )
            .map_err(map_service_thread_error)?;
        Ok(ExplainResult {
            base_revision: draft.base_revision().get(),
            diff: draft.structured_diff().clone(),
        })
    }

    /// Resolves a track UUID mistakenly supplied as an instance UUID, without guessing a chain position.
    pub(crate) fn resolve_agent_instance(&self, id: Uuid) -> ToolResult<Uuid> {
        let snapshot = self.snapshot()?;
        self.resolve_agent_instance_from_snapshot(snapshot.project(), id)
    }

    fn resolve_agent_instance_from_snapshot(
        &self,
        project: &Project,
        id: Uuid,
    ) -> ToolResult<Uuid> {
        let Some(track) = project.track(TrackId::from_uuid(id)) else {
            return Ok(id);
        };
        // An actual instance ID always takes precedence, including an ID collision.
        if project
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .any(|effect| effect.id().as_uuid() == id)
        {
            return Ok(id);
        }
        match track.chain() {
            [effect] => Ok(effect.id().as_uuid()),
            [] => Err(ToolError::new(
                ToolErrorCode::NotFound,
                "This track has no plug-in instances.",
            )
            .with_detail("field", "instance_id")),
            chain => {
                let adapter = self.shared_agent_adapter();
                let candidates = chain.iter().enumerate().map(|(index, effect)| {
                    let plugin = effect.plugin_id();
                    let name = adapter.as_ref().and_then(|host| host.plugin_display_name(plugin)).unwrap_or_else(|| plugin.id.clone());
                    json!({"instance_id": effect.id(), "plugin_name": name, "position": index + 1})
                }).collect::<Vec<_>>();
                Err(ToolError::new(ToolErrorCode::Validation, "This track has multiple plug-ins. Specify a candidate's instance_id (positions are one-based).")
                    .with_detail("field", "instance_id")
                    .with_detail("candidates", json!(candidates)))
            }
        }
    }

    /// Returns stable metadata for every currently editable parameter.
    pub fn get_parameter_metadata(&self) -> ToolResult<Vec<ParameterMetadata>> {
        self.get_parameter_metadata_for_instance(None)
    }

    /// Returns live parameter metadata, optionally scoped to one effect instance UUID.
    pub fn get_parameter_metadata_for_instance(
        &self,
        instance_id: Option<Uuid>,
    ) -> ToolResult<Vec<ParameterMetadata>> {
        let snapshot = self.service.snapshot().map_err(map_service_thread_error)?;
        let metadata = Self::parameter_metadata_from_snapshot(&snapshot);
        let Some(instance_id) = instance_id else {
            return Ok(metadata);
        };
        let instance_id =
            self.resolve_agent_instance_from_snapshot(snapshot.project(), instance_id)?;
        let exists = snapshot
            .project()
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .any(|effect| effect.id().as_uuid() == instance_id);
        if !exists {
            return Err(ToolError::new(
                ToolErrorCode::NotFound,
                "Plug-in instance was not found in the current project.",
            ));
        }
        let prefix = format!("{instance_id}:");
        Ok(metadata
            .into_iter()
            .filter(|parameter| parameter.id.starts_with(&prefix))
            .collect())
    }

    /// Applies one live metadata-backed parameter edit through the revision-guarded CommandBus.
    pub fn set_plugin_parameter(
        &self,
        parameter_id: &str,
        value: f64,
        expected_revision: u64,
    ) -> ToolResult<CommitView> {
        self.set_plugin_parameter_target(Some(parameter_id), None, value, expected_revision)
    }

    pub(crate) fn set_plugin_parameter_target(
        &self,
        parameter_id: Option<&str>,
        named: Option<(Uuid, &str)>,
        value: f64,
        expected_revision: u64,
    ) -> ToolResult<CommitView> {
        let snapshot = self.service.snapshot().map_err(map_service_thread_error)?;
        if snapshot.revision().get() != expected_revision {
            return Err(ToolError::new(
                ToolErrorCode::StaleDraft,
                "Project revision changed; refresh parameter metadata before editing.",
            ));
        }
        let metadata = Self::parameter_metadata_from_snapshot(&snapshot);
        let parameter_id = match (parameter_id, named) {
            (Some(id), None) => id,
            (None, Some((instance, name))) => {
                let instance =
                    self.resolve_agent_instance_from_snapshot(snapshot.project(), instance)?;
                resolve_parameter_name(&metadata, instance, name)?
            }
            _ => {
                return Err(ToolError::new(
                    ToolErrorCode::Validation,
                    "Supply either parameter_id or both instance_id and name.",
                ));
            }
        };
        let parameter = metadata
            .iter()
            .find(|parameter| parameter.id == parameter_id)
            .ok_or_else(|| {
                ToolError::new(
                    ToolErrorCode::NotFound,
                    "Parameter ID is not present in the current project metadata.",
                )
            })?;
        if !value.is_finite() || value < parameter.minimum || value > parameter.maximum {
            return Err(ToolError::new(
                ToolErrorCode::Validation,
                "Parameter value must be finite and within the live metadata range.",
            ));
        }
        let (instance, parameter_key) = parameter_id
            .split_once(':')
            .ok_or_else(|| ToolError::new(ToolErrorCode::Validation, "Invalid parameter ID."))?;
        let instance_uuid = Uuid::parse_str(instance)
            .map_err(|_| ToolError::new(ToolErrorCode::Validation, "Invalid parameter ID."))?;
        let param_id = parameter_key
            .strip_prefix("vst3:")
            .unwrap_or(parameter_key)
            .to_owned();
        let batch = Batch::new(
            "Set plugin parameter",
            vec![Command::SetEffectParam(SetEffectParam {
                instance: float_core::InstanceId::from_uuid(instance_uuid),
                param_id,
                value,
            })],
        );
        self.execute_commands_at_revision(batch, expected_revision)
    }

    fn parameter_metadata_from_snapshot(
        snapshot: &float_engine::EngineSnapshot,
    ) -> Vec<ParameterMetadata> {
        let mut list = parameter_metadata();
        for track in snapshot.project().tracks() {
            for effect in track.chain() {
                let Some(parameters) =
                    float_core::builtin_effect_parameters(&effect.plugin_id().id)
                else {
                    continue;
                };
                let instance = effect.id().as_uuid();
                list.extend(parameters.iter().map(|parameter| ParameterMetadata {
                    id: format!("{instance}:{}", parameter.id),
                    name: parameter.name.to_owned(),
                    unit: parameter.unit.to_owned(),
                    minimum: parameter.min,
                    maximum: parameter.max,
                    default_value: parameter.default,
                    description: parameter.description.to_owned(),
                }));
            }
        }
        for (instance_id, params) in snapshot.plugin_parameters() {
            let instance_str = instance_id.as_uuid().to_string();
            let au = snapshot
                .project()
                .tracks()
                .iter()
                .flat_map(|track| track.chain())
                .find(|effect| effect.id() == *instance_id)
                .is_some_and(|effect| {
                    effect.plugin_id().backend == float_core::PluginBackendKind::Au
                });
            for param in params {
                list.push(ParameterMetadata {
                    id: if au {
                        format!("{}:{}", instance_str, param.id)
                    } else {
                        format!("{}:vst3:{}", instance_str, param.id)
                    },
                    name: format!("{} ({})", param.name, instance_str),
                    unit: if au {
                        param.unit.clone()
                    } else {
                        "normalized".to_owned()
                    },
                    minimum: if au { param.min_plain } else { 0.0 },
                    maximum: if au { param.max_plain } else { 1.0 },
                    default_value: param.default_value,
                    description: format!(
                        "Plugin parameter {} on instance {}. Default is {}.",
                        param.id, instance_str, param.default_value
                    ),
                });
            }
        }
        list
    }

    /// Returns structured grounding data for zero-shot/in-context Fx proposal.
    pub fn get_fx_proposal_context(
        &self,
        scope: IntentScope,
        parent_draft_id: Option<Uuid>,
    ) -> ToolResult<FxProposalContext> {
        let snapshot = self.snapshot()?;
        let range = resolve_intent_scope_range(snapshot.project(), &scope)?;
        let render = self
            .service
            .render_current(range.start_sample, range.end_sample)
            .map_err(map_service_thread_error)?;
        let fidelity = preview_fidelity_with_health(&render.warnings, snapshot.plugin_health());
        let current_measurement = float_dsp::analyze_interleaved(
            &render.samples,
            2,
            render.sample_rate,
            AnalysisKind::Full,
        );
        let parent_draft_analysis = if let Some(parent_id) = parent_draft_id {
            self.drafts
                .get(parent_id)
                .ok()
                .and_then(|d| d.analysis_after)
        } else {
            None
        };
        Ok(FxProposalContext {
            scope: scope.clone(),
            range,
            fidelity,
            current_measurement,
            applicable_fx: builtin_fx_parameter_metadata(),
            related_intents: related_intents(snapshot.project(), &scope),
            few_shot: trusted_fx_few_shots(),
            parent_draft_analysis,
        })
    }

    /// Finds current-project audio ranges similar to a target by embedding distance.
    #[allow(clippy::collapsible_if)]
    pub fn semantic_similarity_search(
        &self,
        target: AnalysisTarget,
        limit: usize,
    ) -> ToolResult<SemanticSearchResult> {
        let snapshot = self.snapshot()?;
        let target_range = resolve_analysis_range(snapshot.project(), target)?;
        let Some(target_vector) = self
            .service
            .render_current(target_range.start_sample, target_range.end_sample)
            .map_err(map_service_thread_error)
            .ok()
            .and_then(|render| self.embed_rendered_audio(&render.samples, render.sample_rate))
            .map(|embedding| embedding.vector)
        else {
            return Ok(SemanticSearchResult {
                semantic_available: false,
                matches: Vec::new(),
            });
        };

        let mut intent_vector = None;
        let scope = match target {
            AnalysisTarget::Clip { clip_id } => {
                if let Some((track_id, _)) = snapshot.project().clip(clip_id) {
                    IntentScope::Track { track: track_id }
                } else {
                    IntentScope::Project
                }
            }
            AnalysisTarget::Track { track_id } => IntentScope::Track { track: track_id },
            AnalysisTarget::Range { range } => IntentScope::Section {
                track: None,
                start_sample: range.start_sample,
                end_sample: range.end_sample,
            },
        };
        let related = related_intents(snapshot.project(), &scope);
        for intent in related {
            if let Some(vector_ref) = intent.vector() {
                if let Ok(vectors) = self.estimated_vectors.lock() {
                    if let Some(v) = vectors.get(&vector_ref.hash) {
                        intent_vector = Some(v.clone());
                        break;
                    }
                }
            }
        }

        let mut matches = Vec::new();
        for track in snapshot.project().tracks() {
            if track.kind() != TrackKind::Audio || track.clips().is_empty() {
                continue;
            }
            let candidate = AnalysisTarget::Track {
                track_id: track.id(),
            };
            let range = match resolve_analysis_range(snapshot.project(), candidate) {
                Ok(range) if range != target_range => range,
                _ => continue,
            };
            let render = self
                .service
                .render_current(range.start_sample, range.end_sample)
                .map_err(map_service_thread_error)?;
            if let Some(embedding) = self.embed_rendered_audio(&render.samples, render.sample_rate)
            {
                let mut distance = embedding_distance(&target_vector, &embedding.vector);
                if let Some(ref iv) = intent_vector {
                    let dot: f32 = embedding.vector.iter().zip(iv).map(|(a, b)| a * b).sum();
                    let scale = 1.0 - 0.2 * dot.clamp(-1.0, 1.0);
                    distance *= scale;
                }
                matches.push(SemanticSearchMatch {
                    target: candidate,
                    distance,
                });
            }
        }
        matches.sort_by(|left, right| left.distance.total_cmp(&right.distance));
        matches.truncate(limit.min(32));
        Ok(SemanticSearchResult {
            semantic_available: true,
            matches,
        })
    }

    /// Embeds selected drafts and reports spacing without exposing coordinates.
    pub fn semantic_diversify_proposals(
        &self,
        draft_ids: Vec<Uuid>,
        range: SampleRange,
    ) -> ToolResult<SemanticDiversifyResult> {
        validate_range(range)?;
        if self.semantic.is_none() {
            return Ok(SemanticDiversifyResult {
                semantic_available: false,
                proposals: Vec::new(),
            });
        }
        let mut embedded = Vec::new();
        for draft_id in draft_ids.into_iter().take(32) {
            let draft = self.drafts.get(draft_id)?;
            let (_draft, render) = self
                .service
                .render_draft(
                    draft.batch.clone(),
                    float_core::ApplyContext::propose(
                        self.actor(),
                        now_timestamp(),
                        self.policy.clone(),
                    )
                    .frozen(draft.lane_writes()),
                    range.start_sample,
                    range.end_sample,
                )
                .map_err(map_service_thread_error)?;
            if let Some(embedding) = self.embed_rendered_audio(&render.samples, render.sample_rate)
            {
                embedded.push((draft_id, draft.diff, embedding.vector));
            }
        }
        if let Ok(mut store) = self.drafts.lock() {
            for (draft_id, _, vector) in &embedded {
                if let Some(draft) = store.get_mut(draft_id) {
                    draft.semantic_embedding = Some(vector.clone());
                }
            }
        }
        let proposals = embedded
            .iter()
            .map(|(draft_id, diff, vector)| SemanticProposalDistance {
                draft_id: *draft_id,
                nearest_distance: embedded
                    .iter()
                    .filter(|(other_id, _, _)| other_id != draft_id)
                    .map(|(_, _, other)| embedding_distance(vector, other))
                    .min_by(|left, right| left.total_cmp(right)),
                diff: diff.clone(),
            })
            .collect();
        Ok(SemanticDiversifyResult {
            semantic_available: true,
            proposals,
        })
    }

    /// Public helper to retrieve estimated vector values for verification in tests.
    pub fn get_estimated_vector(&self, hash: &str) -> Option<Vec<f32>> {
        self.estimated_vectors.lock().ok()?.get(hash).cloned()
    }

    #[allow(clippy::collapsible_if)]
    fn cache_preference_embedding(
        &self,
        intent_id: float_core::CreativeIntentId,
        timestamp_ms: i64,
        draft: &StoredDraft,
    ) {
        if let Some(vector) = &draft.semantic_embedding {
            if let Ok(mut cache) = self.preference_embeddings.lock() {
                cache.insert((intent_id, timestamp_ms), vector.clone());
            }
            return;
        }

        if self.semantic.is_none() {
            return;
        }

        if let Ok(snapshot) = self.snapshot() {
            if let Some(intent_state) = snapshot.project().creative_intent(intent_id) {
                if let Ok(range) =
                    resolve_intent_scope_range(snapshot.project(), intent_state.scope())
                {
                    let render_result = self.service.render_draft(
                        draft.batch.clone(),
                        float_core::ApplyContext::propose(
                            self.actor(),
                            Timestamp::new(timestamp_ms),
                            self.policy.clone(),
                        )
                        .frozen(draft.lane_writes()),
                        range.start_sample,
                        range.end_sample,
                    );
                    if let Ok((_draft_out, render)) = render_result {
                        if let Some(embedding) =
                            self.embed_rendered_audio(&render.samples, render.sample_rate)
                        {
                            if let Ok(mut cache) = self.preference_embeddings.lock() {
                                cache.insert((intent_id, timestamp_ms), embedding.vector);
                            }
                        }
                    }
                }
            }
        }
    }

    /// Public test helper to inject custom mock embeddings for intent estimation.
    pub fn cache_custom_embedding(
        &self,
        intent: float_core::CreativeIntentId,
        timestamp_ms: i64,
        vector: Vec<f32>,
    ) {
        if let Ok(mut cache) = self.preference_embeddings.lock() {
            cache.insert((intent, timestamp_ms), vector);
        }
    }

    /// Estimates a creative-intent direction from preference history.
    #[allow(clippy::collapsible_if)]
    pub fn estimate_intent_vector(
        &self,
        intent: float_core::CreativeIntentId,
    ) -> ToolResult<IntentVectorEstimate> {
        let snapshot = self.snapshot()?;
        let intent_state = snapshot
            .project()
            .creative_intent(intent)
            .ok_or_else(|| not_found("creative_intent", json!(intent)))?;

        if intent_state.preference_log().is_empty() || self.semantic.is_none() {
            return Ok(IntentVectorEstimate {
                intent,
                semantic_available: self.semantic.is_some(),
                vector_ref: None,
                preference_events: intent_state.preference_log().len(),
                confidence: 0.0,
            });
        }

        let mut vectors_to_aggregate = Vec::new();
        let mut weights = Vec::new();

        for event in intent_state.preference_log() {
            let mut vector_opt = None;
            if let Ok(cache) = self.preference_embeddings.lock() {
                if let Some(v) = cache.get(&(intent, event.timestamp_ms)) {
                    vector_opt = Some(v.clone());
                }
            }

            if vector_opt.is_none() {
                if let Ok(store) = self.drafts.lock() {
                    for draft in store.values() {
                        if draft.intent_ref == Some(intent) && draft.semantic_embedding.is_some() {
                            if draft.created_at_ms == event.timestamp_ms {
                                vector_opt = draft.semantic_embedding.clone();
                                break;
                            }
                        }
                    }
                }
            }

            if let Some(vector) = vector_opt {
                let w = match event.action {
                    PreferenceAction::Adopted => 1.0,
                    PreferenceAction::Rejected => -1.0,
                    PreferenceAction::Refined(_) => 0.5,
                    PreferenceAction::Abandoned => -0.25,
                };
                vectors_to_aggregate.push(vector);
                weights.push(w);
            }
        }

        if vectors_to_aggregate.is_empty() {
            return Ok(IntentVectorEstimate {
                intent,
                semantic_available: true,
                vector_ref: None,
                preference_events: intent_state.preference_log().len(),
                confidence: 0.0,
            });
        }

        let dim = vectors_to_aggregate[0].len();
        let mut sum_vector = vec![0.0f32; dim];
        for (v, &w) in vectors_to_aggregate.iter().zip(weights.iter()) {
            for (i, val) in v.iter().enumerate() {
                sum_vector[i] += val * w;
            }
        }

        let sq_sum: f32 = sum_vector.iter().map(|&x| x * x).sum();
        let norm = sq_sum.sqrt();

        if norm < 1e-5 {
            return Ok(IntentVectorEstimate {
                intent,
                semantic_available: true,
                vector_ref: None,
                preference_events: intent_state.preference_log().len(),
                confidence: 0.0,
            });
        }

        let normalized_vector: Vec<f32> = sum_vector.iter().map(|&x| x / norm).collect();
        let vector_ref = float_core::StateBlobRef {
            hash: hash_vector_ref(&normalized_vector),
        };

        if let Ok(mut est_vectors) = self.estimated_vectors.lock() {
            est_vectors.insert(vector_ref.hash.clone(), normalized_vector);
        }

        let active_events: Vec<_> = intent_state
            .preference_log()
            .iter()
            .filter(|event| {
                let key = (intent, event.timestamp_ms);
                let in_cache = self
                    .preference_embeddings
                    .lock()
                    .map(|c| c.contains_key(&key))
                    .unwrap_or(false);
                let in_drafts = self
                    .drafts
                    .lock()
                    .map(|d| {
                        d.values().any(|dr| {
                            dr.created_at_ms == event.timestamp_ms
                                && dr.semantic_embedding.is_some()
                        })
                    })
                    .unwrap_or(false);
                in_cache || in_drafts
            })
            .cloned()
            .collect();

        let weighted = if active_events.is_empty() {
            0.0
        } else {
            let sum: f32 = active_events
                .iter()
                .map(|event| match event.action {
                    PreferenceAction::Adopted => 1.0,
                    PreferenceAction::Rejected => -0.75,
                    PreferenceAction::Refined(_) => 0.5,
                    PreferenceAction::Abandoned => -0.25,
                })
                .sum();
            (sum / active_events.len() as f32).clamp(-1.0, 1.0)
        };

        let confidence = (active_events.len() as f32 * 0.25).min(1.0) * weighted.abs().min(1.0);

        Ok(IntentVectorEstimate {
            intent,
            semantic_available: true,
            vector_ref: Some(vector_ref),
            preference_events: active_events.len(),
            confidence: confidence.clamp(0.0, 1.0),
        })
    }

    /// Mix Predictor v2 (ADR-0093): renders the target track alone, asks the
    /// model for the correction back to its reference setting, and turns the
    /// volume and pan deltas into commands relative to the current values.
    ///
    /// Returns `None` whenever the model path cannot run (no model, worker
    /// failure, silent track, or a model with a different contract); the
    /// caller then keeps its own batch.
    fn mix_restore_commands(
        &self,
        snapshot: &float_engine::EngineSnapshot,
        track_id: TrackId,
        range: SampleRange,
    ) -> Option<Vec<Command>> {
        use float_dsp::mix_features::{MIX_CORRECTION_COUNT, extract_mix_features};

        let (semantic, param_model) = (self.semantic.as_ref()?, self.param_model.as_ref()?);
        let project = snapshot.project();
        let track = project.track(track_id)?;

        // Solo the target in a dry-run render so the features describe this
        // track, not the mix. Nothing is committed.
        let mut solo = vec![Command::SetTrackParam(SetTrackParam {
            track: track_id,
            value: TrackParam::Solo(true),
        })];
        solo.extend(
            project
                .tracks()
                .iter()
                .filter(|other| other.id() != track_id && other.solo())
                .map(|other| {
                    Command::SetTrackParam(SetTrackParam {
                        track: other.id(),
                        value: TrackParam::Solo(false),
                    })
                }),
        );
        let (_, render) = self
            .service
            .render_draft(
                Batch::new("mix-restore analysis solo", solo),
                float_core::ApplyContext::propose(
                    Actor::AI {
                        session_id: self.session_id.clone(),
                    },
                    now_timestamp(),
                    self.policy.clone(),
                ),
                range.start_sample,
                range.end_sample,
            )
            .ok()?;
        let features = extract_mix_features(&render.samples, 2, render.sample_rate)?;

        let output = semantic
            .supervisor
            .lock()
            .ok()?
            .param_inference(float_ml::ParamInferenceJob {
                model: param_model.clone(),
                features: features.to_vec(),
            })
            .ok()?;
        if output.parameters.len() != MIX_CORRECTION_COUNT
            || !output.parameters.iter().all(|value| value.is_finite())
        {
            return None;
        }
        // Only volume and pan are applied. The EQ outputs stay in the contract
        // as tracked metrics; ADR-0093 records why they are not reliable yet.
        let volume_delta = f64::from(output.parameters[0]);
        let pan_delta = f64::from(output.parameters[1]);

        let mut commands = Vec::new();
        if volume_delta.abs() >= MIX_RESTORE_MIN_VOLUME_DB
            && let Ok(volume) = Db::new((track.volume().get() + volume_delta).clamp(-120.0, 12.0))
        {
            commands.push(Command::SetTrackParam(SetTrackParam {
                track: track_id,
                value: TrackParam::Volume(volume),
            }));
        }
        if pan_delta.abs() >= MIX_RESTORE_MIN_PAN
            && let Ok(pan) = float_core::Pan::new((track.pan().get() + pan_delta).clamp(-1.0, 1.0))
        {
            commands.push(Command::SetTrackParam(SetTrackParam {
                track: track_id,
                value: TrackParam::Pan(pan),
            }));
        }
        (!commands.is_empty()).then_some(commands)
    }

    /// Creates a ProposeOnly Fx draft and returns its numeric before/after preview delta.
    #[allow(clippy::collapsible_if, clippy::clone_on_copy)]
    pub fn propose_fx_chain(&self, request: FxChainProposal) -> ToolResult<FxProposalResult> {
        let mut batch = request.batch.clone();
        let snapshot = self.snapshot()?;

        let mut target_track_id = None;
        for command in &batch.commands {
            match command {
                Command::InsertEffect(ins) => {
                    target_track_id = Some(ins.track);
                    break;
                }
                Command::SetEffectParam(param) => {
                    // Try to find the track containing this instance
                    for track in snapshot.project().tracks() {
                        if track.chain().iter().any(|fx| fx.id() == param.instance) {
                            target_track_id = Some(track.id());
                            break;
                        }
                    }
                    if target_track_id.is_some() {
                        break;
                    }
                }
                Command::SetEffectEnabled(enabled) => {
                    for track in snapshot.project().tracks() {
                        if track.chain().iter().any(|fx| fx.id() == enabled.instance) {
                            target_track_id = Some(track.id());
                            break;
                        }
                    }
                    if target_track_id.is_some() {
                        break;
                    }
                }
                _ => {}
            }
        }

        let target_track_id = target_track_id
            .or_else(|| {
                if let Some(intent_id) = request.intent_ref {
                    if let Some(intent) = snapshot.project().creative_intent(intent_id) {
                        match intent.scope() {
                            IntentScope::Track { track } => Some(track.clone()),
                            IntentScope::Section { track, .. } => track.clone(),
                            _ => None,
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            })
            .or_else(|| snapshot.project().tracks().first().map(|t| t.id()));

        if request.use_model
            && let Some(track_id) = target_track_id
            && let Some(commands) =
                self.mix_restore_commands(&snapshot, track_id, request.preview_range)
        {
            batch.commands = commands;
        }

        for command in &batch.commands {
            match command {
                Command::InsertEffect(InsertEffect { .. })
                | Command::SetEffectParam(SetEffectParam { .. })
                | Command::SetEffectEnabled(SetEffectEnabled { .. })
                | Command::SetTrackParam(SetTrackParam { .. })
                | Command::SetClipGain(SetClipGain { .. }) => {}
                _ => {
                    return Err(ToolError::new(
                        ToolErrorCode::Validation,
                        "Fx proposals may contain only effect-chain, track mixing, or clip gain commands.",
                    )
                    .with_detail("command_kind", json!(command.kind())));
                }
            }
        }
        let intent_ref = request.intent_ref;
        let proposal = self.propose_commands(batch, intent_ref)?;
        let comparison = self.compare_preview(proposal.draft_id, request.preview_range)?;
        Ok(FxProposalResult {
            proposal,
            comparison,
        })
    }

    /// Runs the transactional pipeline and stores an uncommitted compiled draft.
    pub fn propose_commands(
        &self,
        batch: Batch,
        intent_ref: Option<float_core::CreativeIntentId>,
    ) -> ToolResult<ProposalResult> {
        self.propose_commands_inner(batch, intent_ref, None, vec![])
    }

    /// Proposes a batch only if the compiled draft is rooted at the observed revision.
    pub fn propose_commands_at_revision(
        &self,
        batch: Batch,
        intent_ref: Option<float_core::CreativeIntentId>,
        expected_revision: u64,
    ) -> ToolResult<ProposalResult> {
        self.propose_commands_inner(batch, intent_ref, Some(expected_revision), vec![])
    }

    fn propose_commands_inner(
        &self,
        batch: Batch,
        intent_ref: Option<float_core::CreativeIntentId>,
        expected_revision: Option<u64>,
        inherited: Vec<Command>,
    ) -> ToolResult<ProposalResult> {
        let context =
            float_core::ApplyContext::propose(self.actor(), now_timestamp(), self.policy.clone())
                .with_source(self.action_source)
                .inherit_lane_writes(inherited);
        let draft = match expected_revision {
            Some(expected_revision) => self.service.propose_batch_at_revision(
                batch.clone(),
                ProjectRevision::new(expected_revision),
                context,
            ),
            None => self.service.propose_batch(batch.clone(), context),
        }
        .map_err(map_service_thread_error)?;
        let source = batch;
        let batch = draft.batch().clone();
        let destructive = batch_is_destructive(&batch);
        let draft_id = Uuid::new_v4();
        let now = now_millis();
        let plan = plan_for_batch(&source, draft.structured_diff());
        self.drafts.insert(
            draft_id,
            StoredDraft {
                source,
                session_id: self.draft_owner.clone(),
                batch,
                base_revision: draft.base_revision(),
                destructive,
                diff: draft.structured_diff().clone(),
                created_at_ms: now,
                expires_at_ms: now.saturating_add(self.drafts.expiry_ms),
                status: DraftStatus::Pending,
                parent: None,
                routing: None,
                intent_ref,
                analysis_before: None,
                analysis_after: None,
                semantic_embedding: None,
                action_source: self.action_source,
                execution_status: AiExecutionStatus::PreviewAvailable,
                plan,
                strength: 1.0,
                failure_reason: None,
                loss_plugins: Vec::new(),
            },
        )?;
        Ok(ProposalResult {
            draft_id,
            base_revision: draft.base_revision().get(),
            diff: draft.structured_diff().clone(),
        })
    }

    /// Refines an existing draft with parent linkage, explicit routing, and validation.
    pub fn refine_draft(
        &self,
        parent_draft_id: Uuid,
        routing: float_core::RefineRouting,
        mut batch_delta: Batch,
        _rationale_ref: Option<String>,
        use_model: bool,
        preview_range: Option<SampleRange>,
    ) -> ToolResult<FxProposalResult> {
        let parent_draft = self.drafts.get(parent_draft_id)?;
        if parent_draft.session_id != self.draft_owner {
            return Err(not_found("draft", json!(parent_draft_id)));
        }

        // Validate parent is not stale
        let current_revision = self.snapshot()?.revision();
        if parent_draft.base_revision != current_revision {
            return Err(ToolError::new(
                ToolErrorCode::StaleDraft,
                "The parent draft is based on a stale revision.",
            )
            .with_detail(
                "parent_base_revision",
                json!(parent_draft.base_revision.get()),
            )
            .with_detail("current_revision", json!(current_revision.get())));
        }

        let range = preview_range.unwrap_or(SampleRange {
            start_sample: 0,
            end_sample: 48000 * 2,
        });

        if use_model
            && let (Some(semantic), Some(refine_model)) = (&self.semantic, &self.refine_model)
        {
            // Render current audio for audio feature extraction
            if let Ok(render) = self
                .service
                .render_current(range.start_sample, range.end_sample)
            {
                let analysis = float_dsp::analyze_interleaved(
                    &render.samples,
                    2,
                    render.sample_rate,
                    AnalysisKind::Full,
                );
                let audio_feats = extract_model_features(&analysis);

                // Construct 1-hot routing (3 dimensions)
                let routing_onehot = match routing {
                    float_core::RefineRouting::Replace => [1.0f32, 0.0, 0.0],
                    float_core::RefineRouting::Extend => [0.0, 1.0, 0.0],
                    float_core::RefineRouting::Adjust => [0.0, 0.0, 1.0],
                };

                // Construct preference direction (1 dimension)
                let mut pref_val = 0.0f32;
                if let Some(intent_ref) = parent_draft.intent_ref {
                    let snapshot = self.snapshot()?;
                    if let Some(intent) = snapshot.project().creative_intent(intent_ref)
                        && let Some(last_event) = intent.preference_log().last()
                    {
                        pref_val = match last_event.action {
                            PreferenceAction::Adopted => 1.0,
                            PreferenceAction::Rejected => -1.0,
                            PreferenceAction::Refined(_) => 0.5,
                            PreferenceAction::Abandoned => -0.5,
                        };
                    }
                }

                // Assemble 22-dimensional features
                let mut features = audio_feats;
                features.extend_from_slice(&routing_onehot);
                features.push(pref_val);

                if let Ok(mut supervisor) = semantic.supervisor.lock() {
                    let job = float_ml::RefineInferenceJob {
                        model: refine_model.clone(),
                        features,
                    };
                    if let Ok(output) = supervisor.refine_inference(job)
                        && output.parameters.len() == 5
                    {
                        let clip_gain_val = output.parameters[0] as f64;
                        let track_volume_val = output.parameters[1] as f64;
                        let track_pan_val = output.parameters[2] as f64;
                        let eq_low_gain_val = output.parameters[3] as f64;
                        let eq_mid_gain_val = output.parameters[4] as f64;

                        let snapshot = self.snapshot()?;

                        // Identify target track
                        let mut target_track_id = None;
                        for command in &parent_draft.source.commands {
                            match command {
                                Command::InsertEffect(ins) => {
                                    target_track_id = Some(ins.track);
                                    break;
                                }
                                Command::SetEffectParam(param) => {
                                    for track in snapshot.project().tracks() {
                                        if track.chain().iter().any(|fx| fx.id() == param.instance)
                                        {
                                            target_track_id = Some(track.id());
                                            break;
                                        }
                                    }
                                    if target_track_id.is_some() {
                                        break;
                                    }
                                }
                                Command::SetTrackParam(stp) => {
                                    target_track_id = Some(stp.track);
                                    break;
                                }
                                _ => {}
                            }
                        }
                        let target_track_id = target_track_id
                            .or_else(|| {
                                if let Some(intent_id) = parent_draft.intent_ref {
                                    if let Some(intent) =
                                        snapshot.project().creative_intent(intent_id)
                                    {
                                        match intent.scope() {
                                            IntentScope::Track { track } => Some(*track),
                                            IntentScope::Section { track, .. } => *track,
                                            _ => None,
                                        }
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                }
                            })
                            .or_else(|| snapshot.project().tracks().first().map(|t| t.id()));

                        if let Some(track_id) = target_track_id {
                            let mut eq_instance_id = None;
                            if let Some(track) = snapshot.project().track(track_id) {
                                for effect in track.chain() {
                                    if effect.plugin_id().backend
                                        == float_core::PluginBackendKind::BuiltIn
                                        && effect.plugin_id().id == "float.eq"
                                    {
                                        eq_instance_id = Some(effect.id());
                                        break;
                                    }
                                }
                            }
                            if eq_instance_id.is_none() {
                                for command in &parent_draft.source.commands {
                                    if let Command::InsertEffect(ins) = command
                                        && ins.track == track_id
                                        && ins.plugin_id == "builtin:float.eq"
                                    {
                                        eq_instance_id = Some(ins.instance);
                                        break;
                                    }
                                }
                            }

                            let mut clip_id = None;
                            for command in &parent_draft.source.commands {
                                if let Command::SetClipGain(scg) = command {
                                    clip_id = Some(scg.clip);
                                    break;
                                }
                            }
                            if clip_id.is_none()
                                && let Some(track) = snapshot.project().track(track_id)
                                && let Some(clip) = track.clips().first()
                            {
                                clip_id = Some(clip.id);
                            }

                            if routing == float_core::RefineRouting::Adjust {
                                let mut new_commands = batch_delta.commands.clone();
                                for command in &mut new_commands {
                                    match command {
                                        Command::SetClipGain(scg) => {
                                            if let Ok(gain_db) =
                                                Db::new(clip_gain_val.clamp(-120.0, 12.0))
                                            {
                                                scg.gain = gain_db;
                                            }
                                        }
                                        Command::SetTrackParam(stp) => {
                                            if stp.track == track_id {
                                                match &mut stp.value {
                                                    TrackParam::Volume(vol) => {
                                                        if let Ok(vol_db) = Db::new(
                                                            track_volume_val.clamp(-120.0, 12.0),
                                                        ) {
                                                            *vol = vol_db;
                                                        }
                                                    }
                                                    TrackParam::Pan(pan) => {
                                                        if let Ok(pan_val) = float_core::Pan::new(
                                                            track_pan_val.clamp(-1.0, 1.0),
                                                        ) {
                                                            *pan = pan_val;
                                                        }
                                                    }
                                                    _ => {}
                                                }
                                            }
                                        }
                                        Command::SetEffectParam(sep)
                                            if Some(sep.instance) == eq_instance_id =>
                                        {
                                            if sep.param_id == "low_gain_db" {
                                                sep.value = eq_low_gain_val.clamp(-12.0, 12.0);
                                            } else if sep.param_id == "mid_gain_db" {
                                                sep.value = eq_mid_gain_val.clamp(-12.0, 12.0);
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                                batch_delta.commands = new_commands;
                            } else {
                                // Extend or Replace
                                let mut new_commands =
                                    if routing == float_core::RefineRouting::Extend {
                                        parent_draft.source.commands.clone()
                                    } else {
                                        batch_delta.commands.clone()
                                    };
                                let mut has_clip_gain = false;
                                let mut has_volume = false;
                                let mut has_pan = false;
                                let mut has_eq_low = false;
                                let mut has_eq_mid = false;

                                for command in &mut new_commands {
                                    match command {
                                        Command::SetClipGain(scg) => {
                                            if let Some(cid) = clip_id
                                                && scg.clip == cid
                                                && let Ok(gain_db) =
                                                    Db::new(clip_gain_val.clamp(-120.0, 12.0))
                                            {
                                                scg.gain = gain_db;
                                                has_clip_gain = true;
                                            }
                                        }
                                        Command::SetTrackParam(stp) => {
                                            if stp.track == track_id {
                                                match &mut stp.value {
                                                    TrackParam::Volume(vol) => {
                                                        if let Ok(vol_db) = Db::new(
                                                            track_volume_val.clamp(-120.0, 12.0),
                                                        ) {
                                                            *vol = vol_db;
                                                            has_volume = true;
                                                        }
                                                    }
                                                    TrackParam::Pan(pan) => {
                                                        if let Ok(pan_val) = float_core::Pan::new(
                                                            track_pan_val.clamp(-1.0, 1.0),
                                                        ) {
                                                            *pan = pan_val;
                                                            has_pan = true;
                                                        }
                                                    }
                                                    _ => {}
                                                }
                                            }
                                        }
                                        Command::SetEffectParam(sep)
                                            if Some(sep.instance) == eq_instance_id =>
                                        {
                                            if sep.param_id == "low_gain_db" {
                                                sep.value = eq_low_gain_val.clamp(-12.0, 12.0);
                                                has_eq_low = true;
                                            } else if sep.param_id == "mid_gain_db" {
                                                sep.value = eq_mid_gain_val.clamp(-12.0, 12.0);
                                                has_eq_mid = true;
                                            }
                                        }
                                        _ => {}
                                    }
                                }

                                if !has_clip_gain
                                    && let Some(cid) = clip_id
                                    && let Ok(gain_db) = Db::new(clip_gain_val.clamp(-120.0, 12.0))
                                {
                                    new_commands.push(Command::SetClipGain(SetClipGain {
                                        clip: cid,
                                        gain: gain_db,
                                    }));
                                }
                                if !has_volume
                                    && let Ok(vol_db) =
                                        Db::new(track_volume_val.clamp(-120.0, 12.0))
                                {
                                    new_commands.push(Command::SetTrackParam(SetTrackParam {
                                        track: track_id,
                                        value: TrackParam::Volume(vol_db),
                                    }));
                                }
                                if !has_pan
                                    && let Ok(pan_val) =
                                        float_core::Pan::new(track_pan_val.clamp(-1.0, 1.0))
                                {
                                    new_commands.push(Command::SetTrackParam(SetTrackParam {
                                        track: track_id,
                                        value: TrackParam::Pan(pan_val),
                                    }));
                                }

                                let eq_instance = match eq_instance_id {
                                    Some(id) => id,
                                    None => {
                                        let new_id =
                                            float_core::InstanceId::from_uuid(Uuid::new_v4());
                                        new_commands.push(Command::InsertEffect(InsertEffect {
                                            track: track_id,
                                            instance: new_id,
                                            plugin_id: "builtin:float.eq".to_owned(),
                                            at: 0,
                                        }));
                                        new_id
                                    }
                                };

                                if !has_eq_low {
                                    new_commands.push(Command::SetEffectParam(SetEffectParam {
                                        instance: eq_instance,
                                        param_id: "low_gain_db".to_owned(),
                                        value: eq_low_gain_val.clamp(-12.0, 12.0),
                                    }));
                                }
                                if !has_eq_mid {
                                    new_commands.push(Command::SetEffectParam(SetEffectParam {
                                        instance: eq_instance,
                                        param_id: "mid_gain_db".to_owned(),
                                        value: eq_mid_gain_val.clamp(-12.0, 12.0),
                                    }));
                                }
                                batch_delta.commands = new_commands;
                            }
                        }
                    }
                }
            }
        }

        // Verify routing constraints using Core policy verification
        float_core::validate_refine_routing(&parent_draft.source, &batch_delta, routing).map_err(
            |err| {
                if let float_core::CommandError::RoutingViolation(msg) = err {
                    ToolError::new(
                        ToolErrorCode::RoutingViolation,
                        format!("Routing violation: {}", msg),
                    )
                    .with_detail("parent_draft_id", json!(parent_draft_id))
                    .with_detail("routing", json!(routing))
                } else {
                    ToolError::new(ToolErrorCode::Validation, err.to_string())
                }
            },
        )?;

        // 1. Propose the refined batch
        let source = batch_delta.clone();

        let draft = self
            .service
            .propose_batch(
                batch_delta.clone(),
                float_core::ApplyContext::propose(
                    self.actor(),
                    now_timestamp(),
                    self.policy.clone(),
                )
                .inherit_lane_writes(parent_draft.lane_writes()),
            )
            .map_err(map_service_thread_error)?;

        let plan = plan_for_batch(&source, draft.structured_diff());
        let batch_delta = draft.batch().clone();
        let destructive = batch_is_destructive(&batch_delta);
        let draft_id = Uuid::new_v4();
        let now = now_millis();

        // 2. Record preference Refined for the parent draft in journal and project preference_log
        let journal_record = float_persist::JournalRecord {
            schema_version: 1,
            draft_id: parent_draft_id,
            parent_draft_id: parent_draft.parent,
            routing: parent_draft.routing,
            batch: parent_draft.batch.clone(),
            analysis_before: parent_draft.analysis_before.clone(),
            analysis_after: parent_draft.analysis_after.clone(),
            preference: PreferenceAction::Refined(routing),
            intent_ref: parent_draft.intent_ref,
            session_id: self.session_id.clone(),
            timestamp_ms: now,
        };
        if let Some(persistence) = &self.persistence {
            let _ = float_persist::append_journal_record(&persistence.project_dir, &journal_record);
        }
        if let Some(intent_ref) = parent_draft.intent_ref {
            self.cache_preference_embedding(intent_ref, now, &parent_draft);
            let _ =
                self.service
                    .record_preference(intent_ref, PreferenceAction::Refined(routing), now);
        }

        // 3. Mark the parent draft as Expired (inactive) in DraftStore
        if let Ok(mut store) = self.drafts.lock()
            && let Some(d) = store.get_mut(&parent_draft_id)
        {
            d.status = DraftStatus::Expired;
        }

        // 4. Insert the new refined draft
        self.drafts.insert(
            draft_id,
            StoredDraft {
                source,
                session_id: self.draft_owner.clone(),
                batch: batch_delta.clone(),
                base_revision: draft.base_revision(),
                destructive,
                diff: draft.structured_diff().clone(),
                created_at_ms: now,
                expires_at_ms: now.saturating_add(self.drafts.expiry_ms),
                status: DraftStatus::Pending,
                parent: Some(parent_draft_id),
                routing: Some(routing),
                intent_ref: parent_draft.intent_ref,
                analysis_before: None,
                analysis_after: None,
                semantic_embedding: None,
                action_source: self.action_source,
                execution_status: AiExecutionStatus::PreviewAvailable,
                plan,
                strength: 1.0,
                failure_reason: None,
                loss_plugins: Vec::new(),
            },
        )?;

        let proposal = ProposalResult {
            draft_id,
            base_revision: draft.base_revision().get(),
            diff: draft.structured_diff().clone(),
        };

        let comparison = self.compare_preview(draft_id, range)?;

        Ok(FxProposalResult {
            proposal,
            comparison,
        })
    }

    /// Refines every scalable command in a parent draft by one bounded strength.
    /// The resulting batch preserves command count and kinds, so normal Adjust
    /// routing validation remains the authority for whether the child is valid.
    pub fn refine_draft_strength(
        &self,
        parent_draft_id: Uuid,
        strength: f32,
        rationale_ref: Option<String>,
        use_model: bool,
    ) -> ToolResult<FxProposalResult> {
        if !strength.is_finite() || !(0.0..=1.0).contains(&strength) {
            return Err(ToolError::new(
                ToolErrorCode::Validation,
                "AI refine strength must be between 0 and 1.",
            ));
        }
        let parent = self.drafts.get(parent_draft_id)?;
        if parent.session_id != self.draft_owner && self.draft_owner != "desktop-ui" {
            return Err(not_found("draft", json!(parent_draft_id)));
        }
        let commands = parent
            .source
            .commands
            .clone()
            .into_iter()
            .map(|command| scale_plan_command(command, strength))
            .collect::<ToolResult<Vec<_>>>()?;
        let batch = Batch::new(format!("{} (refined)", parent.batch.label), commands);
        self.refine_draft(
            parent_draft_id,
            float_core::RefineRouting::Adjust,
            batch,
            rationale_ref,
            use_model,
            None,
        )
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
                )
                .with_source(self.action_source)
                .with_undo_group(self.undo_group.clone())
                .with_confirmation(self.partner_autonomy),
            )
            .map_err(map_service_thread_error)?;
        let revision = result.revision();
        self.persist_after_commit_with_commit(
            result.history_entry().get(),
            result.base_revision().get(),
            revision.get(),
        )?;
        let _ = self.drafts.mark_outdated(revision);
        Ok(CommitView::from(result))
    }

    fn build_lineage_summary(&self, draft: &StoredDraft) -> float_core::LineageSummary {
        let mut refine_count = 0;
        let mut routing_path = Vec::new();
        let mut current_parent = draft.parent;

        if let Ok(store) = self.drafts.lock() {
            while let Some(parent_id) = current_parent {
                if let Some(parent) = store.get(&parent_id) {
                    refine_count += 1;
                    if let Some(r) = parent.routing {
                        routing_path.push(r);
                    }
                    current_parent = parent.parent;
                } else {
                    break;
                }
            }
        }
        routing_path.reverse();

        let mut rejected_abandoned_count = 0;
        if let Some(intent_id) = draft.intent_ref
            && let Ok(snapshot) = self.snapshot()
            && let Some(intent) = snapshot.project().creative_intent(intent_id)
        {
            for event in intent.preference_log() {
                match event.action {
                    PreferenceAction::Rejected | PreferenceAction::Abandoned => {
                        rejected_abandoned_count += 1;
                    }
                    _ => {}
                }
            }
        }

        float_core::LineageSummary {
            refine_count,
            routing_path,
            rejected_abandoned_count,
            intent_ref: draft.intent_ref,
        }
    }

    /// Commits a non-stale safe draft for an ExecuteSafe connection.
    pub fn adopt_draft(&self, draft_id: Uuid) -> ToolResult<CommitView> {
        if matches!(
            self.policy.permission_level(),
            PermissionLevel::ReadOnly | PermissionLevel::ProposeOnly
        ) {
            return Err(ToolError::new(
                ToolErrorCode::PermissionDenied,
                "This connection has not been granted draft execution.",
            )
            .with_detail("draft_id", json!(draft_id))
            .with_hint("Use a principal granted project execution permission."));
        }
        let draft = self.drafts.get(draft_id)?;
        if draft.session_id != self.draft_owner {
            return Err(not_found("draft", json!(draft_id)));
        }
        if draft.destructive && !self.partner_autonomy {
            return Err(ToolError::new(
                ToolErrorCode::ConfirmationRequired,
                "Destructive draft adoption requires explicit approval of the exact edit.",
            )
            .with_detail("draft_id", json!(draft_id))
            .with_hint("Use request_draft_confirmation and confirm_draft with the authenticated principal's delegated authority."));
        }

        // Build refinement lineage summary
        let lineage = self.build_lineage_summary(&draft);
        let timestamp = now_timestamp();
        let now = timestamp.get();

        // Write Adopted preference to the refinement journal
        let journal_record = float_persist::JournalRecord {
            schema_version: 1,
            draft_id,
            parent_draft_id: draft.parent,
            routing: draft.routing,
            batch: draft.batch.clone(),
            analysis_before: draft.analysis_before.clone(),
            analysis_after: draft.analysis_after.clone(),
            preference: PreferenceAction::Adopted,
            intent_ref: draft.intent_ref,
            session_id: draft.session_id.clone(),
            timestamp_ms: now,
        };
        if let Some(persistence) = &self.persistence {
            let _ = float_persist::append_journal_record(&persistence.project_dir, &journal_record);
        }

        if let Some(intent_ref) = draft.intent_ref {
            self.cache_preference_embedding(intent_ref, now, &draft);
        }

        if let Ok(mut store) = self.drafts.lock()
            && let Some(stored) = store.get_mut(&draft_id)
        {
            stored.execution_status = AiExecutionStatus::Applying;
        }
        self.drafts.notify();
        let result = self.service.apply_batch_at_revision(
            draft.batch.clone(),
            draft.base_revision,
            float_core::ApplyContext::execute(
                self.actor(),
                timestamp,
                if self.partner_autonomy {
                    self.policy.clone()
                } else {
                    CommandPolicy::for_level(PermissionLevel::ExecuteSafe, DEFAULT_MAX_BATCH_SIZE)
                        .with_history_budget(DEFAULT_MAX_HISTORY_SIZE)
                },
            )
            .frozen(draft.lane_writes())
            .with_source(draft.action_source)
            .with_lineage_summary(Some(lineage))
            .with_undo_group(self.undo_group.clone())
            .with_confirmation(self.partner_autonomy),
        );
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                let mapped = map_service_thread_error(error);
                let outdated = mapped.code() == ToolErrorCode::StaleDraft;
                if let Ok(mut store) = self.drafts.lock()
                    && let Some(stored) = store.get_mut(&draft_id)
                {
                    stored.status = if outdated {
                        DraftStatus::Outdated
                    } else {
                        DraftStatus::Failed
                    };
                    stored.execution_status = if outdated {
                        AiExecutionStatus::Outdated
                    } else {
                        AiExecutionStatus::Failed
                    };
                    stored.failure_reason = (!outdated).then(|| mapped.to_string());
                }
                self.drafts.notify();
                return Err(mapped);
            }
        };
        let revision = result.revision();
        self.drafts.lock()?.remove(&draft_id);
        self.drafts.notify();
        self.persist_after_commit_with_commit(
            result.history_entry().get(),
            result.base_revision().get(),
            revision.get(),
        )?;
        let _ = self.drafts.mark_outdated(revision);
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
        let draft = self.drafts.get(draft_id)?;
        if draft.destructive && !confirmed {
            return Err(ToolError::new(
                ToolErrorCode::ConfirmationRequired,
                "The irreversible proposal was not explicitly approved.",
            )
            .with_detail("draft_id", json!(draft_id)));
        }
        // Adopting an unwarned proposal accepts the edit, not a loss the card never
        // showed. Only a warned proposal's adoption approves losing plug-in state; a
        // loss discovered at adoption turns the proposal into a warned one below.
        let confirmed = confirmed && draft.destructive;
        let policy_level = if confirmed {
            PermissionLevel::ExecuteDestructiveRequiresConfirm
        } else {
            PermissionLevel::ExecuteSafe
        };

        // Build refinement lineage summary
        let lineage = self.build_lineage_summary(&draft);
        let timestamp = now_timestamp();
        let now = timestamp.get();

        // Write Adopted preference to the refinement journal
        let journal_record = float_persist::JournalRecord {
            schema_version: 1,
            draft_id,
            parent_draft_id: draft.parent,
            routing: draft.routing,
            batch: draft.batch.clone(),
            analysis_before: draft.analysis_before.clone(),
            analysis_after: draft.analysis_after.clone(),
            preference: PreferenceAction::Adopted,
            intent_ref: draft.intent_ref,
            session_id: draft.session_id.clone(),
            timestamp_ms: now,
        };
        if let Some(persistence) = &self.persistence {
            let _ = float_persist::append_journal_record(&persistence.project_dir, &journal_record);
        }

        if let Some(intent_ref) = draft.intent_ref {
            self.cache_preference_embedding(intent_ref, now, &draft);
        }

        if let Ok(mut store) = self.drafts.lock()
            && let Some(stored) = store.get_mut(&draft_id)
        {
            stored.execution_status = AiExecutionStatus::Applying;
        }
        self.drafts.notify();
        let result = self.service.apply_batch_at_revision(
            draft.batch.clone(),
            draft.base_revision,
            float_core::ApplyContext::execute(
                Actor::AI {
                    session_id: draft.session_id.clone(),
                },
                timestamp,
                CommandPolicy::for_level(policy_level, DEFAULT_MAX_BATCH_SIZE)
                    .with_history_budget(DEFAULT_MAX_HISTORY_SIZE),
            )
            .frozen(draft.lane_writes())
            .with_source(draft.action_source)
            .with_undo_group(self.undo_group.clone())
            .with_confirmation(confirmed)
            .with_lineage_summary(Some(lineage)),
        );
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                let mapped = map_service_thread_error(error);
                let outdated = mapped.code() == ToolErrorCode::StaleDraft;
                if !confirmed && mapped.code() == ToolErrorCode::ConfirmationRequired {
                    // Keep the proposal and show the loss on its card; the next
                    // adoption of the warned card is the informed approval.
                    if let Ok(mut store) = self.drafts.lock()
                        && let Some(stored) = store.get_mut(&draft_id)
                    {
                        stored.destructive = true;
                        stored.execution_status = AiExecutionStatus::PreviewAvailable;
                        stored.loss_plugins = mapped
                            .details()
                            .get("unavailable_plugins")
                            .and_then(Value::as_array)
                            .map(|names| {
                                names
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .map(str::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();
                    }
                    self.drafts.notify();
                    return Err(mapped);
                }
                if let Ok(mut store) = self.drafts.lock()
                    && let Some(stored) = store.get_mut(&draft_id)
                {
                    stored.status = if outdated {
                        DraftStatus::Outdated
                    } else {
                        DraftStatus::Failed
                    };
                    stored.execution_status = if outdated {
                        AiExecutionStatus::Outdated
                    } else {
                        AiExecutionStatus::Failed
                    };
                    stored.failure_reason = (!outdated).then(|| mapped.to_string());
                }
                self.drafts.notify();
                return Err(mapped);
            }
        };
        let revision = result.revision();
        self.drafts.lock()?.remove(&draft_id);
        self.drafts.notify();
        self.persist_after_commit_with_commit(
            result.history_entry().get(),
            result.base_revision().get(),
            revision.get(),
        )?;
        let _ = self.drafts.mark_outdated(revision);
        Ok(CommitView::from(result))
    }

    fn check_and_process_expired_drafts(&self) -> ToolResult<()> {
        let now = now_millis();
        let mut expired_drafts = Vec::new();

        if let Ok(mut store) = self.drafts.lock() {
            for (draft_id, draft) in store.iter_mut() {
                if draft.status == DraftStatus::Pending && draft.expires_at_ms <= now {
                    draft.status = DraftStatus::Expired;
                    expired_drafts.push((*draft_id, draft.clone()));
                }
            }
        }

        let any_expired = !expired_drafts.is_empty();
        for (draft_id, draft) in expired_drafts {
            let journal_record = float_persist::JournalRecord {
                schema_version: 1,
                draft_id,
                parent_draft_id: draft.parent,
                routing: draft.routing,
                batch: draft.batch.clone(),
                analysis_before: draft.analysis_before.clone(),
                analysis_after: draft.analysis_after.clone(),
                preference: PreferenceAction::Abandoned,
                intent_ref: draft.intent_ref,
                session_id: draft.session_id.clone(),
                timestamp_ms: now,
            };
            if let Some(persistence) = &self.persistence {
                let _ =
                    float_persist::append_journal_record(&persistence.project_dir, &journal_record);
            }
            if let Some(intent_ref) = draft.intent_ref {
                self.cache_preference_embedding(intent_ref, now, &draft);
                let _ = self.service.record_preference(
                    intent_ref,
                    float_core::PreferenceAction::Abandoned,
                    now,
                );
            }
        }

        if any_expired {
            self.drafts.notify();
        }

        Ok(())
    }

    /// Discards expired or inactive connection-owned proposals.
    pub fn clean_inactive_drafts(&self) -> ToolResult<usize> {
        let _ = self.check_and_process_expired_drafts();
        self.drafts.clean_inactive()
    }

    /// Lists all process-wide pending proposals for the trusted desktop UI.
    pub fn list_drafts(&self) -> ToolResult<Vec<DraftView>> {
        let _ = self.check_and_process_expired_drafts();
        let current_revision = self.snapshot()?.revision();
        let _ = self.drafts.mark_outdated(current_revision)?;
        self.drafts.list()
    }

    /// Returns the source batch for a connection-owned pending draft.
    ///
    /// Trusted desktop refinement uses this to constrain model output to the
    /// exact parent commands before normal refine routing validation runs.
    pub fn draft_source_batch(&self, draft_id: Uuid) -> ToolResult<Batch> {
        Ok(self.owned_draft(draft_id)?.source)
    }
    pub(crate) fn confirmation_batch(&self, id: Uuid) -> ToolResult<Batch> {
        Ok(self.owned_draft(id)?.batch)
    }
    fn owned_draft(&self, draft_id: Uuid) -> ToolResult<StoredDraft> {
        let draft = self.drafts.get(draft_id)?;
        if draft.session_id != self.draft_owner && self.draft_owner != "desktop-ui" {
            return Err(not_found("draft", json!(draft_id)));
        }
        Ok(draft)
    }

    /// Creates a newly validated child draft from selected plan steps and strength.
    pub fn edit_draft_plan(
        &self,
        draft_id: Uuid,
        enabled_command_indices: Vec<usize>,
        strength: f32,
    ) -> ToolResult<ProposalResult> {
        let parent = self.drafts.get(draft_id)?;
        if parent.session_id != self.draft_owner && self.draft_owner != "desktop-ui" {
            return Err(not_found("draft", json!(draft_id)));
        }
        let current_revision = self.snapshot()?.revision();
        if parent.base_revision != current_revision {
            let _ = self.drafts.mark_outdated(current_revision);
            return Err(ToolError::new(
                ToolErrorCode::StaleDraft,
                "The AI plan changed after this draft was created.",
            )
            .with_detail("draft_id", json!(draft_id))
            .with_detail("base_revision", json!(parent.base_revision.get()))
            .with_detail("current_revision", json!(current_revision.get()))
            .with_hint("Retry the plan before editing its steps or strength."));
        }
        if !strength.is_finite() || !(0.0..=1.0).contains(&strength) {
            return Err(ToolError::new(
                ToolErrorCode::Validation,
                "AI plan strength must be between 0 and 1.",
            ));
        }
        let mut indices = enabled_command_indices;
        indices.sort_unstable();
        indices.dedup();
        if indices.is_empty()
            || indices
                .iter()
                .any(|index| *index >= parent.source.commands.len())
        {
            return Err(ToolError::new(
                ToolErrorCode::Validation,
                "The edited AI plan must contain valid enabled steps.",
            ));
        }
        let mut closure: BTreeSet<usize> = indices.into_iter().collect();
        let mut pending: Vec<usize> = closure.iter().copied().collect();
        while let Some(index) = pending.pop() {
            let step = parent
                .plan
                .iter()
                .find(|step| step.command_index == index)
                .ok_or_else(|| {
                    ToolError::new(
                        ToolErrorCode::Validation,
                        "The draft plan has an unresolved command step.",
                    )
                })?;
            for required in &step.requires_command_indices {
                if *required >= parent.source.commands.len() {
                    return Err(ToolError::new(
                        ToolErrorCode::Internal,
                        "A draft dependency references an invalid command.",
                    ));
                }
                if closure.insert(*required) {
                    pending.push(*required);
                }
            }
        }
        let mut commands = Vec::with_capacity(closure.len());
        for index in closure {
            commands.push(scale_plan_command(
                parent.source.commands[index].clone(),
                strength,
            )?);
        }
        let batch = Batch::new(format!("{} (edited)", parent.batch.label), commands);
        let proposal =
            self.propose_commands_inner(batch, parent.intent_ref, None, parent.lane_writes())?;
        if let Ok(mut store) = self.drafts.lock() {
            if let Some(parent) = store.get_mut(&draft_id) {
                parent.status = DraftStatus::Cancelled;
                parent.execution_status = AiExecutionStatus::Cancelled;
            }
            if let Some(child) = store.get_mut(&proposal.draft_id) {
                child.parent = Some(draft_id);
                child.strength = strength;
                child.action_source = parent.action_source;
            }
        }
        self.drafts.notify();
        Ok(proposal)
    }

    /// Rebuilds a draft against the current project snapshot after failure or staleness.
    pub fn retry_draft(&self, draft_id: Uuid) -> ToolResult<ProposalResult> {
        let parent = {
            let store = self.drafts.lock()?;
            store
                .get(&draft_id)
                .cloned()
                .ok_or_else(|| not_found("draft", json!(draft_id)))?
        };
        if parent.session_id != self.draft_owner && self.draft_owner != "desktop-ui" {
            return Err(not_found("draft", json!(draft_id)));
        }
        let proposal = self.propose_commands(parent.source.clone(), parent.intent_ref)?;
        if let Ok(mut store) = self.drafts.lock()
            && let Some(child) = store.get_mut(&proposal.draft_id)
        {
            child.parent = Some(draft_id);
            child.strength = parent.strength;
            child.action_source = parent.action_source;
        }
        self.drafts.notify();
        Ok(proposal)
    }

    /// Cancels a pending draft without applying any part of its command batch.
    pub fn cancel_draft(&self, draft_id: Uuid) -> ToolResult<RejectDraftResult> {
        let mut drafts = self.drafts.lock()?;
        let draft = drafts
            .get_mut(&draft_id)
            .ok_or_else(|| not_found("draft", json!(draft_id)))?;
        if draft.session_id != self.draft_owner && self.draft_owner != "desktop-ui" {
            return Err(not_found("draft", json!(draft_id)));
        }
        if draft.status != DraftStatus::Pending {
            return Err(ToolError::new(
                ToolErrorCode::Validation,
                "Only a pending AI plan can be cancelled.",
            ));
        }
        draft.status = DraftStatus::Cancelled;
        draft.execution_status = AiExecutionStatus::Cancelled;
        drop(drafts);
        self.drafts.notify();
        Ok(RejectDraftResult {
            draft_id,
            rejected: true,
        })
    }

    /// Discards one connection-owned proposal.
    pub fn reject_draft(&self, draft_id: Uuid) -> ToolResult<RejectDraftResult> {
        let mut drafts = self.drafts.lock()?;
        let draft = drafts
            .get_mut(&draft_id)
            .ok_or_else(|| not_found("draft", json!(draft_id)))?;
        if draft.session_id != self.draft_owner {
            return Err(not_found("draft", json!(draft_id)));
        }
        draft.status = DraftStatus::Rejected;

        let now = now_millis();
        let journal_record = float_persist::JournalRecord {
            schema_version: 1,
            draft_id,
            parent_draft_id: draft.parent,
            routing: draft.routing,
            batch: draft.batch.clone(),
            analysis_before: draft.analysis_before.clone(),
            analysis_after: draft.analysis_after.clone(),
            preference: PreferenceAction::Rejected,
            intent_ref: draft.intent_ref,
            session_id: draft.session_id.clone(),
            timestamp_ms: now,
        };
        if let Some(persistence) = &self.persistence {
            let _ = float_persist::append_journal_record(&persistence.project_dir, &journal_record);
        }
        if let Some(intent_ref) = draft.intent_ref {
            self.cache_preference_embedding(intent_ref, now, draft);
            let _ = self
                .service
                .record_preference(intent_ref, PreferenceAction::Rejected, now);
        }

        drop(drafts);
        self.drafts.notify();
        Ok(RejectDraftResult {
            draft_id,
            rejected: true,
        })
    }

    /// Discards any pending proposal after a trusted UI decision.
    pub fn reject_draft_from_trusted_ui(&self, draft_id: Uuid) -> ToolResult<RejectDraftResult> {
        let mut drafts = self.drafts.lock()?;
        let Some(draft) = drafts.get_mut(&draft_id) else {
            return Err(not_found("draft", json!(draft_id)));
        };
        draft.status = DraftStatus::Rejected;

        let now = now_millis();
        let journal_record = float_persist::JournalRecord {
            schema_version: 1,
            draft_id,
            parent_draft_id: draft.parent,
            routing: draft.routing,
            batch: draft.batch.clone(),
            analysis_before: draft.analysis_before.clone(),
            analysis_after: draft.analysis_after.clone(),
            preference: PreferenceAction::Rejected,
            intent_ref: draft.intent_ref,
            session_id: draft.session_id.clone(),
            timestamp_ms: now,
        };
        if let Some(persistence) = &self.persistence {
            let _ = float_persist::append_journal_record(&persistence.project_dir, &journal_record);
        }
        if let Some(intent_ref) = draft.intent_ref {
            self.cache_preference_embedding(intent_ref, now, draft);
            let _ = self
                .service
                .record_preference(intent_ref, PreferenceAction::Rejected, now);
        }

        drop(drafts);
        self.drafts.notify();
        Ok(RejectDraftResult {
            draft_id,
            rejected: true,
        })
    }

    /// Starts the runtime transport without creating a project Command.
    pub fn transport_play(&self) -> ToolResult<TransportStateView> {
        let transport = self.service.transport();
        if !transport.play() {
            return Err(ToolError::new(
                ToolErrorCode::NotAvailable,
                "Playback is temporarily unavailable during audio recording, project handoff or plug-in state save",
            ));
        }
        Ok(TransportStateView::from_transport(&transport))
    }

    /// Atomically toggles play/stop, acknowledging Space unchanged during audio capture.
    pub fn transport_toggle(&self) -> ToolResult<TransportStateView> {
        let transport = self.service.transport();
        if transport.toggle_play().is_none() {
            return Err(ToolError::new(
                ToolErrorCode::NotAvailable,
                "Playback is temporarily unavailable while a project handoff or plug-in state save is in progress",
            ));
        }
        Ok(TransportStateView::from_transport(&transport))
    }

    /// Stops the runtime transport without creating a project Command.
    pub fn transport_stop(&self) -> ToolResult<TransportStateView> {
        let transport = self.service.transport();
        if !transport.try_stop() {
            return Err(ToolError::new(
                ToolErrorCode::NotAvailable,
                "Stop audio recording before stopping playback",
            ));
        }
        Ok(TransportStateView::from_transport(&transport))
    }

    /// Seeks the runtime transport to an absolute project sample.
    pub fn transport_seek(&self, sample: u64) -> ToolResult<TransportStateView> {
        let transport = self.service.transport();
        if !transport.seek(sample) {
            return Err(ToolError::new(
                ToolErrorCode::NotAvailable,
                "Seeking is temporarily unavailable during audio recording or project handoff",
            ));
        }
        Ok(TransportStateView::from_transport(&transport))
    }

    /// Commits and activates the persisted project transport loop region.
    pub fn transport_set_loop(
        &self,
        enabled: bool,
        start_sample: u64,
        end_sample: u64,
    ) -> ToolResult<TransportStateView> {
        self.execute_commands(Batch::new(
            "Set cycle region",
            vec![Command::SetLoopRegion(SetLoopRegion {
                enabled,
                start_sample,
                end_sample,
            })],
        ))?;
        let transport = self.service.transport();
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
            max_batch_size: self.policy.max_batch_size(),
            max_history_size: self.policy.max_history_size(),
            allowed_command_kinds,
            availability,
            action_registry: float_core::action_registry(),
            supported_analysis_kinds: vec![
                AnalysisKind::Full,
                AnalysisKind::Loudness,
                AnalysisKind::Spectrum,
                AnalysisKind::Diagnostics,
                AnalysisKind::Embedding,
            ],
            semantic_available: self.semantic.is_some(),
            plugin_health: plugin_health_views(self.snapshot()?.plugin_health()),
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

    /// Calculates partner validation metrics from the refinement journal.
    pub fn get_partner_metrics(&self) -> ToolResult<PartnerMetrics> {
        let Some(persistence) = &self.persistence else {
            return Ok(PartnerMetrics::default());
        };
        Ok(calculate_partner_metrics(&persistence.project_dir))
    }

    fn actor(&self) -> Actor {
        Actor::AI {
            session_id: self.session_id.clone(),
        }
    }

    pub(crate) fn snapshot(&self) -> ToolResult<float_engine::EngineSnapshot> {
        self.service.snapshot().map_err(map_service_thread_error)
    }

    fn draft_project_from_snapshot(
        &self,
        snapshot: &float_engine::EngineSnapshot,
        batch: Batch,
        policy: CommandPolicy,
    ) -> ToolResult<Project> {
        let context = float_core::ApplyContext::propose(self.actor(), now_timestamp(), policy);
        let mut bus =
            float_core::CommandBus::with_revision(snapshot.project().clone(), snapshot.revision());
        match bus.apply_batch(batch, context).map_err(map_command_error)? {
            float_core::ApplyBatchResult::Proposed(draft) => Ok(draft.project().clone()),
            float_core::ApplyBatchResult::Committed(_) => Err(ToolError::new(
                ToolErrorCode::Internal,
                "A detached analysis unexpectedly committed project changes.",
            )),
        }
    }

    fn persist_after_commit(&self) -> ToolResult<()> {
        self.persist_after_commit_with_commit_details(None)
    }

    fn persist_after_commit_with_commit(
        &self,
        history_entry_id: u64,
        before_revision: u64,
        after_revision: u64,
    ) -> ToolResult<()> {
        self.persist_after_commit_with_commit_details(Some((
            history_entry_id,
            before_revision,
            after_revision,
        )))
    }

    fn persist_after_commit_with_commit_details(
        &self,
        commit: Option<(u64, u64, u64)>,
    ) -> ToolResult<()> {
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
                let mut tool_error = ToolError::new(
                    ToolErrorCode::PersistenceFailed,
                    "The command committed, but the project save failed.",
                )
                .with_detail("commit_applied", json!(true))
                .with_detail("reason", json!(error.to_string()));
                if let Some((entry_id, before, after)) = commit {
                    tool_error = tool_error
                        .with_detail("history_entry_id", json!(entry_id))
                        .with_detail("before_revision", json!(before))
                        .with_detail("after_revision", json!(after));
                }
                tool_error.with_hint("Retry save_project after resolving project storage access; do not repeat the edit.")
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
    /// Ordered anchored meter sections.
    pub meter_segments: Vec<MeterSegment>,
    /// Project meter.
    pub time_signature: TimeSignatureView,
    /// Output groups and their members.
    pub track_groups: Vec<float_core::TrackOutputGroup>,
    /// Track summaries with untrusted names isolated as data.
    pub tracks: Vec<TrackSummary>,
    /// Runtime plug-in health keyed by effect instance.
    pub plugin_health: Vec<PluginHealthView>,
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
    /// Runtime health for effects on this track.
    pub plugin_health: Vec<PluginHealthView>,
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
    /// Pitch bend sensitivity in semitones.
    pub pitch_bend_range: u8,
    /// Ordered effect chain.
    pub effects: Vec<float_core::EffectInstance>,
    /// Runtime health for effects on this track.
    pub plugin_health: Vec<PluginHealthView>,
    /// Persisted automation lanes, including orphaned lanes.
    pub automation: Vec<float_core::AutomationLane>,
    /// Ordered clip state.
    pub clips: Vec<ClipDetail>,
}

/// Serializable sandbox plug-in health classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginHealthStatus {
    /// Child process heartbeat is fresh.
    Available,
    /// RT has bypassed the child after deadline misses, but a later poll may recover.
    BypassedUnhealthy,
    /// Child process exited unexpectedly or stopped heartbeating while still alive.
    Crashed,
    /// The plug-in could not be instantiated or is missing from the host environment.
    Unavailable,
    /// The engine deliberately closed the instance.
    IntentionallyClosed,
}

/// Health for one effect instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PluginHealthView {
    /// Stable effect instance identifier.
    pub instance_id: String,
    /// Controlled health status.
    pub status: PluginHealthStatus,
    /// Stable diagnostic code; never includes plugin stderr or filesystem paths.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Whether the plugin's latency is clamped because it exceeds MAX_SANDBOX_LATENCY_SAMPLES.
    #[serde(default)]
    pub latency_clamped: bool,
    /// The raw (unclamped) latency reported by the plugin.
    #[serde(default)]
    pub raw_latency: u32,
    /// Whether both Linux sandbox mappings are locked, if a transport exists.
    #[cfg(target_os = "linux")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport_locked: Option<bool>,
    /// Lifetime sandbox output misses. Compare deltas across the measured interval.
    #[serde(default)]
    pub underruns: u64,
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
    /// Optional non-destructive edge bounds and repeat grid in extent units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region_window: Option<float_core::RegionWindow>,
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
    /// Concrete UI, keyboard, MIDI, AI, MCP, or macro entry point.
    pub source: ActionSource,
    /// Stable Action Registry identifier.
    pub action_id: ActionId,
    /// Concrete label shown by Undo.
    pub undo_label: String,
    /// Agent run whose edits undo together with this entry, when any.
    #[serde(default)]
    pub undo_group: Option<float_core::UndoGroup>,
    /// Revision snapshot validated before the transaction.
    pub base_snapshot_id: String,
    /// Revision snapshot produced by the transaction.
    pub resulting_snapshot_id: String,
}

/// Compact structured diff counts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiffSummary {
    /// Number of ordered changes.
    pub change_count: usize,
    /// Number of materially affected entities.
    pub affected_entities: usize,
    /// Legacy count of selected removal effects; not the total removals or an approval criterion.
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
    /// Whether this proposal cannot be fully reversed by CommandBus Undo.
    pub destructive: bool,
    /// Complete proposed structured change.
    pub diff: StructuredDiff,
    /// Creation time as Unix milliseconds.
    pub created_at_ms: i64,
    /// Automatic expiry time as Unix milliseconds.
    pub expires_at_ms: i64,
    /// Lifecycle state retained for UI cleanup.
    pub status: DraftStatus,
    /// Parent draft identifier if refined.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<Uuid>,
    /// Refinement routing type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing: Option<float_core::RefineRouting>,
    /// Associated creative intent reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent_ref: Option<float_core::CreativeIntentId>,
    /// Project analysis snapshot before this proposal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis_before: Option<float_dsp::AnalysisSummary>,
    /// Project analysis snapshot after this proposal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub analysis_after: Option<float_dsp::AnalysisSummary>,
    /// Embedding-space dispersion summary. Raw coordinates are intentionally hidden.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_distance: Option<SemanticDistanceSummary>,
    /// Detailed execution progress, separate from retained draft lifecycle.
    #[serde(default)]
    pub execution_status: AiExecutionStatus,
    /// Editable plan steps mapped to command indices.
    #[serde(default)]
    pub plan: Vec<AiPlanStep>,
    /// Plain-language target summary derived from the structured diff.
    #[serde(default)]
    pub scope_summary: String,
    /// Requested relative edit strength from 0.0 through 1.0.
    #[serde(default = "default_plan_strength")]
    pub strength: f32,
    /// Controlled failure detail when lifecycle or execution failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_reason: Option<String>,
    /// Plug-ins whose live state this proposal cannot preserve.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loss_plugins: Vec<String>,
}

/// One editable AI plan item, mapped to one command in the stored batch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AiPlanStep {
    /// Stable zero-based command index used by prune requests.
    pub command_index: usize,
    /// Registry action identifier for this command.
    pub action_id: ActionId,
    /// Result-oriented user-visible step label.
    pub label: String,
    /// Earlier command indices whose created entities this command references.
    #[serde(default)]
    pub requires_command_indices: Vec<usize>,
    /// Whether the step is included in the current draft.
    pub enabled: bool,
}

/// Detailed AI execution progress.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AiExecutionStatus {
    /// Waiting for work to begin.
    Queued,
    /// Resolving target and preconditions.
    Preparing,
    /// Building and validating the edit.
    Processing,
    /// Validated preview and plan are available.
    #[default]
    PreviewAvailable,
    /// Atomic commit is in progress.
    Applying,
    /// Atomic commit completed.
    Applied,
    /// No edit was committed because execution failed.
    Failed,
    /// Cancelled before commit.
    Cancelled,
    /// Base snapshot no longer matches current project state.
    Outdated,
}

/// Embedding-space proposal spacing without exposing coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SemanticDistanceSummary {
    /// Distance to the closest other embedded proposal, when available.
    pub nearest_distance: Option<f32>,
}

/// Draft lifecycle state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DraftStatus {
    /// Available for preview or adoption.
    Pending,
    /// Adopted through a policy-approved path.
    Adopted,
    /// Explicitly rejected.
    Rejected,
    /// Expired before adoption.
    Expired,
    /// A newer project revision invalidated this pending plan.
    Outdated,
    /// Planning or execution failed without a partial commit.
    Failed,
    /// Explicitly cancelled before commit.
    Cancelled,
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
    /// Source-aware result shared by UI, AI, and external automation.
    pub action: ActionResult,
}

/// Source-aware result of one atomic project action.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ActionResult {
    /// Stable identifier for this committed transaction.
    pub transaction_id: String,
    /// Stable registry or composite action identifier.
    pub action_id: ActionId,
    /// Concrete request entry point.
    pub source: ActionSource,
    /// Revision snapshot validated before execution.
    pub base_snapshot_id: String,
    /// Revision snapshot produced by execution.
    pub resulting_snapshot_id: String,
    /// Unique entities changed by the structured diff.
    pub changed_entities: Vec<float_core::DiffTarget>,
    /// Concrete label shown by Undo.
    pub undo_label: String,
    /// Controlled warnings generated during execution.
    pub warnings: Vec<String>,
}

impl From<float_core::CommitResult> for CommitView {
    fn from(value: float_core::CommitResult) -> Self {
        let mut changed_entities = Vec::new();
        for change in value.structured_diff().changes() {
            if !changed_entities.contains(&change.target) {
                changed_entities.push(change.target);
            }
        }
        let action = ActionResult {
            transaction_id: value.history_entry().get().to_string(),
            action_id: value.action_id().clone(),
            source: value.source(),
            base_snapshot_id: value.base_revision().get().to_string(),
            resulting_snapshot_id: value.revision().get().to_string(),
            changed_entities,
            undo_label: value.undo_label().to_owned(),
            warnings: Vec::new(),
        };
        Self {
            revision: value.revision().get(),
            history_entry_id: value.history_entry(),
            diff: value.structured_diff().clone(),
            action,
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
    /// Whether stopped plug-in state acquisition temporarily reserves transport.
    #[serde(default)]
    pub plugin_state_capture_active: bool,
    /// Current absolute project sample.
    pub position_sample: u64,
    /// Whether loop playback is enabled.
    pub loop_enabled: bool,
    /// Loop start sample.
    pub loop_start: u64,
    /// Loop end sample.
    pub loop_end: u64,
    /// Whether discontinuous playback starts chase active MIDI notes.
    pub note_chase_enabled: bool,
}

impl TransportStateView {
    fn from_transport(transport: &float_engine::TransportControl) -> Self {
        Self {
            playing: transport.is_playing(),
            plugin_state_capture_active: transport.plugin_state_capture_active(),
            position_sample: transport.position(),
            loop_enabled: transport.loop_enabled(),
            loop_start: transport.loop_start(),
            loop_end: transport.loop_end(),
            note_chase_enabled: transport.note_chase_enabled(),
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
    /// Maximum commands and affected entities in one atomic edit.
    #[serde(default)]
    pub max_batch_size: usize,
    /// Maximum aggregate commands and affected entities in one Undo group.
    #[serde(default)]
    pub max_history_size: usize,
    /// Command kinds published to the client.
    pub allowed_command_kinds: Vec<CommandKind>,
    /// Full catalog, including Planned kinds hidden from command schemas.
    pub availability: Vec<CommandCapability>,
    /// Shared Action Registry metadata used by AI, MCP, generated UI, and help.
    #[serde(default)]
    pub action_registry: Vec<float_core::ActionDefinition>,
    /// DSP analysis kinds supported by this build.
    pub supported_analysis_kinds: Vec<AnalysisKind>,
    /// Whether this Tool API instance has an ML worker supervisor attached.
    pub semantic_available: bool,
    /// Current runtime plug-in health keyed by effect instance.
    pub plugin_health: Vec<PluginHealthView>,
}

/// Sample range used by analysis and previews.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SampleRange {
    /// First project sample.
    pub start_sample: u64,
    /// Exclusive end project sample.
    pub end_sample: u64,
}

/// Structured analysis target. Project strings never occur in this selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AnalysisTarget {
    /// One clip's resolved timeline extent.
    Clip {
        /// Stable clip identifier.
        clip_id: ClipId,
    },
    /// The full resolved span of one track.
    Track {
        /// Stable track identifier.
        track_id: TrackId,
    },
    /// An explicit project sample range.
    Range {
        /// Explicit interval.
        range: SampleRange,
    },
}

/// Similarity search result. Coordinates are never exposed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SemanticSearchResult {
    /// Whether an ML worker embedding was available.
    pub semantic_available: bool,
    /// Ranked nearest candidates.
    pub matches: Vec<SemanticSearchMatch>,
}

/// One similarity candidate described by a project selector and distance only.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SemanticSearchMatch {
    /// Candidate target.
    pub target: AnalysisTarget,
    /// Embedding-space distance; lower means nearer.
    pub distance: f32,
}

/// Proposal spacing result. Diffs remain the user-visible explanation facts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SemanticDiversifyResult {
    /// Whether an ML worker embedding was available.
    pub semantic_available: bool,
    /// Per-proposal spacing summaries.
    pub proposals: Vec<SemanticProposalDistance>,
}

/// One proposal's distance from its nearest sibling plus its structured diff.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SemanticProposalDistance {
    /// Draft identifier.
    pub draft_id: Uuid,
    /// Distance to the closest other embedded proposal, when available.
    pub nearest_distance: Option<f32>,
    /// StructuredDiff remains the explainable product-facing description.
    pub diff: StructuredDiff,
}

/// Preference-derived intent vector estimate. The vector itself remains internal.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct IntentVectorEstimate {
    /// Intent identifier.
    pub intent: float_core::CreativeIntentId,
    /// Whether an ML worker embedding was available.
    pub semantic_available: bool,
    /// Content-addressed reference for the internal vector, if estimated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vector_ref: Option<float_core::StateBlobRef>,
    /// Number of preference events used for weighting.
    pub preference_events: usize,
    /// Bounded confidence score derived from preference evidence.
    pub confidence: f32,
}

/// Structured grounding bundle for external Fx proposal.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FxProposalContext {
    /// Requested scope.
    pub scope: IntentScope,
    /// Resolved render interval.
    pub range: SampleRange,
    /// Preview fidelity for the current measurement.
    pub fidelity: PreviewFidelity,
    /// Current numeric DSP measurement.
    pub current_measurement: AnalysisSummary,
    /// Built-in Fx and parameter metadata available for proposals.
    pub applicable_fx: Vec<FxPluginMetadata>,
    /// Relevant untrusted creative intents as structured data.
    pub related_intents: Vec<CreativeIntent>,
    /// Trusted bundled examples.
    pub few_shot: Vec<FxFewShotExample>,
    /// Optional parent draft measurements if this is a refinement context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_draft_analysis: Option<float_dsp::AnalysisSummary>,
}

/// Built-in effect metadata exposed to proposal clients.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FxPluginMetadata {
    /// Command plugin id, for example `builtin:float.eq`.
    pub plugin_id: String,
    /// Stable display name.
    pub name: String,
    /// Editable parameters.
    pub parameters: Vec<FxParameterInfo>,
}

/// One effect parameter contract.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FxParameterInfo {
    /// Stable parameter id used by SetEffectParam.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Unit label.
    pub unit: String,
    /// Inclusive minimum in display domain.
    pub minimum: f64,
    /// Inclusive maximum in display domain.
    pub maximum: f64,
    /// Default value in display domain.
    pub default_value: f64,
    /// Controlled parameter description from bundled metadata.
    pub description: String,
}

/// Trusted in-context example for an external model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FxFewShotExample {
    /// Trusted example intent text.
    pub intent_text: String,
    /// Numeric measurement features before the example action.
    pub measurement: FxMeasurementFeatures,
    /// Effect commands represented without instance-specific UUIDs.
    pub chain: Vec<FxExampleCommand>,
}

/// Compact numeric DSP feature subset used by few-shot examples.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FxMeasurementFeatures {
    /// Integrated LUFS.
    pub integrated_lufs: Option<f64>,
    /// Maximum short-term LUFS.
    pub short_term_lufs: Option<f64>,
    /// True peak dBTP.
    pub true_peak_dbtp: f64,
    /// Five-band energy in dB.
    pub band_energy_db: [f64; 5],
    /// Spectral centroid in Hz.
    pub spectral_centroid_hz: f64,
    /// Crest factor in dB.
    pub crest_factor_db: f64,
    /// Fraction of frames inside detected silence ranges.
    pub silence_ratio: f64,
    /// Number of clipping ranges.
    pub clip_count: usize,
}

/// UUID-free effect action used in trusted examples.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FxExampleCommand {
    /// Insert a plug-in at a chain index.
    InsertEffect {
        /// Command plugin id.
        plugin_id: String,
        /// Chain index.
        at: usize,
    },
    /// Set one parameter on the most recently inserted effect with matching plugin id.
    SetParam {
        /// Command plugin id.
        plugin_id: String,
        /// Parameter id.
        param_id: String,
        /// Display-domain value.
        value: f64,
    },
}

/// Fx proposal request accepted from an external AI.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FxChainProposal {
    /// Effect-only command batch.
    pub batch: Batch,
    /// Range used for immediate before/after comparison.
    pub preview_range: SampleRange,
    /// Associated creative intent reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent_ref: Option<float_core::CreativeIntentId>,
    /// Whether to refine/populate parameters using the audio-to-parameter model.
    #[serde(default)]
    pub use_model: bool,
}

/// Fx proposal result with structured diff and measured preview delta.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FxProposalResult {
    /// Stored ProposeOnly draft.
    pub proposal: ProposalResult,
    /// Numeric current-vs-draft comparison.
    pub comparison: ComparePreviewResult,
}

/// Fidelity status attached to every preview-derived result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PreviewFidelity {
    /// Every currently modeled element was reproduced.
    Full,
    /// Rendering continued with explicitly listed bypasses.
    Degraded {
        /// Reproduction omissions.
        warnings: Vec<PreviewWarning>,
    },
    /// No preview audio could be produced.
    Failed {
        /// Controlled failure category.
        error: String,
    },
}

/// Structured preview degradation warning.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PreviewWarning {
    /// Stable machine-readable warning category.
    pub code: String,
    /// Optional affected instance identifier as untrusted data.
    pub instance_id: Option<String>,
}

/// Result of `analyze_audio`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AnalyzeAudioResult {
    /// Requested target.
    pub target: AnalysisTarget,
    /// Committed revision used to resolve and render the target.
    pub revision: u64,
    /// Resolved sample interval.
    pub range: SampleRange,
    /// Containing track isolated for track/clip analysis.
    pub isolated_track: Option<TrackId>,
    /// Actual signal scope used for the render.
    pub render_scope: AnalysisRenderScope,
    /// Reproduction fidelity.
    pub fidelity: PreviewFidelity,
    /// Numeric DSP summary.
    pub analysis: AnalysisSummary,
    /// Advice for a silent render that could not confirm external plug-in loading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_hint: Option<String>,
}

/// Ordered measurements from one immutable project revision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AnalyzeAudioBulkResult {
    /// Committed revision used by every result.
    pub revision: u64,
    /// Observed concurrently executing analysis operations, not CPU/thread capacity.
    pub peak_active_analyses: usize,
    /// Measurements in exactly the caller's target order.
    pub results: Vec<AnalyzeAudioResult>,
}

/// Signal scope used by `analyze_audio` after resolving its target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisRenderScope {
    /// The requested sample range from the complete project mix.
    ProjectMix,
    /// The complete target track through its current processing chain.
    IsolatedTrack,
    /// Only the requested clip remains on its isolated track.
    IsolatedClip,
}

/// Stereo image metrics of a rendered mix.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StereoSummary {
    /// Pearson correlation of left and right, -1 (out of phase) to +1 (mono).
    pub correlation: f64,
    /// Side-to-mid RMS ratio in dB; `None` for silence. Higher is wider.
    pub width_db: Option<f64>,
}

fn resolve_parameter_name<'a>(
    metadata: &'a [ParameterMetadata],
    instance: Uuid,
    name: &str,
) -> ToolResult<&'a str> {
    let prefix = format!("{instance}:");
    let suffix = format!(" ({instance})");
    let wanted = name.to_lowercase();
    let matches = metadata
        .iter()
        .filter(|param| param.id.starts_with(&prefix))
        .filter(|param| {
            param.name.to_lowercase() == wanted
                || param
                    .name
                    .strip_suffix(&suffix)
                    .is_some_and(|label| label.to_lowercase() == wanted)
        })
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [parameter] => Ok(&parameter.id),
        [] => Err(ToolError::new(
            ToolErrorCode::NotFound,
            "No exact parameter name matches this plug-in instance. Read get_parameter_metadata for available names.",
        )),
        matches => Err(ToolError::new(
            ToolErrorCode::Validation,
            "Multiple parameters match this name. Use an exact parameter_id from the candidates.",
        )
        .with_detail("field", "name")
        .with_detail("candidates", json!(matches))),
    }
}

/// Classifies rendered levels for audibility verification, independently of fidelity.
pub fn rendered_levels_are_silent(
    integrated_lufs: Option<f64>,
    true_peak_dbtp: Option<f64>,
) -> bool {
    match (integrated_lufs, true_peak_dbtp) {
        (Some(lufs), _) => lufs < -70.0,
        (None, Some(peak)) => peak < -60.0,
        (None, None) => true,
    }
}

fn only_plugin_readiness_unverified(fidelity: &PreviewFidelity) -> bool {
    matches!(fidelity, PreviewFidelity::Degraded { warnings } if !warnings.is_empty()
        && warnings.iter().all(|warning| warning.code == "plugin_load_readiness_unverified"))
}

pub(crate) fn readiness_retry_hint(
    fidelity: &PreviewFidelity,
    analysis: &AnalysisSummary,
) -> Option<&'static str> {
    let loudness = analysis.loudness.as_ref()?;
    (analysis.frames > 0 && only_plugin_readiness_unverified(fidelity)
        && rendered_levels_are_silent(loudness.integrated_lufs, Some(loudness.true_peak_dbtp)))
        .then_some("External plug-ins may still be loading. Wait briefly and remeasure; if it stays silent, check the plug-in and its sound in playback.")
}

/// Result of `analyze_project`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProjectAnalysisResult {
    /// Project revision the analysis was measured at.
    pub revision: u64,
    /// Rendered sample interval (after clamping).
    pub range: SampleRange,
    /// End of the last clip on any track, in samples.
    pub project_end_sample: u64,
    /// True when the requested range exceeded the bounded render limit.
    pub truncated: bool,
    /// Reproduction fidelity.
    pub fidelity: PreviewFidelity,
    /// Numeric DSP summary.
    pub analysis: AnalysisSummary,
    /// Advice for a silent render that could not confirm external plug-in loading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_hint: Option<String>,
    /// Bounded short-term LUFS trace, absent in old results and renders shorter than three seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_term_series: Option<float_dsp::ShortTermLoudnessSeries>,
    /// Stereo correlation and width; `None` for silence.
    pub stereo: Option<StereoSummary>,
}

fn project_end_sample(project: &Project) -> u64 {
    let map = project.meta().tempo_map();
    project
        .tracks()
        .iter()
        .flat_map(|track| track.clips().iter())
        .map(|clip| {
            let start = clip.placement.resolve_to_sample(map).get().max(0) as u64;
            start.saturating_add(project_length_for_clip(project, clip))
        })
        .max()
        .unwrap_or(0)
}

fn stereo_summary(interleaved: &[f32]) -> Option<StereoSummary> {
    let (mut ll, mut rr, mut lr, mut mm, mut ss) = (0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64);
    for &[left, right] in interleaved.as_chunks::<2>().0 {
        let (l, r) = (f64::from(left), f64::from(right));
        ll += l * l;
        rr += r * r;
        lr += l * r;
        let (m, s) = ((l + r) * 0.5, (l - r) * 0.5);
        mm += m * m;
        ss += s * s;
    }
    let denom = (ll * rr).sqrt();
    if denom <= 1.0e-18 {
        return None;
    }
    let width_db = (mm > 1.0e-18).then(|| 10.0 * (ss.max(1.0e-18) / mm).log10());
    Some(StereoSummary {
        correlation: (lr / denom).clamp(-1.0, 1.0),
        width_db,
    })
}

/// Offline preview and its numeric summary.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PreviewResult {
    /// Rendered sample interval.
    pub range: SampleRange,
    /// Committed project revision used to build the rendered project snapshot.
    #[serde(default)]
    pub source_revision: Option<u64>,
    /// Reproduction fidelity.
    pub fidelity: PreviewFidelity,
    /// Numeric DSP summary.
    pub analysis: AnalysisSummary,
    /// Interleaved stereo PCM for trusted local A/B playback.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio: Vec<f32>,
}

/// Numeric difference between two analyses.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AnalysisDelta {
    /// Proposed minus base integrated LUFS.
    pub integrated_lufs: Option<f64>,
    /// Proposed minus base true peak dBTP.
    pub true_peak_dbtp: Option<f64>,
    /// Proposed minus base five-band dB energies.
    pub band_energy_db: Option<[f64; 5]>,
    /// Proposed minus base spectral centroid.
    pub centroid_hz: Option<f64>,
}

impl AnalysisDelta {
    fn between(base: &AnalysisSummary, proposed: &AnalysisSummary) -> Self {
        let loudness = base.loudness.as_ref().zip(proposed.loudness.as_ref());
        let spectrum = base.spectrum.as_ref().zip(proposed.spectrum.as_ref());
        Self {
            integrated_lufs: loudness.and_then(|(base, proposed)| {
                base.integrated_lufs
                    .zip(proposed.integrated_lufs)
                    .map(|(base, proposed)| proposed - base)
            }),
            true_peak_dbtp: loudness
                .map(|(base, proposed)| proposed.true_peak_dbtp - base.true_peak_dbtp),
            band_energy_db: spectrum.map(|(base, proposed)| {
                [
                    proposed.bands.low_db - base.bands.low_db,
                    proposed.bands.low_mid_db - base.bands.low_mid_db,
                    proposed.bands.mid_db - base.bands.mid_db,
                    proposed.bands.high_mid_db - base.bands.high_mid_db,
                    proposed.bands.high_db - base.bands.high_db,
                ]
            }),
            centroid_hz: spectrum.map(|(base, proposed)| proposed.centroid_hz - base.centroid_hz),
        }
    }
}

/// Base/draft preview comparison.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ComparePreviewResult {
    /// Combined fidelity.
    pub fidelity: PreviewFidelity,
    /// Numeric proposed-minus-base difference.
    pub delta: AnalysisDelta,
    /// Current state result.
    pub base: PreviewResult,
    /// Draft state result.
    pub proposed: PreviewResult,
}

/// Target stream for preview audio playback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PreviewAudioTarget {
    /// Baseline project state before proposed changes.
    Base,
    /// Draft project state with proposed batch applied.
    Proposed,
}

/// Structured diff explanation fact set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ExplainResult {
    /// Revision against which the diff was computed.
    pub base_revision: u64,
    /// Engine-owned facts. Natural-language generation is intentionally absent.
    pub diff: StructuredDiff,
}

/// Stable parameter metadata exposed to UI and AI.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ParameterMetadata {
    /// Stable identifier.
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Unit label.
    pub unit: String,
    /// Inclusive minimum.
    pub minimum: f64,
    /// Inclusive maximum.
    pub maximum: f64,
    /// Value the parameter takes while it has never been set explicitly.
    ///
    /// A project stores only the parameters a user or agent has actually
    /// changed, so a freshly inserted effect has an empty parameter map while
    /// its processor already runs at these defaults. Clients must render this
    /// value rather than the minimum for an absent parameter.
    pub default_value: f64,
    /// Controlled plain-language description.
    pub description: String,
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

fn history_views<'a>(history: impl Iterator<Item = &'a HistoryEntry>) -> Vec<HistoryEntryView> {
    history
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
                source: entry.source(),
                action_id: entry.action_id().clone(),
                undo_label: entry.undo_label().to_owned(),
                undo_group: entry.undo_group().cloned(),
                base_snapshot_id: entry.base_revision().get().to_string(),
                resulting_snapshot_id: entry.resulting_revision().get().to_string(),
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

fn plugin_health_status(health: PluginHealth) -> PluginHealthStatus {
    match health {
        PluginHealth::Available => PluginHealthStatus::Available,
        PluginHealth::BypassedUnhealthy => PluginHealthStatus::BypassedUnhealthy,
        PluginHealth::Crashed => PluginHealthStatus::Crashed,
        PluginHealth::Unavailable => PluginHealthStatus::Unavailable,
        PluginHealth::IntentionallyClosed => PluginHealthStatus::IntentionallyClosed,
    }
}

fn plugin_health_views(health: &[float_engine::PluginHealthSnapshot]) -> Vec<PluginHealthView> {
    health
        .iter()
        .map(|entry| PluginHealthView {
            instance_id: entry.instance_id.as_uuid().to_string(),
            status: plugin_health_status(entry.health),
            reason: entry.reason.clone(),
            latency_clamped: entry.latency_clamped,
            raw_latency: entry.raw_latency,
            #[cfg(target_os = "linux")]
            transport_locked: entry.transport_locked,
            underruns: entry.underruns,
        })
        .collect()
}

fn plugin_health_for_effects(
    health: &[PluginHealthView],
    effects: &[float_core::EffectInstance],
) -> Vec<PluginHealthView> {
    health
        .iter()
        .filter(|entry| {
            effects
                .iter()
                .any(|effect| effect.id().as_uuid().to_string() == entry.instance_id)
        })
        .cloned()
        .collect()
}

/// Hard cap for any Tool API operation that materializes a stereo render in memory.
/// At 48 kHz this is 250 seconds and bounds the PCM allocation to 96 MB.
pub const MAX_TOOL_RENDER_FRAMES: u64 = 12_000_000;

/// Hard cap for a full-mix project analysis, independent of preview rendering.
/// At 48 kHz this is 15 minutes; stereo PCM requires at most 345.6 MB.
pub const MAX_PROJECT_ANALYSIS_FRAMES: u64 = 43_200_000;

fn bounded_project_analysis_range(requested: SampleRange) -> ToolResult<(SampleRange, bool)> {
    if requested.start_sample >= requested.end_sample {
        return Err(ToolError::new(
            ToolErrorCode::Validation,
            "There is no audio to analyze in the requested range.",
        ));
    }
    let max_end = requested
        .start_sample
        .saturating_add(MAX_PROJECT_ANALYSIS_FRAMES);
    Ok((
        SampleRange {
            start_sample: requested.start_sample,
            end_sample: requested.end_sample.min(max_end),
        },
        requested.end_sample > max_end,
    ))
}

fn range_error(message: impl Into<String>) -> ToolError {
    ToolError::new(ToolErrorCode::Validation, message).with_detail("field", json!("range"))
}

fn validate_range(range: SampleRange) -> ToolResult<()> {
    if range.start_sample >= range.end_sample {
        return Err(ToolError::new(
            ToolErrorCode::Validation,
            "The sample range must have a positive length.",
        ));
    }
    if range.end_sample.saturating_sub(range.start_sample) > MAX_TOOL_RENDER_FRAMES {
        return Err(ToolError::new(
            ToolErrorCode::Validation,
            "The requested audio range exceeds the render frame limit.",
        )
        .with_detail("field", json!("range"))
        .with_detail("actual", json!(range.end_sample - range.start_sample))
        .with_detail("maximum", json!(MAX_TOOL_RENDER_FRAMES))
        .with_hint(format!(
            "Choose an explicit range of at most {MAX_TOOL_RENDER_FRAMES} sample frames; split longer audio into smaller ranges."
        )));
    }
    Ok(())
}

fn resolve_analysis_range(project: &Project, target: AnalysisTarget) -> ToolResult<SampleRange> {
    let range = match target {
        AnalysisTarget::Range { range } => range,
        AnalysisTarget::Clip { clip_id } => {
            let (_, clip) = project
                .clip(clip_id)
                .ok_or_else(|| not_found("clip", json!(clip_id)))?;
            let start = clip
                .placement
                .resolve_to_sample(project.meta().tempo_map())
                .get()
                .max(0) as u64;
            let end = project_length_for_clip(project, clip).saturating_add(start);
            SampleRange {
                start_sample: start,
                end_sample: end,
            }
        }
        AnalysisTarget::Track { track_id } => {
            let track = project
                .track(track_id)
                .ok_or_else(|| not_found("track", json!(track_id)))?;
            let start = track
                .clips()
                .iter()
                .map(|clip| {
                    clip.placement
                        .resolve_to_sample(project.meta().tempo_map())
                        .get()
                        .max(0) as u64
                })
                .min()
                .unwrap_or(0);
            let end = track
                .clips()
                .iter()
                .map(|clip| {
                    let clip_start = clip
                        .placement
                        .resolve_to_sample(project.meta().tempo_map())
                        .get()
                        .max(0) as u64;
                    clip_start.saturating_add(project_length_for_clip(project, clip))
                })
                .max()
                .unwrap_or(start);
            let (start, end) = if start == end
                && matches!(
                    track.kind(),
                    float_core::TrackKind::Bus | float_core::TrackKind::Master
                ) {
                (0, project_end_sample(project))
            } else {
                (start, end)
            };
            SampleRange {
                start_sample: start,
                end_sample: end,
            }
        }
    };
    validate_range(range)?;
    Ok(range)
}

fn project_length_for_clip(project: &Project, clip: &float_core::Clip) -> u64 {
    match clip.extent {
        ClipExtent::Samples { len } => len.max(0) as u64,
        ClipExtent::Musical { len } => {
            let map = project.meta().tempo_map();
            let start = clip.placement.resolve_to_sample(map);
            let start_beat = match clip.placement {
                ClipPlacement::Musical { start } => start,
                ClipPlacement::Absolute { start } => map.sample_to_beat(start),
            };
            start_beat
                .checked_add(len.get())
                .map(|end| {
                    map.beat_to_sample(end)
                        .get()
                        .saturating_sub(start.get())
                        .max(0) as u64
                })
                .unwrap_or(0)
        }
    }
}

fn empty_analysis_render(project: &Project, range: SampleRange) -> float_engine::OfflineRender {
    float_engine::OfflineRender {
        start_sample: range.start_sample,
        sample_rate: project.meta().sample_rate(),
        samples: vec![0.0; (range.end_sample - range.start_sample) as usize * 2],
        warnings: Vec::new(),
    }
}

/// Derives a representative preview sample range from a structured diff and project.
pub fn resolve_preview_range_from_diff(
    diff: &StructuredDiff,
    project: &Project,
    max_duration_samples: u64,
) -> SampleRange {
    let mut intervals: Vec<(u64, u64)> = Vec::new();
    let tempo_map = project.meta().tempo_map();

    for change in diff.changes() {
        match change.target {
            float_core::DiffTarget::Clip(clip_id) => {
                if let Some((_, clip)) = project.clip(clip_id) {
                    let start = clip.placement.resolve_to_sample(tempo_map).get().max(0) as u64;
                    let len = project_length_for_clip(project, clip);
                    intervals.push((start, start.saturating_add(len)));
                }
            }
            float_core::DiffTarget::Track(track_id) => {
                if let Some(track) = project.track(track_id) {
                    for clip in track.clips() {
                        let start = clip.placement.resolve_to_sample(tempo_map).get().max(0) as u64;
                        let len = project_length_for_clip(project, clip);
                        intervals.push((start, start.saturating_add(len)));
                    }
                }
            }
            _ => {}
        }

        for val in [&change.before, &change.after].into_iter().flatten() {
            match val {
                float_core::DiffValue::Clip(state) => {
                    let start = state
                        .clip
                        .placement
                        .resolve_to_sample(tempo_map)
                        .get()
                        .max(0) as u64;
                    let len = project_length_for_clip(project, &state.clip);
                    intervals.push((start, start.saturating_add(len)));
                }
                float_core::DiffValue::Clips(states) => {
                    for state in states {
                        let start = state
                            .clip
                            .placement
                            .resolve_to_sample(tempo_map)
                            .get()
                            .max(0) as u64;
                        let len = project_length_for_clip(project, &state.clip);
                        intervals.push((start, start.saturating_add(len)));
                    }
                }
                float_core::DiffValue::LoopRegion(region) => {
                    intervals.push((region.start(), region.end()));
                }
                _ => {}
            }
        }
    }

    let sample_rate = project.meta().sample_rate() as u64;
    let min_duration = (sample_rate * 2).max(1);
    let max_duration = max_duration_samples.max(min_duration);

    if !intervals.is_empty() {
        let min_start = intervals.iter().map(|(s, _)| *s).min().unwrap_or(0);
        let max_end = intervals
            .iter()
            .map(|(_, e)| *e)
            .max()
            .unwrap_or(min_start + min_duration);

        // Add 0.5s pre-roll if possible
        let preroll = sample_rate / 2;
        let start_sample = min_start.saturating_sub(preroll);
        let span = max_end.saturating_sub(start_sample).max(min_duration);
        let end_sample = start_sample.saturating_add(span.min(max_duration));

        SampleRange {
            start_sample,
            end_sample: end_sample.max(start_sample + 1),
        }
    } else {
        let first_clip_start = project
            .tracks()
            .iter()
            .flat_map(|t| t.clips())
            .map(|c| c.placement.resolve_to_sample(tempo_map).get().max(0) as u64)
            .min();

        let start_sample = first_clip_start.unwrap_or(0);
        let end_sample = start_sample.saturating_add(max_duration);

        SampleRange {
            start_sample,
            end_sample: end_sample.max(start_sample + 1),
        }
    }
}

fn analyze_rendered_audio(
    render: &float_engine::OfflineRender,
    kind: AnalysisKind,
    fidelity: &PreviewFidelity,
) -> (AnalysisSummary, Option<&'static str>) {
    let analysis = float_dsp::analyze_interleaved(&render.samples, 2, render.sample_rate, kind);
    // Spectrum does not expose loudness. Apply the same silence criterion to
    // the same PCM only when there is a loading warning, without changing the output.
    let retry_levels = (kind == AnalysisKind::Spectrum
        && analysis.frames > 0
        && only_plugin_readiness_unverified(fidelity))
    .then(|| {
        float_dsp::analyze_interleaved(
            &render.samples,
            2,
            render.sample_rate,
            AnalysisKind::Loudness,
        )
    });
    let retry_hint = readiness_retry_hint(fidelity, retry_levels.as_ref().unwrap_or(&analysis));
    (analysis, retry_hint)
}

fn preview_result(
    range: SampleRange,
    render: float_engine::OfflineRender,
    fidelity: PreviewFidelity,
    source_revision: Option<u64>,
) -> PreviewResult {
    PreviewResult {
        range,
        source_revision,
        fidelity,
        analysis: float_dsp::analyze_interleaved(
            &render.samples,
            2,
            render.sample_rate,
            AnalysisKind::Full,
        ),
        audio: render.samples,
    }
}

fn preview_fidelity(graph_warnings: &[float_engine::GraphCompileWarning]) -> PreviewFidelity {
    let warnings: Vec<_> = graph_warnings
        .iter()
        .map(|warning| PreviewWarning {
            code: warning.code.to_owned(),
            instance_id: Some(warning.instance_id.as_uuid().to_string()),
        })
        .collect();
    if warnings.is_empty() {
        PreviewFidelity::Full
    } else {
        PreviewFidelity::Degraded { warnings }
    }
}

fn preview_fidelity_with_health(
    graph_warnings: &[float_engine::GraphCompileWarning],
    health: &[float_engine::PluginHealthSnapshot],
) -> PreviewFidelity {
    let mut fidelity = preview_fidelity(graph_warnings);
    let mut health_warnings = health
        .iter()
        .flat_map(|entry| {
            let mut warnings = Vec::new();
            if entry.latency_clamped {
                warnings.push(PreviewWarning {
                    code: "plugin_latency_clamped".to_owned(),
                    instance_id: Some(entry.instance_id.as_uuid().to_string()),
                });
            }
            match entry.health {
                PluginHealth::Available | PluginHealth::IntentionallyClosed => {}
                PluginHealth::BypassedUnhealthy => {
                    warnings.push(PreviewWarning {
                        code: "plugin_bypassed_unhealthy".to_owned(),
                        instance_id: Some(entry.instance_id.as_uuid().to_string()),
                    });
                }
                PluginHealth::Crashed => {
                    warnings.push(PreviewWarning {
                        code: "plugin_crashed".to_owned(),
                        instance_id: Some(entry.instance_id.as_uuid().to_string()),
                    });
                }
                PluginHealth::Unavailable => {
                    warnings.push(PreviewWarning {
                        code: "plugin_unavailable".to_owned(),
                        instance_id: Some(entry.instance_id.as_uuid().to_string()),
                    });
                }
            }
            warnings
        })
        .collect::<Vec<_>>();
    if health_warnings.is_empty() {
        return fidelity;
    }
    match &mut fidelity {
        PreviewFidelity::Full => PreviewFidelity::Degraded {
            warnings: health_warnings,
        },
        PreviewFidelity::Degraded { warnings } => {
            warnings.append(&mut health_warnings);
            fidelity
        }
        PreviewFidelity::Failed { .. } => fidelity,
    }
}

/// Drops warnings about plug-ins on other Audio/MIDI tracks from an isolated
/// track render. Isolation solos the track, so those tracks are silent and
/// their plug-ins cannot change the rendered signal, unless a pre-fader send
/// or plug-in bus route taps them before the solo. Warnings about the
/// isolated track, such routed tracks, buses, Master, or unknown instances are kept.
fn scope_fidelity_to_track(
    fidelity: PreviewFidelity,
    project: &Project,
    track_id: TrackId,
) -> PreviewFidelity {
    let PreviewFidelity::Degraded { warnings } = fidelity else {
        return fidelity;
    };
    let silenced: BTreeSet<String> = project
        .tracks()
        .iter()
        .filter(|track| {
            track.id() != track_id
                && matches!(track.kind(), TrackKind::Audio | TrackKind::Midi)
                && !float_engine::track_has_pre_fader_route(project, track.id())
        })
        .flat_map(|track| track.chain().iter())
        .map(|effect| effect.id().as_uuid().to_string())
        .collect();
    let warnings: Vec<_> = warnings
        .into_iter()
        .filter(|warning| {
            warning
                .instance_id
                .as_ref()
                .is_none_or(|instance| !silenced.contains(instance))
        })
        .collect();
    if warnings.is_empty() {
        PreviewFidelity::Full
    } else {
        PreviewFidelity::Degraded { warnings }
    }
}

fn merge_fidelity(left: &PreviewFidelity, right: &PreviewFidelity) -> PreviewFidelity {
    let mut warnings = Vec::new();
    if let PreviewFidelity::Degraded { warnings: values } = left {
        warnings.extend(values.clone());
    }
    if let PreviewFidelity::Degraded { warnings: values } = right {
        warnings.extend(values.clone());
    }
    if warnings.is_empty() {
        PreviewFidelity::Full
    } else {
        PreviewFidelity::Degraded { warnings }
    }
}

fn resolve_intent_scope_range(project: &Project, scope: &IntentScope) -> ToolResult<SampleRange> {
    let fallback = SampleRange {
        start_sample: 0,
        end_sample: 1_024,
    };
    match scope {
        IntentScope::Project => {
            let end = project_length_samples(project).max(fallback.end_sample);
            Ok(SampleRange {
                start_sample: 0,
                end_sample: end,
            })
        }
        IntentScope::Track { track } => {
            let track = project
                .track(*track)
                .ok_or_else(|| not_found("track", json!(track)))?;
            let mut start = u64::MAX;
            let mut end = 0_u64;
            for clip in track.clips() {
                let clip_start = clip
                    .placement
                    .resolve_to_sample(project.meta().tempo_map())
                    .get()
                    .max(0) as u64;
                start = start.min(clip_start);
                end = end.max(clip_start.saturating_add(project_length_for_clip(project, clip)));
            }
            if start == u64::MAX || start >= end {
                Ok(fallback)
            } else {
                Ok(SampleRange {
                    start_sample: start,
                    end_sample: end,
                })
            }
        }
        IntentScope::Section {
            track,
            start_sample,
            end_sample,
        } => {
            if let Some(track) = track
                && project.track(*track).is_none()
            {
                return Err(not_found("track", json!(track)));
            }
            let range = SampleRange {
                start_sample: *start_sample,
                end_sample: *end_sample,
            };
            validate_range(range)?;
            Ok(range)
        }
        _ => Err(ToolError::new(
            ToolErrorCode::Validation,
            "The requested intent scope is not supported by this build.",
        )),
    }
}

fn scopes_overlap(_project: &Project, a: &IntentScope, b: &IntentScope) -> bool {
    match (a, b) {
        (IntentScope::Project, _) | (_, IntentScope::Project) => true,
        (IntentScope::Track { track: t_a }, IntentScope::Track { track: t_b }) => t_a == t_b,
        (
            IntentScope::Section {
                track: t_a,
                start_sample: s_a,
                end_sample: e_a,
            },
            IntentScope::Section {
                track: t_b,
                start_sample: s_b,
                end_sample: e_b,
            },
        ) => {
            if t_a.is_some() && t_b.is_some() && t_a != t_b {
                return false;
            }
            s_a < e_b && s_b < e_a
        }
        (
            IntentScope::Track { track: t_t },
            IntentScope::Section {
                track: Some(t_s), ..
            },
        )
        | (
            IntentScope::Section {
                track: Some(t_s), ..
            },
            IntentScope::Track { track: t_t },
        ) => t_t == t_s,
        (IntentScope::Track { .. }, IntentScope::Section { track: None, .. })
        | (IntentScope::Section { track: None, .. }, IntentScope::Track { .. }) => true,
        _ => false,
    }
}

fn related_intents(project: &Project, scope: &IntentScope) -> Vec<CreativeIntent> {
    project
        .creative_intents()
        .iter()
        .filter(|intent| scopes_overlap(project, intent.scope(), scope))
        .cloned()
        .collect()
}

fn embedding_distance(left: &[f32], right: &[f32]) -> f32 {
    let len = left.len().min(right.len());
    if len == 0 {
        return f32::INFINITY;
    }
    left.iter()
        .zip(right)
        .take(len)
        .map(|(a, b)| {
            let delta = a - b;
            delta * delta
        })
        .sum::<f32>()
        .sqrt()
}

fn nearest_embedding_distance(
    draft_id: Uuid,
    vector: &[f32],
    store: &HashMap<Uuid, StoredDraft>,
) -> Option<f32> {
    store
        .iter()
        .filter(|(other_id, draft)| **other_id != draft_id && draft.status == DraftStatus::Pending)
        .filter_map(|(_, draft)| {
            draft
                .semantic_embedding
                .as_ref()
                .map(|other| embedding_distance(vector, other))
        })
        .min_by(|left, right| left.total_cmp(right))
}

fn hash_vector_ref(vector: &[f32]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"float-intent-vector-v1");
    for value in vector {
        hasher.update(&value.to_le_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

fn builtin_fx_parameter_metadata() -> Vec<FxPluginMetadata> {
    vec![
        FxPluginMetadata {
            plugin_id: "builtin:float.eq".to_owned(),
            name: "Float EQ".to_owned(),
            parameters: fx_parameters(float_dsp::EQ_PARAMETERS),
        },
        FxPluginMetadata {
            plugin_id: "builtin:float.comp".to_owned(),
            name: "Float Compressor".to_owned(),
            parameters: fx_parameters(float_dsp::COMPRESSOR_PARAMETERS),
        },
        FxPluginMetadata {
            plugin_id: "builtin:float.delay".to_owned(),
            name: "Float Stereo Delay".to_owned(),
            parameters: fx_parameters(float_dsp::DELAY_PARAMETERS),
        },
        FxPluginMetadata {
            plugin_id: "builtin:float.reverb".to_owned(),
            name: "Float Reverb".to_owned(),
            parameters: fx_parameters(float_dsp::REVERB_PARAMETERS),
        },
        FxPluginMetadata {
            plugin_id: "builtin:float.limiter".to_owned(),
            name: "Float Limiter".to_owned(),
            parameters: fx_parameters(float_dsp::LIMITER_PARAMETERS),
        },
        FxPluginMetadata {
            plugin_id: "builtin:float.saturator".to_owned(),
            name: "Float Saturator".to_owned(),
            parameters: fx_parameters(float_dsp::SATURATOR_PARAMETERS),
        },
        FxPluginMetadata {
            plugin_id: "builtin:float.chorus".to_owned(),
            name: "Float Chorus".to_owned(),
            parameters: fx_parameters(float_dsp::CHORUS_PARAMETERS),
        },
        FxPluginMetadata {
            plugin_id: "builtin:float.gate".to_owned(),
            name: "Float Noise Gate".to_owned(),
            parameters: fx_parameters(float_dsp::GATE_PARAMETERS),
        },
        FxPluginMetadata {
            plugin_id: "builtin:float.preamp".to_owned(),
            name: "Float Preamp".to_owned(),
            parameters: fx_parameters(float_dsp::PREAMP_PARAMETERS),
        },
    ]
}

fn fx_parameters(parameters: &[float_dsp::ParameterMetadata]) -> Vec<FxParameterInfo> {
    parameters
        .iter()
        .map(|parameter| FxParameterInfo {
            id: parameter.id.to_owned(),
            name: parameter.name.to_owned(),
            unit: parameter.unit.to_owned(),
            minimum: parameter.min,
            maximum: parameter.max,
            default_value: parameter.default,
            description: parameter.description.to_owned(),
        })
        .collect()
}

fn trusted_fx_few_shots() -> Vec<FxFewShotExample> {
    vec![
        FxFewShotExample {
            intent_text: "reduce harsh highs while keeping level stable".to_owned(),
            measurement: FxMeasurementFeatures {
                integrated_lufs: Some(-18.0),
                short_term_lufs: Some(-16.5),
                true_peak_dbtp: -2.0,
                band_energy_db: [-42.0, -35.0, -28.0, -20.0, -16.0],
                spectral_centroid_hz: 4_800.0,
                crest_factor_db: 13.0,
                silence_ratio: 0.0,
                clip_count: 0,
            },
            chain: vec![
                FxExampleCommand::InsertEffect {
                    plugin_id: "builtin:float.eq".to_owned(),
                    at: 0,
                },
                FxExampleCommand::SetParam {
                    plugin_id: "builtin:float.eq".to_owned(),
                    param_id: "high_gain_db".to_owned(),
                    value: -3.0,
                },
            ],
        },
        FxFewShotExample {
            intent_text: "make the performance more even without clipping".to_owned(),
            measurement: FxMeasurementFeatures {
                integrated_lufs: Some(-23.0),
                short_term_lufs: Some(-14.0),
                true_peak_dbtp: -0.8,
                band_energy_db: [-31.0, -30.0, -29.0, -30.0, -35.0],
                spectral_centroid_hz: 1_700.0,
                crest_factor_db: 18.0,
                silence_ratio: 0.05,
                clip_count: 0,
            },
            chain: vec![
                FxExampleCommand::InsertEffect {
                    plugin_id: "builtin:float.comp".to_owned(),
                    at: 0,
                },
                FxExampleCommand::SetParam {
                    plugin_id: "builtin:float.comp".to_owned(),
                    param_id: "threshold_db".to_owned(),
                    value: -24.0,
                },
                FxExampleCommand::SetParam {
                    plugin_id: "builtin:float.comp".to_owned(),
                    param_id: "ratio".to_owned(),
                    value: 3.0,
                },
            ],
        },
    ]
}

fn parameter_metadata() -> Vec<ParameterMetadata> {
    vec![
        ParameterMetadata {
            id: "track.gain_db".to_owned(),
            name: "Track gain".to_owned(),
            unit: "dB".to_owned(),
            minimum: float_core::TRACK_GAIN_MIN_DB,
            maximum: float_core::TRACK_GAIN_MAX_DB,
            default_value: 0.0,
            description: "Adjusts the track level before the master sum.".to_owned(),
        },
        ParameterMetadata {
            id: "track.pan".to_owned(),
            name: "Track pan".to_owned(),
            unit: "normalized".to_owned(),
            minimum: -1.0,
            maximum: 1.0,
            default_value: 0.0,
            description: "Balances the track between left and right channels.".to_owned(),
        },
        ParameterMetadata {
            id: "clip.gain_db".to_owned(),
            name: "Clip gain".to_owned(),
            unit: "dB".to_owned(),
            minimum: -60.0,
            maximum: 12.0,
            default_value: 0.0,
            description: "Adjusts one clip before track gain.".to_owned(),
        },
        ParameterMetadata {
            id: "clip.fade_samples".to_owned(),
            name: "Clip fade length".to_owned(),
            unit: "samples".to_owned(),
            minimum: 0.0,
            maximum: i32::MAX as f64,
            default_value: 0.0,
            description: "Sets a sample-accurate fade at one clip edge.".to_owned(),
        },
    ]
}

fn batch_is_destructive(batch: &Batch) -> bool {
    batch.commands.iter().any(|command| {
        command_capability(command.kind()).permission_class() == PermissionClass::Destructive
    })
}

fn plan_for_batch(batch: &Batch, diff: &StructuredDiff) -> Vec<AiPlanStep> {
    let created: BTreeSet<_> = crate::created_target_keys(diff).into_iter().collect();
    let mut creators = HashMap::<String, usize>::new();
    for (index, command) in batch.commands.iter().enumerate() {
        let raw_ids = command_uuid_strings(command);
        for target in &created {
            if target
                .rsplit_once(':')
                .is_some_and(|(_, id)| raw_ids.contains(id))
            {
                creators.entry(target.clone()).or_insert(index);
            }
        }
    }
    batch
        .commands
        .iter()
        .enumerate()
        .map(|(command_index, command)| {
            let definition = float_core::action_definition(command.kind());
            let requires_command_indices = crate::command_entity_references(command)
                .iter()
                .filter_map(|reference| creators.get(reference).copied())
                .filter(|required| *required < command_index)
                .collect();
            AiPlanStep {
                command_index,
                action_id: definition.id,
                label: definition.label,
                requires_command_indices,
                enabled: true,
            }
        })
        .collect()
}

fn command_uuid_strings(command: &Command) -> BTreeSet<String> {
    fn visit(value: &Value, out: &mut BTreeSet<String>) {
        match value {
            Value::String(text) if Uuid::parse_str(text).is_ok() => {
                out.insert(text.clone());
            }
            Value::Array(items) => items.iter().for_each(|item| visit(item, out)),
            Value::Object(items) => items.values().for_each(|item| visit(item, out)),
            _ => {}
        }
    }
    let mut result = BTreeSet::new();
    if let Ok(value) = serde_json::to_value(command) {
        visit(&value, &mut result);
    }
    result
}

fn summarize_plan_scope(diff: &StructuredDiff) -> String {
    let mut tracks = 0usize;
    let mut clips = 0usize;
    let mut effects = 0usize;
    let mut project = false;
    let mut seen = Vec::new();
    for change in diff.changes() {
        if seen.contains(&change.target) {
            continue;
        }
        seen.push(change.target);
        match change.target {
            float_core::DiffTarget::Track(_) => tracks += 1,
            float_core::DiffTarget::Clip(_) => clips += 1,
            float_core::DiffTarget::Effect(_) => effects += 1,
            float_core::DiffTarget::Project
            | float_core::DiffTarget::Media(_)
            | float_core::DiffTarget::CreativeIntent(_)
            | float_core::DiffTarget::AutomationPoint { .. }
            | float_core::DiffTarget::Marker(_)
            | float_core::DiffTarget::TempoChange(_)
            | float_core::DiffTarget::MeterChange(_)
            | float_core::DiffTarget::Chord(_)
            | float_core::DiffTarget::KeySignature(_) => project = true,
        }
    }
    let mut parts = Vec::new();
    if tracks > 0 {
        parts.push(format!(
            "{tracks} track{}",
            if tracks == 1 { "" } else { "s" }
        ));
    }
    if clips > 0 {
        parts.push(format!("{clips} clip{}", if clips == 1 { "" } else { "s" }));
    }
    if effects > 0 {
        parts.push(format!(
            "{effects} effect{}",
            if effects == 1 { "" } else { "s" }
        ));
    }
    if project || parts.is_empty() {
        parts.push("project".to_owned());
    }
    parts.join(", ")
}

const fn default_plan_strength() -> f32 {
    1.0
}

fn scale_plan_command(command: Command, strength: f32) -> ToolResult<Command> {
    let strength = f64::from(strength);
    Ok(match command {
        Command::SetEffectParam(mut value) => {
            if !value.param_id.contains("frequency") && !value.param_id.ends_with("_hz") {
                value.value = if value.param_id.contains("ratio") {
                    1.0 + (value.value - 1.0) * strength
                } else {
                    value.value * strength
                };
            }
            Command::SetEffectParam(value)
        }
        Command::SetClipGain(mut value) => {
            value.gain = Db::new(value.gain.get() * strength)
                .map_err(|error| ToolError::new(ToolErrorCode::Validation, error.to_string()))?;
            Command::SetClipGain(value)
        }
        Command::SetTrackParam(mut value) => {
            value.value = match value.value {
                TrackParam::Volume(db) => {
                    TrackParam::Volume(Db::new(db.get() * strength).map_err(|error| {
                        ToolError::new(ToolErrorCode::Validation, error.to_string())
                    })?)
                }
                TrackParam::Pan(pan) => {
                    TrackParam::Pan(float_core::Pan::new(pan.get() * strength).map_err(
                        |error| ToolError::new(ToolErrorCode::Validation, error.to_string()),
                    )?)
                }
                other => other,
            };
            Command::SetTrackParam(value)
        }
        other => other,
    })
}

fn track_isolation_batch(project: &Project, track_id: TrackId) -> ToolResult<Batch> {
    if project.track(track_id).is_none() {
        return Err(not_found("track", json!(track_id)));
    }
    let mut commands = vec![Command::SetTrackParam(SetTrackParam {
        track: track_id,
        value: TrackParam::Solo(true),
    })];
    commands.extend(
        project
            .tracks()
            .iter()
            .filter(|track| track.id() != track_id && track.solo())
            .map(|track| {
                Command::SetTrackParam(SetTrackParam {
                    track: track.id(),
                    value: TrackParam::Solo(false),
                })
            }),
    );
    Ok(Batch::new("Isolated audio analysis", commands))
}

fn clip_isolation_batch(
    project: &Project,
    track_id: TrackId,
    clip_id: ClipId,
) -> ToolResult<Batch> {
    let track = project
        .track(track_id)
        .ok_or_else(|| not_found("track", json!(track_id)))?;
    if !track.clips().iter().any(|clip| clip.id == clip_id) {
        return Err(not_found("clip", json!(clip_id)));
    }
    let mut commands = track_isolation_batch(project, track_id)?.commands;
    commands.extend(
        track
            .clips()
            .iter()
            .filter(|clip| clip.id != clip_id)
            .map(|clip| Command::DeleteClip(float_core::DeleteClip { clip: clip.id })),
    );
    Ok(Batch::new("Isolated clip audio analysis", commands))
}

fn parse_production_params<T: for<'de> Deserialize<'de>>(params: Value) -> ToolResult<T> {
    crate::decode_operation_arguments(
        params,
        "The production request does not match the operation schema.",
    )
}

fn param_uuid(params: &Value, key: &str) -> ToolResult<Uuid> {
    params
        .get(key)
        .and_then(Value::as_str)
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| {
            ToolError::new(ToolErrorCode::Validation, "A valid identifier is required.")
                .with_detail("field", json!(key))
        })
}

fn require_current_branch_revision(
    api: &ToolApi,
    branch: &crate::WorkBranch,
    expected: u64,
) -> ToolResult<()> {
    if branch.base_revision != expected {
        return Err(production_stale(branch.base_revision, expected));
    }
    let actual = api.snapshot()?.revision().get();
    if actual != expected {
        return Err(production_stale(expected, actual));
    }
    Ok(())
}

fn production_stale(expected: u64, actual: u64) -> ToolError {
    ToolError::new(
        ToolErrorCode::StaleDraft,
        "The project changed since this work branch was created.",
    )
    .with_detail("expected_revision", json!(expected))
    .with_detail("current_revision", json!(actual))
    .with_hint("Refresh project state and create a new branch from the current revision.")
}

fn ensure_branch_revision(actual: u64, expected: u64) -> ToolResult<()> {
    if actual == expected {
        Ok(())
    } else {
        Err(ToolError::new(
            ToolErrorCode::StaleDraft,
            "The work branch changed since it was read.",
        )
        .with_detail("expected_branch_revision", json!(expected))
        .with_detail("current_branch_revision", json!(actual)))
    }
}

fn production_internal() -> ToolError {
    ToolError::new(
        ToolErrorCode::Internal,
        "The production result could not be encoded.",
    )
}

fn now_timestamp() -> Timestamp {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    Timestamp::new(i64::try_from(millis).unwrap_or(i64::MAX))
}

fn now_millis() -> i64 {
    now_timestamp().get()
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

/// Describes an edit that the playing graph refused before any commit.
///
/// A transient refusal carries retry guidance. A missing CLAP restore or a plug-in
/// that needs recovery instead names the required action. Other failures return `None`.
pub fn graph_activation_refusal(error: &EngineServiceError) -> Option<ToolError> {
    let refusal = match error {
        EngineServiceError::GraphActivationNotAdmissible => ToolError::new(
            ToolErrorCode::Busy,
            "A plug-in is still finishing the previous transport change or edit. Nothing was changed.",
        )
        .with_detail("reason", "graph_activation_busy")
        .with_hint("Wait about 100 ms, then send the same request again. If it is still busy after three tries, stop playback and retry. If it stays busy, stop retrying because a plug-in is not responding."),
        EngineServiceError::GraphActivationRecoveryRequired => ToolError::new(
            ToolErrorCode::Internal,
            "A plug-in lost part of its input and must recover before the next edit. Nothing was changed.",
        )
        .with_detail("reason", "plugin_recovery_required")
        .with_hint("Stop playback, save the project, then send the same request again."),
        EngineServiceError::ClapRestoreUnavailable => ToolError::new(
            ToolErrorCode::NotAvailable,
            "The previous CLAP plug-in value cannot be restored during playback. Nothing was changed.",
        )
        .with_detail("reason", "clap_restore_unavailable")
        .with_hint("Stop playback, then try the same operation again. An updated plug-in may still be unavailable afterward."),
        _ => return None,
    };
    Some(refusal.with_detail("commit_applied", json!(false)))
}

fn map_service_error(error: EngineServiceError) -> ToolError {
    if let Some(refusal) = graph_activation_refusal(&error) {
        return refusal;
    }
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
        EngineServiceError::OfflinePluginNotReady(instance) => ToolError::new(
            ToolErrorCode::CompileFailed,
            format!(
                "Offline plug-in {} did not become ready before the timeout.",
                instance.as_uuid()
            ),
        )
        .with_detail("instance_id", json!(instance))
        .with_detail("reason", "offline_plugin_not_ready")
        .with_hint("Inspect plug-in health and its library or activation state before retrying."),
        EngineServiceError::OfflinePluginProcessingFailed(instance) => ToolError::new(
            ToolErrorCode::CompileFailed,
            format!(
                "Offline plug-in {} failed while rendering.",
                instance.as_uuid()
            ),
        )
        .with_detail("instance_id", json!(instance))
        .with_detail("reason", "offline_plugin_processing_failed")
        .with_hint(
            "Inspect this instance's health; test real-time capture or bypass it before retrying.",
        ),
        EngineServiceError::OfflinePluginLatencyChanged(instance) => ToolError::new(
            ToolErrorCode::CompileFailed,
            format!(
                "Offline plug-in {} did not settle on a latency during preparation or its output was withheld because the latency changed during rendering.",
                instance.as_uuid()
            ),
        )
        .with_detail("instance_id", json!(instance))
        .with_detail("reason", "offline_plugin_latency_changed")
        .with_hint(
            "Set look-ahead or true peak directly on the plug-in and remove the corresponding automation, even a constant lane. If latency still changes, bypass the plug-in before retrying.",
        ),
        // A refusal the caller can act on, not a Service fault (ADR-0142, until #128).
        EngineServiceError::ClapPluginNotHosted { plugin_id } => ToolError::new(
            ToolErrorCode::NotAvailable,
            "External CLAP plug-ins cannot be inserted yet: the engine does not host them.",
        )
        .with_detail("plugin_id", json!(plugin_id))
        .with_detail("reason", "clap_plugin_not_hosted")
        .with_hint("Use a built-in effect, or a VST3 or AU plug-in, until external CLAP hosting is available."),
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
        CommandError::BatchTooLarge { actual, maximum }
        | CommandError::DiffTooLarge { actual, maximum } => ToolError::new(
            ToolErrorCode::Validation,
            "The edit exceeds its command or affected-entity budget. No change was committed.",
        )
        .with_detail("actual", json!(actual))
        .with_detail("maximum", json!(maximum))
        .with_detail("commit_applied", json!(false))
        .with_hint("Read get_capabilities. Prefer musical intent tools and grouped note commands. Submit smaller independent edits at the latest revision; never split a change that must be atomic."),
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
        CommandError::ConfirmationRequired { kind, unavailable_plugins } => {
            let mut result = ToolError::new(
                ToolErrorCode::ConfirmationRequired,
                "The operation requires trusted UI confirmation.",
            )
            .with_hint("Use the future Float DAW UI confirmation flow.");
            if let Some(kind) = kind {
                result = result.with_detail("command_kind", json!(kind));
            }
            if !unavailable_plugins.is_empty() {
                result = result.with_detail("unavailable_plugins", json!(unavailable_plugins));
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

fn extract_model_features(analysis: &float_dsp::AnalysisSummary) -> Vec<f32> {
    let sample_rate = analysis.sample_rate as f32;
    let frames = analysis.frames as f32;
    let generator_frequency = 0.0_f32;

    let (integrated_lufs, max_short_term_lufs, true_peak_dbtp) =
        if let Some(loudness) = &analysis.loudness {
            let integrated = loudness.integrated_lufs.unwrap_or(-120.0) as f32;
            let max_short = loudness.max_short_term_lufs.unwrap_or(integrated as f64) as f32;
            let peak = loudness.true_peak_dbtp as f32;
            let integrated = if integrated.is_finite() {
                integrated
            } else {
                -120.0
            };
            let max_short = if max_short.is_finite() {
                max_short
            } else {
                integrated
            };
            let peak = if peak.is_finite() { peak } else { -120.0 };
            (integrated, max_short, peak)
        } else {
            (-120.0, -120.0, -120.0)
        };

    let (low, low_mid, mid, high_mid, high, centroid, crest) =
        if let Some(spectrum) = &analysis.spectrum {
            let low = spectrum.bands.low_db as f32;
            let low_mid = spectrum.bands.low_mid_db as f32;
            let mid = spectrum.bands.mid_db as f32;
            let high_mid = spectrum.bands.high_mid_db as f32;
            let high = spectrum.bands.high_db as f32;
            let centroid = spectrum.centroid_hz as f32;
            let crest = spectrum.crest_factor_db as f32;

            (
                if low.is_finite() { low } else { -120.0 },
                if low_mid.is_finite() { low_mid } else { -120.0 },
                if mid.is_finite() { mid } else { -120.0 },
                if high_mid.is_finite() {
                    high_mid
                } else {
                    -120.0
                },
                if high.is_finite() { high } else { -120.0 },
                if centroid.is_finite() { centroid } else { 0.0 },
                if crest.is_finite() { crest } else { 0.0 },
            )
        } else {
            (-120.0, -120.0, -120.0, -120.0, -120.0, 0.0, 0.0)
        };

    let (silence_count, clipping_count) = if let Some(diagnostics) = &analysis.diagnostics {
        (
            diagnostics.silence.len() as f32,
            diagnostics.clipping.len() as f32,
        )
    } else {
        (0.0, 0.0)
    };

    vec![
        sample_rate,
        frames,
        generator_frequency,
        analysis.sample_rate as f32,
        analysis.channels as f32,
        analysis.frames as f32,
        integrated_lufs,
        max_short_term_lufs,
        true_peak_dbtp,
        low,
        low_mid,
        mid,
        high_mid,
        high,
        centroid,
        crest,
        silence_count,
        clipping_count,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A refusal that clears by itself must not look like a Service fault.
    #[test]
    fn busy_graph_is_retryable_and_recovery_is_not() {
        let busy = map_service_error(EngineServiceError::GraphActivationNotAdmissible);
        assert_eq!(json!(busy)["code"], "busy");
        assert_eq!(busy.details()["reason"], "graph_activation_busy");
        assert_eq!(busy.details()["commit_applied"], false);
        let recovery = map_service_error(EngineServiceError::GraphActivationRecoveryRequired);
        assert_ne!(recovery.code(), ToolErrorCode::Busy);
        assert_eq!(recovery.details()["reason"], "plugin_recovery_required");
        for error in [busy, recovery] {
            let text = format!("{} {}", error.message(), error.hint().unwrap());
            assert!(!text.contains("reopen"), "{text}");
        }
    }

    #[test]
    fn clap_restore_refusal_uses_the_mcp_error_contract() {
        let error = map_service_thread_error(EngineServiceThreadError::Service(
            EngineServiceError::ClapRestoreUnavailable,
        ));
        let response = crate::ToolResponse::<Value>::from(Err(error));
        assert_eq!(
            json!(response),
            json!({
                "ok": false,
                "result": null,
                "error": {
                    "code": "not_available",
                    "message": "The previous CLAP plug-in value cannot be restored during playback. Nothing was changed.",
                    "details": {"reason": "clap_restore_unavailable", "commit_applied": false},
                    "hint": "Stop playback, then try the same operation again. An updated plug-in may still be unavailable afterward."
                }
            })
        );
    }

    #[test]
    fn activation_reset_competition_and_single_helper_timeout_stay_busy() {
        for cause in [
            float_engine::ActivationDeferredReason::Busy,
            float_engine::ActivationDeferredReason::HelperTimeout,
        ] {
            let error = map_service_error(cause.into());
            assert_eq!(error.code(), ToolErrorCode::Busy);
            assert_eq!(error.details()["reason"], "graph_activation_busy");
            assert_eq!(error.details()["commit_applied"], false);
        }
        let error =
            map_service_error(float_engine::ActivationDeferredReason::RecreateRequired.into());
        assert_eq!(error.details()["reason"], "plugin_recovery_required");
        assert_eq!(error.details()["commit_applied"], false);
    }

    #[test]
    fn project_analysis_budget_is_independent_and_bounded() {
        assert_eq!(MAX_PROJECT_ANALYSIS_FRAMES, 43_200_000);
        assert_eq!(MAX_TOOL_RENDER_FRAMES, 12_000_000);
        let (range, truncated) = bounded_project_analysis_range(SampleRange {
            start_sample: 100,
            end_sample: 100 + MAX_PROJECT_ANALYSIS_FRAMES + 1,
        })
        .unwrap();
        assert!(truncated);
        assert_eq!(range.start_sample, 100);
        assert_eq!(range.end_sample, 100 + MAX_PROJECT_ANALYSIS_FRAMES);
    }

    #[test]
    fn stereo_summary_reports_mono_and_out_of_phase_material() {
        let mono: Vec<f32> = (0..64)
            .flat_map(|i| [(i as f32).sin(), (i as f32).sin()])
            .collect();
        let mono = stereo_summary(&mono).unwrap();
        assert!((mono.correlation - 1.0).abs() < 1.0e-9);
        assert!(mono.width_db.is_none_or(|db| db < -100.0));
        let inverted: Vec<f32> = (0..64)
            .flat_map(|i| [(i as f32).sin(), -(i as f32).sin()])
            .collect();
        let inverted = stereo_summary(&inverted).unwrap();
        assert!((inverted.correlation + 1.0).abs() < 1.0e-9);
        assert!(stereo_summary(&[0.0; 16]).is_none());
    }

    use float_core::{
        AddTrack, Command, CreativeIntentId, InstanceId, IntentStatement, MixerState, ProjectId,
        ProjectMeta, RefineRouting, SetCreativeIntent, TimeSignature, TrackId, TrackKind,
    };
    use float_engine::{EngineService, PluginHealth, PluginHealthSnapshot};
    use std::collections::HashMap;

    fn test_uuid(value: u128) -> Uuid {
        Uuid::from_u128(value)
    }

    #[test]
    fn offline_plugin_errors_identify_the_failing_instance_and_recovery() {
        let instance = InstanceId::from_uuid(test_uuid(42));
        for (source, reason) in [
            (
                EngineServiceError::OfflinePluginNotReady(instance),
                "offline_plugin_not_ready",
            ),
            (
                EngineServiceError::OfflinePluginProcessingFailed(instance),
                "offline_plugin_processing_failed",
            ),
            (
                EngineServiceError::OfflinePluginLatencyChanged(instance),
                "offline_plugin_latency_changed",
            ),
        ] {
            let error = map_service_error(source);
            assert_eq!(error.code(), ToolErrorCode::CompileFailed);
            assert!(error.to_string().contains(&instance.as_uuid().to_string()));
            assert_eq!(error.details()["instance_id"], json!(instance));
            assert_eq!(error.details()["reason"], reason);
            assert!(error.hint().is_some());
        }
    }

    #[test]
    fn an_unhosted_external_clap_is_a_structured_refusal_not_an_internal_error() {
        let error = map_service_error(EngineServiceError::ClapPluginNotHosted {
            plugin_id: "com.example.reverb".to_owned(),
        });
        assert_eq!(error.code(), ToolErrorCode::NotAvailable);
        assert_eq!(error.details()["plugin_id"], "com.example.reverb");
        assert_eq!(error.details()["reason"], "clap_plugin_not_hosted");
        assert!(error.hint().is_some());
        assert!(!error.to_string().contains("could not complete"));
    }

    fn test_empty_project() -> Project {
        Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(test_uuid(1)),
                48_000,
                float_core::TempoMap::constant(48_000, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            Vec::new(),
            MixerState::default(),
            Vec::new(),
        )
        .unwrap()
    }

    fn test_api_with_drafts(drafts: DraftStore) -> (Arc<EngineServiceThread>, ToolApi) {
        let service = EngineService::new(
            float_core::CommandBus::new(test_empty_project()),
            HashMap::new(),
            32,
        )
        .unwrap();
        let (service, rt) = EngineServiceThread::spawn(service).unwrap();
        drop(rt);
        let service = Arc::new(service);
        let api = ToolApi::new_with_draft_store(
            Arc::clone(&service),
            "preference-actions",
            PermissionLevel::ExecuteSafe,
            None,
            drafts,
        );
        (service, api)
    }

    fn external_sounds_parameter_fixture() -> (ToolApi, TrackId, InstanceId) {
        let (_, api) = test_api_with_drafts(DraftStore::default());
        let track = TrackId::from_uuid(test_uuid(990));
        let instance = InstanceId::from_uuid(test_uuid(991));
        api.execute_commands_at_revision(
            Batch::new(
                "fixture",
                vec![
                    Command::AddTrack(AddTrack {
                        id: track,
                        kind: TrackKind::Audio,
                        name: "Mix".into(),
                    }),
                    Command::InsertEffect(float_core::InsertEffect {
                        track,
                        instance,
                        plugin_id: "builtin:float.eq".into(),
                        at: 0,
                    }),
                ],
            ),
            0,
        )
        .unwrap();
        (api, track, instance)
    }

    #[test]
    fn external_sounds_silent_spectrum_recommends_remeasurement() {
        let render = float_engine::OfflineRender {
            start_sample: 0,
            sample_rate: 48_000,
            samples: vec![0.0; 2 * 4096],
            warnings: vec![float_engine::GraphCompileWarning {
                code: "plugin_load_readiness_unverified",
                instance_id: InstanceId::from_uuid(test_uuid(993)),
            }],
        };
        let fidelity = preview_fidelity(&render.warnings);
        let (analysis, hint) = analyze_rendered_audio(&render, AnalysisKind::Spectrum, &fidelity);
        assert_eq!(analysis.frames, 4096);
        assert!(analysis.loudness.is_none());
        let bands = &analysis.spectrum.as_ref().unwrap().bands;
        assert_eq!(
            [
                bands.low_db,
                bands.low_mid_db,
                bands.mid_db,
                bands.high_mid_db,
                bands.high_db
            ],
            [-120.0; 5]
        );
        assert!(hint.is_some_and(|message| message.contains("remeasure")));
    }

    #[test]
    fn external_sounds_spectrum_retry_requires_silence_and_only_readiness_warning() {
        let instance_id = InstanceId::from_uuid(test_uuid(994));
        let mut render = float_engine::OfflineRender {
            start_sample: 0,
            sample_rate: 48_000,
            samples: (0..4096)
                .flat_map(|i| {
                    let sample = (i as f32 * 0.2).sin() * 0.5;
                    [sample, sample]
                })
                .collect(),
            warnings: vec![float_engine::GraphCompileWarning {
                code: "plugin_load_readiness_unverified",
                instance_id,
            }],
        };
        let (analysis, hint) = analyze_rendered_audio(
            &render,
            AnalysisKind::Spectrum,
            &preview_fidelity(&render.warnings),
        );
        assert!(analysis.spectrum.unwrap().bands.mid_db > -60.0);
        assert!(hint.is_none());
        render.samples.fill(0.0);
        assert!(
            analyze_rendered_audio(&render, AnalysisKind::Spectrum, &PreviewFidelity::Full)
                .1
                .is_none()
        );
        render.warnings.push(float_engine::GraphCompileWarning {
            code: "plugin_unavailable",
            instance_id,
        });
        assert!(
            analyze_rendered_audio(
                &render,
                AnalysisKind::Spectrum,
                &preview_fidelity(&render.warnings)
            )
            .1
            .is_none()
        );
    }

    #[test]
    fn external_sounds_track_uuid_resolves_single_parameter_metadata_instance() {
        let (api, track, instance) = external_sounds_parameter_fixture();
        let metadata = api
            .agent_call("get_parameter_metadata", json!({"instance_id": instance}))
            .unwrap();
        let from_track = api
            .agent_call("get_parameter_metadata", json!({"instance_id": track}))
            .unwrap();
        assert_eq!(from_track, metadata);
    }

    #[test]
    fn external_sounds_track_uuid_reports_ambiguous_instance_candidates() {
        let (api, track, first) = external_sounds_parameter_fixture();
        let second = InstanceId::from_uuid(test_uuid(992));
        api.execute_commands_at_revision(
            Batch::new(
                "fixture",
                vec![Command::InsertEffect(float_core::InsertEffect {
                    track,
                    instance: second,
                    plugin_id: "builtin:float.reverb".into(),
                    at: 1,
                })],
            ),
            1,
        )
        .unwrap();
        let error = api
            .agent_call("get_parameter_metadata", json!({"instance_id": track}))
            .unwrap_err();
        let choices = &error.details()["candidates"];
        assert_eq!(choices[0]["instance_id"], json!(first));
        assert_eq!(choices[0]["position"], 1);
        assert_eq!(choices[1]["instance_id"], json!(second));
        assert_eq!(choices[1]["plugin_name"], "float.reverb");
    }

    #[test]
    fn external_sounds_mixed_instrument_fx_track_rejects_ambiguous_write() {
        let (_, api) = test_api_with_drafts(DraftStore::default());
        let track = TrackId::from_uuid(test_uuid(998));
        let instrument = InstanceId::from_uuid(test_uuid(999));
        let effect = InstanceId::from_uuid(test_uuid(1000));
        api.execute_commands_at_revision(
            Batch::new(
                "instrument and FX",
                vec![
                    Command::AddTrack(AddTrack {
                        id: track,
                        kind: TrackKind::Midi,
                        name: "Lead".into(),
                    }),
                    Command::InsertEffect(float_core::InsertEffect {
                        track,
                        instance: instrument,
                        plugin_id: "builtin:float.synth".into(),
                        at: 0,
                    }),
                    Command::InsertEffect(float_core::InsertEffect {
                        track,
                        instance: effect,
                        plugin_id: "builtin:float.eq".into(),
                        at: 1,
                    }),
                ],
            ),
            0,
        )
        .unwrap();
        let before = api.snapshot().unwrap();
        let chain = before.project().track(track).unwrap().chain();
        assert_eq!(
            chain.iter().map(|plugin| plugin.id()).collect::<Vec<_>>(),
            [instrument, effect]
        );
        let parameter = api
            .get_parameter_metadata_for_instance(Some(instrument.as_uuid()))
            .unwrap()
            .remove(0);
        let key = parameter.id.split_once(':').unwrap().1;
        let current = chain[0]
            .params()
            .get(key)
            .copied()
            .unwrap_or(parameter.default_value);
        let requested = if current == parameter.minimum {
            parameter.maximum
        } else {
            parameter.minimum
        };
        assert_ne!(requested, current);
        let error = api
            .agent_call(
                "set_plugin_parameter",
                json!({
                    "instance_id": track, "name": parameter.name, "value": requested,
                    "expected_revision": before.revision().get(),
                }),
            )
            .unwrap_err();
        assert_eq!(error.code(), ToolErrorCode::Validation);
        assert_eq!(
            error.details()["candidates"],
            json!([
                {"instance_id":instrument, "plugin_name":"float.synth", "position":1},
                {"instance_id":effect, "plugin_name":"float.eq", "position":2},
            ])
        );
        let after = api.snapshot().unwrap();
        assert_eq!(after.revision(), before.revision());
        let after_chain = after.project().track(track).unwrap().chain();
        assert_eq!(after_chain, chain);
    }

    #[test]
    fn external_sounds_set_parameter_accepts_exact_case_insensitive_name() {
        let (api, _, instance) = external_sounds_parameter_fixture();
        let parameter = api
            .get_parameter_metadata_for_instance(Some(instance.as_uuid()))
            .unwrap()
            .remove(0);
        let result = api.agent_call("set_plugin_parameter", json!({"instance_id": instance, "name": parameter.name.to_uppercase(), "value":parameter.minimum, "expected_revision":1}));
        assert!(result.is_ok(), "{result:?}");
        let snapshot = api.snapshot().unwrap();
        assert_eq!(snapshot.revision().get(), 2);
        let parameter_key = parameter.id.split_once(':').unwrap().1;
        assert_eq!(
            snapshot
                .project()
                .tracks()
                .iter()
                .flat_map(|t| t.chain())
                .find(|e| e.id() == instance)
                .unwrap()
                .params()[parameter_key],
            parameter.minimum
        );
    }

    #[test]
    fn external_sounds_foreign_parameter_names_are_scoped_and_not_guessed() {
        let instance = test_uuid(996);
        let other = test_uuid(997);
        let param = |id: Uuid, key: usize, name: &str| ParameterMetadata {
            id: format!("{id}:vst3:{key}"),
            name: format!("{name} ({id})"),
            unit: "normalized".into(),
            minimum: 0.0,
            maximum: 1.0,
            default_value: 0.5,
            description: String::new(),
        };
        let mut metadata = vec![
            param(instance, 1, "Threshold"),
            param(other, 1, "Threshold"),
        ];
        assert_eq!(
            resolve_parameter_name(&metadata, instance, "THRESHOLD").unwrap(),
            metadata[0].id
        );
        assert_eq!(
            resolve_parameter_name(&metadata, instance, "thresh")
                .unwrap_err()
                .code(),
            ToolErrorCode::NotFound
        );
        metadata.push(param(instance, 2, "Threshold"));
        let error = resolve_parameter_name(&metadata, instance, "Threshold").unwrap_err();
        assert_eq!(error.code(), ToolErrorCode::Validation);
        assert_eq!(error.details()["candidates"].as_array().unwrap().len(), 2);
        assert_eq!(error.details()["candidates"][1]["id"], metadata[2].id);
    }

    #[test]
    fn out_of_range_track_gain_rejects_preview_and_production_batches_atomically() {
        let (service, api) = test_api_with_drafts(DraftStore::default());
        let gain_metadata = api
            .get_parameter_metadata()
            .unwrap()
            .into_iter()
            .find(|parameter| parameter.id == "track.gain_db")
            .unwrap();
        assert_eq!(gain_metadata.minimum, float_core::TRACK_GAIN_MIN_DB);
        assert_eq!(gain_metadata.maximum, float_core::TRACK_GAIN_MAX_DB);
        let track = TrackId::from_uuid(test_uuid(490));
        api.execute_commands_at_revision(
            Batch::new(
                "Create gain validation track",
                vec![Command::AddTrack(AddTrack {
                    id: track,
                    kind: TrackKind::Audio,
                    name: "Before".into(),
                })],
            ),
            0,
        )
        .unwrap();
        let baseline = service.snapshot().unwrap();
        let baseline_project = baseline.project().clone();
        let baseline_revision = baseline.revision().get();
        let baseline_history_len = baseline.history().len();
        let rejected_batch = || {
            Batch::new(
                "Reject invalid gain atomically",
                vec![
                    Command::RenameTrack(float_core::RenameTrack {
                        track,
                        name: "Must not commit".into(),
                    }),
                    Command::SetTrackParam(SetTrackParam {
                        track,
                        value: TrackParam::Volume(Db::new(6.001).unwrap()),
                    }),
                ],
            )
        };
        let assert_unchanged = || {
            let current = service.snapshot().unwrap();
            assert_eq!(current.project(), &baseline_project);
            assert_eq!(current.revision().get(), baseline_revision);
            assert_eq!(current.history().len(), baseline_history_len);
        };

        assert!(api.preview_project(rejected_batch()).is_err());
        assert_unchanged();
        assert!(api.execute_commands(rejected_batch()).is_err());
        assert_unchanged();
        assert!(
            api.execute_commands_at_revision(rejected_batch(), baseline_revision)
                .is_err()
        );
        assert_unchanged();
    }

    #[test]
    fn invalid_cumulative_branch_edit_does_not_change_branch_state() {
        let (_service, api) = test_api_with_drafts(DraftStore::default());
        let session = api
            .production_call(
                "create_production_session",
                json!({
                    "goal": "Add a bass track", "constraints": []
                }),
            )
            .unwrap();
        let session_id = session["session_id"].as_str().unwrap();
        let branch = api
            .production_call(
                "create_work_branch",
                json!({
                    "session_id": session_id, "base_revision": 0
                }),
            )
            .unwrap();
        let branch_id = branch["branch_id"].as_str().unwrap();
        let created_track = TrackId::from_uuid(test_uuid(441));
        api.production_call(
            "apply_branch_commands",
            json!({
                "branch_id": branch_id,
                "expected_revision": 0,
                "expected_branch_revision": 0,
                "label": "Create bass",
                "commands": [Command::AddTrack(AddTrack {
                    id: created_track, kind: TrackKind::Audio, name: "Bass".into()
                })]
            }),
        )
        .unwrap();

        let missing_track = TrackId::from_uuid(test_uuid(442));
        let rejected = api.production_call(
            "apply_branch_commands",
            json!({
                "branch_id": branch_id,
                "expected_revision": 0,
                "expected_branch_revision": 1,
                "label": "Invalid track edit",
                "commands": [Command::SetTrackParam(SetTrackParam {
                    track: missing_track,
                    value: TrackParam::Volume(Db::UNITY),
                })]
            }),
        );
        assert!(rejected.is_err());
        let current = api
            .production_call("get_work_branch", json!({"branch_id": branch_id}))
            .unwrap();
        assert_eq!(current["revision"], 1);
        assert_eq!(current["batch"]["commands"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn cumulative_core_diff_only_assigns_new_entities_to_their_creating_change() {
        let (_service, api) = test_api_with_drafts(DraftStore::default());
        let lead = TrackId::from_uuid(test_uuid(443));
        let bass = TrackId::from_uuid(test_uuid(444));
        let session = api
            .production_call(
                "create_production_session",
                json!({"goal": "Build a song", "constraints": []}),
            )
            .unwrap();
        let branch = api
            .production_call(
                "create_work_branch",
                json!({"session_id": session["session_id"], "base_revision": 0}),
            )
            .unwrap();
        let branch_id = branch["branch_id"].clone();
        let append = |revision, label: &str, command: Command| {
            api.production_call(
                "apply_branch_commands",
                json!({
                    "branch_id": branch_id,
                    "expected_revision": 0,
                    "expected_branch_revision": revision,
                    "label": label,
                    "commands": [command]
                }),
            )
            .unwrap()
        };
        append(
            0,
            "Create lead",
            Command::AddTrack(AddTrack {
                id: lead,
                kind: TrackKind::Audio,
                name: "Lead".into(),
            }),
        );
        append(
            1,
            "Create bass",
            Command::AddTrack(AddTrack {
                id: bass,
                kind: TrackKind::Audio,
                name: "Bass".into(),
            }),
        );
        let completed = append(
            2,
            "Set lead level",
            Command::SetTrackParam(SetTrackParam {
                track: lead,
                value: TrackParam::Volume(Db::UNITY),
            }),
        );
        let change_ids = completed["changes"].as_array().unwrap();
        assert_eq!(change_ids[1]["produces"].as_array().unwrap().len(), 1);
        assert!(change_ids[2]["produces"].as_array().unwrap().is_empty());
        let selected = api
            .production_call(
                "select_branch_changes",
                json!({
                    "branch_id": branch_id,
                    "expected_revision": 0,
                    "expected_branch_revision": 3,
                    "change_ids": [change_ids[2]["change_id"]]
                }),
            )
            .unwrap();
        let commands: Vec<Command> = serde_json::from_value(selected["commands"].clone()).unwrap();
        assert_eq!(commands.len(), 2);
        assert!(matches!(&commands[0], Command::AddTrack(command) if command.id == lead));
        assert!(matches!(&commands[1], Command::SetTrackParam(command) if command.track == lead));
    }

    #[test]
    fn read_only_agents_cannot_write_production_session_sidecar() {
        let service = EngineService::new(
            float_core::CommandBus::new(test_empty_project()),
            HashMap::new(),
            32,
        )
        .unwrap();
        let (service, rt) = EngineServiceThread::spawn(service).unwrap();
        drop(rt);
        let api = ToolApi::new_with_draft_store(
            Arc::new(service),
            "read-only",
            PermissionLevel::ReadOnly,
            None,
            DraftStore::default(),
        );
        let rejected = api.production_call(
            "create_production_session",
            json!({"goal": "Do not write", "constraints": []}),
        );
        assert_eq!(
            rejected.unwrap_err().code(),
            ToolErrorCode::PermissionDenied
        );
    }

    #[test]
    fn clip_analysis_removes_other_clips_from_the_isolated_track_render() {
        let (_service, api) = test_api_with_drafts(DraftStore::default());
        let track = TrackId::from_uuid(test_uuid(451));
        let target = ClipId::from_uuid(test_uuid(452));
        let sibling = ClipId::from_uuid(test_uuid(453));
        let content = || {
            float_core::ClipContent::Midi(float_core::MidiClipContent {
                notes: Vec::new(),
                events: Vec::new(),
                local_start: float_core::BeatTick::ZERO,
                local_len: float_core::BeatTick::new(960).unwrap(),
            })
        };
        let placement = |tick| float_core::ClipPlacement::Musical {
            start: float_core::BeatTick::new(tick).unwrap(),
        };
        let command = |clip, tick| {
            Command::AddClip(float_core::AddClip {
                track,
                clip,
                placement: placement(tick),
                extent: float_core::ClipExtent::Musical {
                    len: float_core::BeatTick::new(960).unwrap(),
                },
                content: content(),
            })
        };
        api.execute_commands_at_revision(
            Batch::new(
                "Create analysis clips",
                vec![
                    Command::AddTrack(float_core::AddTrack {
                        id: track,
                        kind: TrackKind::Midi,
                        name: "MIDI".into(),
                    }),
                    command(target, 0),
                    command(sibling, 480),
                ],
            ),
            0,
        )
        .unwrap();

        let result = api
            .analyze_audio(AnalysisTarget::Clip { clip_id: target }, AnalysisKind::Full)
            .unwrap();
        assert_eq!(result.render_scope, AnalysisRenderScope::IsolatedClip);
        assert_eq!(result.isolated_track, Some(track));
        assert_eq!(result.revision, 1);
        assert!(result.analysis.frames > 0);

        // A track target can be limited to a sub-range; bad ranges name the field.
        let whole = api
            .analyze_audio(
                AnalysisTarget::Track { track_id: track },
                AnalysisKind::Full,
            )
            .unwrap();
        let end = whole.range.end_sample;
        assert!(end >= 2);
        let part = api
            .analyze_audio_in_range(
                AnalysisTarget::Track { track_id: track },
                AnalysisKind::Full,
                Some(SampleRange {
                    start_sample: 0,
                    end_sample: end / 2,
                }),
            )
            .unwrap();
        assert_eq!(part.range.end_sample, end / 2);
        assert_eq!(part.isolated_track, Some(track));
        let revision = api.get_project_overview().unwrap().revision;
        let proposal = api
            .propose_commands_at_revision(
                Batch::new(
                    "Adjust MIDI track",
                    vec![Command::SetTrackParam(SetTrackParam {
                        track,
                        value: TrackParam::Volume(Db::new(-3.0).unwrap()),
                    })],
                ),
                None,
                revision,
            )
            .unwrap();
        let range = SampleRange {
            start_sample: 0,
            end_sample: end,
        };
        let compared = api
            .compare_preview_with_target(
                proposal.draft_id,
                range,
                AnalysisTarget::Track { track_id: track },
                Some(revision),
            )
            .unwrap();
        let rendered = api
            .render_draft_preview(
                proposal.draft_id,
                range,
                Some(AnalysisTarget::Track { track_id: track }),
                revision,
            )
            .unwrap();
        assert_eq!(rendered.analysis, compared.proposed.analysis);
        assert_eq!(rendered.audio, compared.proposed.audio);
        assert_eq!(rendered.source_revision, compared.proposed.source_revision);
        for bad in [
            SampleRange {
                start_sample: 4,
                end_sample: 4,
            },
            SampleRange {
                start_sample: 4,
                end_sample: 2,
            },
            SampleRange {
                start_sample: 0,
                end_sample: u64::MAX / 2,
            },
            SampleRange {
                start_sample: u64::MAX / 4,
                end_sample: u64::MAX / 2,
            },
        ] {
            let error = api
                .analyze_audio_in_range(
                    AnalysisTarget::Track { track_id: track },
                    AnalysisKind::Full,
                    Some(bad),
                )
                .unwrap_err();
            assert_eq!(error.code(), ToolErrorCode::Validation);
            assert_eq!(error.details()["field"], json!("range"));
        }
        let both = api
            .analyze_audio_in_range(
                AnalysisTarget::Range {
                    range: SampleRange {
                        start_sample: 0,
                        end_sample: 2,
                    },
                },
                AnalysisKind::Full,
                Some(SampleRange {
                    start_sample: 0,
                    end_sample: 1,
                }),
            )
            .unwrap_err();
        assert_eq!(both.details()["field"], json!("range"));
        // Through the shared operation, `range` is accepted and unknown fields still are not.
        let via_agent = api
            .agent_call(
                "analyze_audio",
                json!({"target": {"type": "track", "track_id": track}, "kind": "full",
                       "range": {"start_sample": 0, "end_sample": end / 2}}),
            )
            .unwrap();
        assert_eq!(via_agent["range"]["end_sample"], json!(end / 2));
        assert!(
            api.agent_call(
                "analyze_audio",
                json!({"target": {"type": "track", "track_id": track}, "kind": "full", "extra": 1}),
            )
            .is_err()
        );
    }

    #[test]
    fn bulk_analysis_matches_serial_and_preserves_order_and_revision() {
        let (service, _) = test_api_with_drafts(DraftStore::default());
        let api = ToolApi::new(service, "bulk-read-only", PermissionLevel::ReadOnly, None);
        let targets = vec![
            AnalysisTarget::Range {
                range: SampleRange {
                    start_sample: 0,
                    end_sample: 256,
                },
            },
            AnalysisTarget::Range {
                range: SampleRange {
                    start_sample: 32,
                    end_sample: 128,
                },
            },
        ];
        let serial = targets
            .iter()
            .map(|target| api.analyze_audio(*target, AnalysisKind::Full).unwrap())
            .collect::<Vec<_>>();
        let bulk = api
            .analyze_audio_bulk(targets.clone(), AnalysisKind::Full, None)
            .unwrap();
        assert_eq!(bulk.results, serial);
        assert_eq!(bulk.revision, 0);
        assert!((1..=2).contains(&bulk.peak_active_analyses));
        let wire = api
            .agent_call(
                "analyze_audio_bulk",
                json!({"targets": targets, "kind":"full"}),
            )
            .unwrap();
        assert_eq!(wire["results"][0]["range"]["end_sample"], 256);
        assert!(
            api.analyze_audio_bulk(vec![targets[0]; 33], AnalysisKind::Full, None)
                .is_err()
        );
        assert!(
            api.agent_call(
                "analyze_audio_bulk",
                json!({"targets": targets, "kind": "full", "extra": 1})
            )
            .is_err()
        );
        assert!(
            api.analyze_audio_bulk(
                vec![AnalysisTarget::Track {
                    track_id: TrackId::from_uuid(test_uuid(999999))
                }],
                AnalysisKind::Full,
                None
            )
            .is_err()
        );
        // A failed item must release the batch admission lease.
        assert!(
            api.analyze_audio_bulk(vec![targets[0]], AnalysisKind::Full, None)
                .is_ok()
        );
        assert!(
            api.analyze_audio_bulk(Vec::new(), AnalysisKind::Full, None)
                .is_err()
        );
    }

    #[test]
    fn analysis_and_preview_report_the_revision_used_for_rendering() {
        let (_service, api) = test_api_with_drafts(DraftStore::default());
        let analysis = api
            .analyze_audio(
                AnalysisTarget::Range {
                    range: SampleRange {
                        start_sample: 0,
                        end_sample: 128,
                    },
                },
                AnalysisKind::Full,
            )
            .unwrap();
        let preview = api
            .render_preview(SampleRange {
                start_sample: 0,
                end_sample: 128,
            })
            .unwrap();
        assert_eq!(analysis.revision, 0);
        assert_eq!(preview.source_revision, Some(analysis.revision));
    }

    #[test]
    fn draft_plan_exposes_core_entity_dependencies_and_closes_partial_selection() {
        let (_service, api) = test_api_with_drafts(DraftStore::default());
        let track = TrackId::from_uuid(test_uuid(461));
        let proposal = api
            .propose_commands(
                Batch::new(
                    "Create and set bass",
                    vec![
                        Command::AddTrack(float_core::AddTrack {
                            id: track,
                            kind: TrackKind::Audio,
                            name: "Bass".into(),
                        }),
                        Command::SetTrackParam(SetTrackParam {
                            track,
                            value: TrackParam::Volume(Db::UNITY),
                        }),
                    ],
                ),
                None,
            )
            .unwrap();
        let parent = api.drafts.get(proposal.draft_id).unwrap();
        assert_eq!(parent.plan[0].requires_command_indices, Vec::<usize>::new());
        assert_eq!(parent.plan[1].requires_command_indices, vec![0]);

        let child = api
            .edit_draft_plan(proposal.draft_id, vec![1], 1.0)
            .unwrap();
        let child = api.drafts.get(child.draft_id).unwrap();
        assert_eq!(child.batch.commands.len(), 2);
    }

    fn test_add_track_batch(id: u128, label: &str) -> Batch {
        Batch::new(
            label,
            vec![Command::AddTrack(AddTrack {
                id: TrackId::from_uuid(test_uuid(id)),
                kind: TrackKind::Audio,
                name: format!("Track {id}"),
            })],
        )
    }

    #[test]
    fn test_plugin_health_views_mapping() {
        let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let snapshots = vec![
            PluginHealthSnapshot {
                instance_id: instance,
                health: PluginHealth::Available,
                reason: None,
                latency_clamped: true,
                raw_latency: 5000,
                #[cfg(target_os = "linux")]
                transport_locked: Some(false),
                underruns: 42,
                latency_replan_required: false,
            },
            PluginHealthSnapshot {
                instance_id: instance,
                health: PluginHealth::Crashed,
                reason: Some("plugin_child_exited_or_hung".to_owned()),
                latency_clamped: false,
                raw_latency: 0,
                #[cfg(target_os = "linux")]
                transport_locked: None,
                underruns: 0,
                latency_replan_required: false,
            },
        ];

        let views = ToolApi::plugin_health_views(&snapshots);
        assert_eq!(views.len(), 2);

        assert_eq!(views[0].status, PluginHealthStatus::Available);
        assert!(views[0].latency_clamped);
        assert_eq!(views[0].raw_latency, 5000);
        #[cfg(target_os = "linux")]
        assert_eq!(views[0].transport_locked, Some(false));
        assert_eq!(views[0].underruns, 42);
        assert_eq!(views[1].underruns, 0);

        assert_eq!(views[1].status, PluginHealthStatus::Crashed);
        assert_eq!(
            views[1].reason.as_deref(),
            Some("plugin_child_exited_or_hung")
        );
        assert!(!views[1].latency_clamped);
        assert_eq!(views[1].raw_latency, 0);
    }

    #[test]
    fn isolated_track_fidelity_ignores_plugins_on_silenced_tracks() {
        let mut bus = float_core::CommandBus::new(test_empty_project());
        let (soloed, other, return_bus) = (
            TrackId::from_uuid(test_uuid(901)),
            TrackId::from_uuid(test_uuid(902)),
            TrackId::from_uuid(test_uuid(903)),
        );
        let (own, foreign, shared) = (
            InstanceId::from_uuid(test_uuid(911)),
            InstanceId::from_uuid(test_uuid(912)),
            InstanceId::from_uuid(test_uuid(913)),
        );
        let mut commands = Vec::new();
        for (id, kind, name) in [
            (soloed, TrackKind::Midi, "Keys"),
            (other, TrackKind::Midi, "Pad"),
            (return_bus, TrackKind::Bus, "Verb"),
        ] {
            commands.push(Command::AddTrack(AddTrack {
                id,
                kind,
                name: name.into(),
            }));
        }
        for (track, instance) in [(soloed, own), (other, foreign), (return_bus, shared)] {
            commands.push(Command::InsertEffect(float_core::InsertEffect {
                track,
                instance,
                plugin_id: "builtin:float.eq".into(),
                at: 0,
            }));
        }
        bus.apply_batch(
            Batch::new("setup", commands),
            float_core::ApplyContext::execute(
                float_core::Actor::User,
                float_core::Timestamp::new(1),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64),
            ),
        )
        .unwrap();
        let warning = |instance: Option<InstanceId>| PreviewWarning {
            code: "plugin_load_readiness_unverified".into(),
            instance_id: instance.map(|id| id.as_uuid().to_string()),
        };

        let scoped = scope_fidelity_to_track(
            PreviewFidelity::Degraded {
                warnings: vec![
                    warning(Some(own)),
                    warning(Some(foreign)),
                    warning(Some(shared)),
                    warning(None),
                ],
            },
            bus.project(),
            soloed,
        );
        assert_eq!(
            scoped,
            PreviewFidelity::Degraded {
                warnings: vec![warning(Some(own)), warning(Some(shared)), warning(None)],
            }
        );
        assert_eq!(
            scope_fidelity_to_track(
                PreviewFidelity::Degraded {
                    warnings: vec![warning(Some(foreign))]
                },
                bus.project(),
                soloed,
            ),
            PreviewFidelity::Full
        );
        // A pre-fader send taps the other track before the solo, so its
        // plug-ins still reach the bus and their warnings stay.
        bus.apply_batch(
            Batch::new(
                "pre-fader send",
                vec![Command::UpsertSend(float_core::UpsertSend {
                    source: other,
                    destination: return_bus,
                    gain: float_core::Db::UNITY,
                    enabled: true,
                    pre_fader: true,
                    source_output: None,
                    destination_input: None,
                })],
            ),
            float_core::ApplyContext::execute(
                float_core::Actor::User,
                float_core::Timestamp::new(2),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64),
            ),
        )
        .unwrap();
        assert_eq!(
            scope_fidelity_to_track(
                PreviewFidelity::Degraded {
                    warnings: vec![warning(Some(foreign))]
                },
                bus.project(),
                soloed,
            ),
            PreviewFidelity::Degraded {
                warnings: vec![warning(Some(foreign))]
            }
        );
    }

    #[test]
    fn test_preview_fidelity_with_health_clamped() {
        let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let health = vec![PluginHealthSnapshot {
            instance_id: instance,
            health: PluginHealth::Available,
            reason: None,
            latency_clamped: true,
            raw_latency: 5000,
            #[cfg(target_os = "linux")]
            transport_locked: None,
            underruns: 0,
            latency_replan_required: false,
        }];

        let fidelity = preview_fidelity_with_health(&[], &health);
        if let PreviewFidelity::Degraded { warnings } = fidelity {
            assert_eq!(warnings.len(), 1);
            assert_eq!(warnings[0].code, "plugin_latency_clamped");
            assert_eq!(
                warnings[0].instance_id,
                Some(instance.as_uuid().to_string())
            );
        } else {
            panic!("Expected PreviewFidelity::Degraded, got {:?}", fidelity);
        }
    }

    fn lane_draft_fixture() -> (ToolApi, TrackId, Command) {
        let (_, api) = test_api_with_drafts(DraftStore::default());
        let track = TrackId::from_uuid(test_uuid(990));
        let instance = InstanceId::from_uuid(test_uuid(991));
        let target = format!("{}:gain", instance.as_uuid());
        api.execute_commands(Batch::new(
            "fixture",
            vec![
                Command::AddTrack(AddTrack {
                    id: track,
                    kind: TrackKind::Audio,
                    name: "Synth".into(),
                }),
                Command::InsertEffect(InsertEffect {
                    track,
                    instance,
                    plugin_id: "vst3:dev.floatdaw.sandbox-gain-test".into(),
                    at: 0,
                }),
                Command::AddAutomationPoint(float_core::AddAutomationPoint {
                    target: target.clone(),
                    at: float_core::ClipPlacement::Musical {
                        start: float_core::BeatTick::ZERO,
                    },
                    value: 0.4,
                    curve: None,
                }),
            ],
        ))
        .unwrap();
        let clear = Command::ClearAutomation(float_core::ClearAutomation {
            target,
            range: None,
        });
        (api, track, clear)
    }
    #[test]
    fn native_lane_receipt_covers_the_frozen_value() {
        let (api, _, clear) = lane_draft_fixture();
        let id = api
            .propose_commands(Batch::new("clear", vec![clear]), None)
            .unwrap()
            .draft_id;
        let receipt = crate::agent_confirmation::request_draft_confirmation(&api, id).unwrap();
        let approval = serde_json::from_value(receipt["approval_id"].clone()).unwrap();
        api.drafts
            .lock()
            .unwrap()
            .get_mut(&id)
            .unwrap()
            .batch
            .commands
            .pop();
        assert_eq!(
            crate::agent_confirmation::confirm_draft(&api, approval)
                .unwrap_err()
                .code,
            ToolErrorCode::StaleDraft
        );
    }
    #[test]
    fn native_lane_adopts_the_shown_value() {
        for ui in [true, false] {
            let (api, _, clear) = lane_draft_fixture();
            let id = api
                .propose_commands(Batch::new("clear", vec![clear]), None)
                .unwrap()
                .draft_id;
            let shown = api.drafts.get(id).unwrap().batch;
            if ui {
                api.adopt_draft_from_trusted_ui(id, true).unwrap();
            } else {
                api.adopt_draft(id).unwrap();
            }
            assert_eq!(
                api.snapshot()
                    .unwrap()
                    .history()
                    .last()
                    .unwrap()
                    .forward_commands(),
                shown.commands
            );
        }
    }
    #[test]
    fn native_lane_adoption_keeps_exact_batch() {
        for ui in [true, false] {
            let (api, _, clear) = lane_draft_fixture();
            let make = || {
                api.propose_commands(Batch::new("clear", vec![clear.clone()]), None)
                    .unwrap()
                    .draft_id
            };
            let adopt = |id| {
                if ui {
                    api.adopt_draft_from_trusted_ui(id, true)
                } else {
                    api.adopt_draft(id)
                }
            };
            let bad = make();
            // A value in the shown batch is no longer accepted by the live processor.
            if let Some(Command::SetEffectParam(p)) = api
                .drafts
                .lock()
                .unwrap()
                .get_mut(&bad)
                .unwrap()
                .batch
                .commands
                .last_mut()
            {
                p.value = 7.0;
            }
            let before = api.snapshot().unwrap().revision();
            assert!(adopt(bad).is_err());
            assert_eq!(api.snapshot().unwrap().revision(), before);
            let id = make();
            // Simulate a draft made while the plug-in was missing.
            api.drafts
                .lock()
                .unwrap()
                .get_mut(&id)
                .unwrap()
                .batch
                .commands
                .truncate(1);
            adopt(id).unwrap();
            assert_eq!(
                api.snapshot()
                    .unwrap()
                    .history()
                    .last()
                    .unwrap()
                    .forward_commands(),
                &[clear]
            );
        }
    }
    #[test]
    fn native_lane_replace_uses_changed_points() {
        let (api, _, clear) = lane_draft_fixture();
        let id = api
            .propose_commands(Batch::new("clear", vec![clear.clone()]), None)
            .unwrap()
            .draft_id;
        let Command::ClearAutomation(c) = &clear else {
            unreachable!()
        };
        let add = Command::AddAutomationPoint(float_core::AddAutomationPoint {
            target: c.target.clone(),
            at: float_core::ClipPlacement::Musical {
                start: float_core::BeatTick::ZERO,
            },
            value: 0.9,
            curve: None,
        });
        let new = api
            .refine_draft(
                id,
                RefineRouting::Replace,
                Batch::new("new", vec![clear.clone(), add, clear]),
                None,
                false,
                None,
            )
            .unwrap()
            .proposal
            .draft_id;
        assert!(
            matches!(api.drafts.get(new).unwrap().batch.commands.last(),Some(Command::SetEffectParam(p)) if p.value==0.9)
        );
    }
    #[test]
    fn native_lane_draft_refinement() {
        let (api, track, clear) = lane_draft_fixture();
        let rename = Command::RenameTrack(float_core::RenameTrack {
            track,
            name: "Pad".into(),
        });
        let make = || {
            let id = api
                .propose_commands(Batch::new("clear", vec![clear.clone()]), None)
                .unwrap()
                .draft_id;
            // Simulate a different playhead at refinement: re-evaluation would return 0.4.
            let mut drafts = api.drafts.lock().unwrap();
            let batch = &mut drafts.get_mut(&id).unwrap().batch;
            let Some(Command::SetEffectParam(p)) = batch.commands.last_mut() else {
                panic!("missing frozen value")
            };
            assert_eq!(p.value, 0.4);
            p.value = 0.35;
            id
        };
        let check = |id| {
            let d = api.drafts.get(id).unwrap();
            assert!(
                matches!(d.batch.commands.last(), Some(Command::SetEffectParam(p)) if p.value == 0.35),
                "{:?}",
                d.batch.commands
            );
        };
        check(make());
        check(
            api.refine_draft_strength(make(), 0.5, None, false)
                .unwrap()
                .proposal
                .draft_id,
        );
        check(
            api.refine_draft(
                make(),
                RefineRouting::Adjust,
                Batch::new("again", vec![clear.clone()]),
                None,
                false,
                None,
            )
            .unwrap()
            .proposal
            .draft_id,
        );
        check(
            api.refine_draft(
                make(),
                RefineRouting::Extend,
                Batch::new("more", vec![clear.clone(), rename]),
                None,
                false,
                None,
            )
            .unwrap()
            .proposal
            .draft_id,
        );
        check(api.edit_draft_plan(make(), vec![0], 0.5).unwrap().draft_id);
    }
    #[test]
    fn preference_log_records_adopted_rejected_refined_and_abandoned() {
        let default_drafts = DraftStore::default();
        let (service, api) = test_api_with_drafts(default_drafts.clone());
        let intent = CreativeIntentId::from_uuid(test_uuid(500));
        api.execute_commands(Batch::new(
            "Set intent",
            vec![Command::SetCreativeIntent(SetCreativeIntent {
                intent,
                scope: IntentScope::Project,
                statement: IntentStatement {
                    text: "prefer clearer alternatives".to_owned(),
                    timestamp_ms: 1,
                },
                preference_log: Vec::new(),
            })],
        ))
        .unwrap();

        let rejected = api
            .propose_commands(test_add_track_batch(501, "Rejected proposal"), Some(intent))
            .unwrap();
        api.reject_draft(rejected.draft_id).unwrap();

        let parent = api
            .propose_commands(test_add_track_batch(502, "Parent proposal"), Some(intent))
            .unwrap();
        api.refine_draft(
            parent.draft_id,
            RefineRouting::Adjust,
            test_add_track_batch(502, "Adjusted proposal"),
            Some("keep structure, adjust wording".to_owned()),
            false,
            None,
        )
        .unwrap();

        let adopted = api
            .propose_commands(test_add_track_batch(503, "Adopted proposal"), Some(intent))
            .unwrap();
        api.adopt_draft(adopted.draft_id).unwrap();

        let expired_api = ToolApi::new_with_draft_store(
            Arc::clone(&service),
            "preference-actions",
            PermissionLevel::ExecuteSafe,
            None,
            DraftStore {
                expiry_ms: -1,
                ..DraftStore::default()
            },
        );
        expired_api
            .propose_commands(
                test_add_track_batch(504, "Abandoned proposal"),
                Some(intent),
            )
            .unwrap();
        expired_api.list_drafts().unwrap();

        let snapshot = service.snapshot().unwrap();
        let actions: Vec<_> = snapshot
            .project()
            .creative_intent(intent)
            .unwrap()
            .preference_log()
            .iter()
            .map(|event| event.action)
            .collect();
        assert!(actions.contains(&PreferenceAction::Rejected));
        assert!(actions.contains(&PreferenceAction::Refined(RefineRouting::Adjust)));
        assert!(actions.contains(&PreferenceAction::Adopted));
        assert!(actions.contains(&PreferenceAction::Abandoned));
    }
}
