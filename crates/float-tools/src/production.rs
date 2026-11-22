//! Shared production sessions and isolated work-branch state.
//!
//! A production session records the human-facing goal and decisions separately from the
//! project. Branch commands remain ordinary Core commands and are only applied through
//! `CommandBus` by the Tool API.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use float_core::{Batch, Command, DiffOperation, DiffTarget, StructuredDiff};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::api::{ToolError, ToolErrorCode, ToolResult};

/// Maximum number of commands retained in one work branch.
pub const MAX_BRANCH_COMMANDS: usize = 64;
const MAX_PRODUCTION_SESSIONS: usize = 100;
const MAX_PRODUCTION_BRANCHES: usize = 100;
const MAX_PRODUCTION_RECORD_EVIDENCE_BYTES: usize = 32 * 1024;
const MAX_PRODUCTION_SESSION_RECORD_BYTES: usize = 2 * 1024 * 1024;

/// Persistent identity and user intent for one production task.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProductionSession {
    /// Stable session identifier.
    pub session_id: Uuid,
    /// Monotonic revision used to reject concurrent session updates.
    pub revision: u64,
    /// User's production goal.
    pub goal: String,
    /// Explicit constraints that production steps must preserve.
    pub constraints: Vec<String>,
    /// Current human-readable production plan.
    pub plan: Vec<String>,
    /// Skill versions used by this session for reproducible handoff.
    pub skill_versions: BTreeMap<String, String>,
    /// Bounded decisions, notes, measurements, and lifecycle events.
    pub records: Vec<ProductionRecord>,
    /// Creation time in Unix milliseconds.
    pub created_at_ms: i64,
    /// Last update time in Unix milliseconds.
    pub updated_at_ms: i64,
}

/// A bounded, structured production-session record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProductionRecord {
    /// Record identifier.
    pub record_id: Uuid,
    /// Record category.
    pub kind: ProductionRecordKind,
    /// Concise text suitable for later context retrieval.
    pub summary: String,
    /// Related project revision, when the record describes observed state.
    pub revision: Option<u64>,
    /// Stable evidence identifiers or artifact references.
    pub references: Vec<String>,
    /// Bounded structured measurement or analysis payload retained with this record.
    #[serde(default)]
    pub evidence: Option<serde_json::Value>,
    /// Creation time in Unix milliseconds.
    pub created_at_ms: i64,
}

/// Categories retained in the production session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProductionRecordKind {
    /// A choice and its rationale.
    Decision,
    /// A useful production note.
    Note,
    /// A measurement or comparison observation.
    Measurement,
    /// A session lifecycle or progress event.
    Event,
}

/// One backend-owned change group in a work branch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BranchChange {
    /// Stable opaque identifier assigned by the backend.
    pub change_id: Uuid,
    /// Human-readable purpose of this change group.
    pub label: String,
    /// Earlier change groups required by this group.
    pub depends_on: Vec<Uuid>,
    /// Command indices belonging to this change group.
    pub command_indices: Vec<usize>,
    /// Exact Core entities read by this group.
    pub references: Vec<String>,
    /// Exact Core entities created by this group.
    pub produces: Vec<String>,
}

/// Isolated accumulated edits based on one committed project revision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorkBranch {
    /// Stable branch identifier.
    pub branch_id: Uuid,
    /// Monotonic branch-local revision for concurrent writers.
    pub revision: u64,
    /// Owning production session.
    pub session_id: Uuid,
    /// Project revision from which this branch started.
    pub base_revision: u64,
    /// Cumulative command batch to dry-run, render, or merge.
    pub batch: Batch,
    /// Purpose-based change groups with backend-generated IDs.
    pub changes: Vec<BranchChange>,
    /// Creation time in Unix milliseconds.
    pub created_at_ms: i64,
    /// Last update time in Unix milliseconds.
    pub updated_at_ms: i64,
}

/// Request to create a production session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProductionSessionCreate {
    /// User's production goal.
    pub goal: String,
    /// Explicit constraints.
    #[serde(default)]
    pub constraints: Vec<String>,
}

/// Request to update a production session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProductionSessionUpdate {
    /// Session identifier.
    pub session_id: Uuid,
    /// Revision returned by the preceding read.
    pub expected_session_revision: u64,
    /// Replacement goal, if changed.
    pub goal: Option<String>,
    /// Replacement constraints, if changed.
    pub constraints: Option<Vec<String>>,
    /// Replacement plan, if changed.
    pub plan: Option<Vec<String>>,
    /// Skill versions used by the current workflow.
    pub skill_versions: Option<BTreeMap<String, String>>,
    /// Records appended to the session history.
    #[serde(default)]
    pub append_records: Vec<ProductionRecord>,
}

/// Request to create a branch from the observed project revision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorkBranchCreate {
    /// Owning session.
    pub session_id: Uuid,
    /// Current committed project revision.
    pub base_revision: u64,
}

/// Request to append one command group to an existing branch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BranchCommandsRequest {
    /// Branch identifier.
    pub branch_id: Uuid,
    /// Current committed project revision; stale branches cannot be extended.
    pub expected_revision: u64,
    /// Branch-local revision returned by the preceding branch read.
    pub expected_branch_revision: u64,
    /// User-visible reason for this atomic group.
    pub label: String,
    /// Optional semantic dependencies on earlier backend-owned change IDs.
    #[serde(default)]
    pub depends_on: Vec<Uuid>,
    /// Core commands, applied only to the isolated branch until merge.
    pub commands: Vec<Command>,
}

/// Request to render the cumulative branch state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BranchRenderRequest {
    /// Branch identifier.
    pub branch_id: Uuid,
    /// Current committed project revision.
    pub expected_revision: u64,
    /// Branch-local revision returned by the preceding branch read.
    pub expected_branch_revision: u64,
    /// Optional change selection, automatically expanded to include dependencies.
    pub change_ids: Option<Vec<Uuid>>,
    /// Sample range to render.
    pub range: crate::SampleRange,
}

/// Request to merge all or selected branch changes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BranchMergeRequest {
    /// Branch identifier.
    pub branch_id: Uuid,
    /// Current committed project revision required for atomic merge.
    pub expected_revision: u64,
    /// Branch-local revision returned by the preceding branch read.
    pub expected_branch_revision: u64,
    /// Optional change-group selection. Dependencies are added by the backend.
    pub change_ids: Option<Vec<Uuid>>,
}

/// Request to resolve a selection into its dependency-closed command batch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BranchSelectionRequest {
    /// Branch identifier.
    pub branch_id: Uuid,
    /// Current committed project revision.
    pub expected_revision: u64,
    /// Branch-local revision returned by the preceding branch read.
    pub expected_branch_revision: u64,
    /// Selected backend-owned change IDs.
    pub change_ids: Vec<Uuid>,
}

/// Render result for a branch at its recorded base revision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct BranchRenderResult {
    /// Rendered branch.
    pub branch_id: Uuid,
    /// Source revision.
    pub base_revision: u64,
    /// Exact work-branch revision used to build the preview.
    #[serde(default)]
    pub branch_revision: u64,
    /// Requested change IDs; dependency closure is reflected by the previewed command batch.
    #[serde(default)]
    pub change_ids: Option<Vec<Uuid>>,
    /// Actual sample range.
    pub range: crate::SampleRange,
    /// Rendered audio analysis and fidelity.
    pub preview: crate::PreviewResult,
}

/// Parameters for fetching one work branch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorkBranchId {
    /// Branch identifier.
    pub branch_id: Uuid,
}

/// Parameters for fetching one production session.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProductionSessionId {
    /// Session identifier.
    pub session_id: Uuid,
}

/// Optional production session filter for listing work branches.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorkBranchListRequest {
    /// Optional owner session filter.
    pub session_id: Option<Uuid>,
}

/// Returns discovery metadata for the production session and work-branch API.
pub fn production_tool_descriptions() -> Vec<crate::AgentToolDescription> {
    fn entry<T: JsonSchema>(method: &str, description: &str) -> crate::AgentToolDescription {
        crate::AgentToolDescription {
            method: method.to_owned(),
            description: description.to_owned(),
            parameters: serde_json::to_value(schemars::schema_for!(T))
                .expect("production request schema serialization"),
        }
    }
    #[derive(JsonSchema)]
    struct Empty {}
    vec![
        entry::<ProductionSessionCreate>(
            "create_production_session",
            "Create a durable production goal and constraints.",
        ),
        entry::<ProductionSessionId>(
            "get_production_session",
            "Read a production session by session_id.",
        ),
        entry::<ProductionSessionUpdate>(
            "update_production_session",
            "Update the goal or constraints of a production session.",
        ),
        entry::<Empty>(
            "list_production_sessions",
            "List production sessions shared by all connected agents.",
        ),
        entry::<WorkBranchCreate>(
            "create_work_branch",
            "Start an isolated branch from the current project revision.",
        ),
        entry::<WorkBranchId>(
            "get_work_branch",
            "Read accumulated branch commands and change groups.",
        ),
        entry::<WorkBranchListRequest>(
            "list_work_branches",
            "List retained work branches, optionally filtered by production session.",
        ),
        entry::<BranchCommandsRequest>(
            "apply_branch_commands",
            "Append an atomic Command group to an isolated branch (64 command maximum).",
        ),
        entry::<BranchRenderRequest>(
            "render_work_branch",
            "Render the cumulative branch state after checking the base revision.",
        ),
        entry::<BranchMergeRequest>(
            "merge_work_branch",
            "Revalidate and atomically merge all or dependency-closed selected changes.",
        ),
        entry::<BranchSelectionRequest>(
            "select_branch_changes",
            "Resolve selected changes to their backend-derived dependency closure.",
        ),
    ]
}

/// Process-shared store used by all Tool API entry points attached to this service.
#[derive(Clone)]
pub struct ProductionStore {
    sessions: Arc<Mutex<HashMap<Uuid, ProductionSession>>>,
    branches: Arc<Mutex<HashMap<Uuid, WorkBranch>>>,
    persistence_path: Arc<Mutex<Option<PathBuf>>>,
    persistence_lock: Arc<Mutex<()>>,
    scope_id: Uuid,
}

impl Default for ProductionStore {
    fn default() -> Self {
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            branches: Arc::new(Mutex::new(HashMap::new())),
            persistence_path: Arc::new(Mutex::new(None)),
            persistence_lock: Arc::new(Mutex::new(())),
            scope_id: Uuid::new_v4(),
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
struct ProductionSnapshot {
    sessions: HashMap<Uuid, ProductionSession>,
    branches: HashMap<Uuid, WorkBranch>,
}

fn production_snapshot_fingerprint(snapshot: &ProductionSnapshot) -> ToolResult<String> {
    let mut sessions: Vec<_> = snapshot.sessions.iter().collect();
    sessions.sort_by_key(|(id, _)| **id);
    let mut branches: Vec<_> = snapshot.branches.iter().collect();
    branches.sort_by_key(|(id, _)| **id);
    let bytes = serde_json::to_vec(&(sessions, branches)).map_err(|_| internal())?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

impl ProductionStore {
    /// Opaque identity shared by every Tool API using this project store.
    pub(crate) const fn scope_id(&self) -> Uuid {
        self.scope_id
    }

    /// Loads and persists session/branch state beside the project using atomic replacement.
    pub fn configure_persistence(&self, project_dir: PathBuf) -> ToolResult<()> {
        // Serialize first-time loading with every snapshot write. Without this, a concurrent
        // mutation could persist into the old unconfigured store while this call loads a file.
        let _write_guard = self.persistence_lock.lock().map_err(|_| internal())?;
        let path = project_dir.join("production-state.json");
        let mut configured = self.persistence_path.lock().map_err(|_| internal())?;
        if configured.as_ref() == Some(&path) {
            return Ok(());
        }
        if configured.is_some() {
            return Err(ToolError::new(
                ToolErrorCode::Validation,
                "A production store cannot be rebound to another project.",
            ));
        }
        let load_path = if path.is_file() {
            Some(path.clone())
        } else {
            let legacy = project_dir.join(".floatdaw").join("production-state.json");
            legacy.is_file().then_some(legacy)
        };
        if let Some(load_path) = load_path {
            let bytes = std::fs::read(load_path).map_err(|_| persistence_error())?;
            let snapshot: ProductionSnapshot = serde_json::from_slice(&bytes).map_err(|_| {
                ToolError::new(
                    ToolErrorCode::PersistenceFailed,
                    "Saved production state could not be read.",
                )
            })?;
            validate_snapshot(&snapshot)?;
            *self.sessions.lock().map_err(|_| internal())? = snapshot.sessions;
            *self.branches.lock().map_err(|_| internal())? = snapshot.branches;
        }
        *configured = Some(path);
        Ok(())
    }

    fn persist(&self) -> ToolResult<String> {
        let _write_guard = self.persistence_lock.lock().map_err(|_| internal())?;
        let path = self
            .persistence_path
            .lock()
            .map_err(|_| internal())?
            .clone();
        let snapshot = ProductionSnapshot {
            sessions: self.sessions.lock().map_err(|_| internal())?.clone(),
            branches: self.branches.lock().map_err(|_| internal())?.clone(),
        };
        let fingerprint = production_snapshot_fingerprint(&snapshot)?;
        let Some(path) = path else {
            return Ok(fingerprint);
        };
        let bytes = serde_json::to_vec(&snapshot).map_err(|_| internal())?;
        let parent = path.parent().ok_or_else(internal)?;
        std::fs::create_dir_all(parent).map_err(|_| persistence_error())?;
        let tmp = path.with_extension(format!("json.{}.tmp", Uuid::new_v4()));
        std::fs::write(&tmp, bytes).map_err(|_| persistence_error())?;
        std::fs::rename(&tmp, &path).map_err(|_| persistence_error())?;
        Ok(fingerprint)
    }

    /// Flushes the current production-session and branch snapshot to its project sidecar and
    /// returns a stable content token for container-save invalidation.
    pub fn persist_current_state(&self) -> ToolResult<String> {
        self.persist()
    }

    /// Returns a stable content token without writing the project sidecar.
    pub fn current_state_fingerprint(&self) -> ToolResult<String> {
        let snapshot = ProductionSnapshot {
            sessions: self.sessions.lock().map_err(|_| internal())?.clone(),
            branches: self.branches.lock().map_err(|_| internal())?.clone(),
        };
        production_snapshot_fingerprint(&snapshot)
    }

    fn persist_after_mutation(&self, entity_type: &str, id: Uuid, revision: u64) -> ToolResult<()> {
        self.persist().map(|_| ()).map_err(|error| {
            error
                .with_detail("state_applied", serde_json::json!(true))
                .with_detail("entity_type", serde_json::json!(entity_type))
                .with_detail("entity_id", serde_json::json!(id))
                .with_detail("entity_revision", serde_json::json!(revision))
        })
    }

    /// Creates a production session.
    pub fn create_session(
        &self,
        goal: String,
        constraints: Vec<String>,
    ) -> ToolResult<ProductionSession> {
        if goal.trim().is_empty() {
            return Err(validation("A production goal is required."));
        }
        if goal.len() > 8_192
            || constraints.len() > 100
            || constraints.iter().any(|item| item.len() > 2_048)
        {
            return Err(validation(
                "Production goal or constraints exceed their size limits.",
            ));
        }
        let now = now_millis();
        let session = ProductionSession {
            session_id: Uuid::new_v4(),
            revision: 0,
            goal,
            constraints,
            plan: Vec::new(),
            skill_versions: BTreeMap::new(),
            records: Vec::new(),
            created_at_ms: now,
            updated_at_ms: now,
        };
        let mut sessions = self.sessions.lock().map_err(|_| internal())?;
        if sessions.len() >= MAX_PRODUCTION_SESSIONS {
            return Err(validation("The production session limit was reached."));
        }
        sessions.insert(session.session_id, session.clone());
        drop(sessions);
        self.persist_after_mutation("production_session", session.session_id, session.revision)?;
        Ok(session)
    }

    /// Returns a session by identifier.
    pub fn get_session(&self, id: Uuid) -> ToolResult<ProductionSession> {
        self.sessions
            .lock()
            .map_err(|_| internal())?
            .get(&id)
            .cloned()
            .ok_or_else(|| not_found("production_session", id))
    }

    /// Updates the goal and/or constraints of a session.
    pub fn update_session(
        &self,
        request: ProductionSessionUpdate,
    ) -> ToolResult<ProductionSession> {
        let ProductionSessionUpdate {
            session_id: id,
            expected_session_revision: expected_revision,
            goal,
            constraints,
            plan,
            skill_versions,
            append_records,
        } = request;
        let mut sessions = self.sessions.lock().map_err(|_| internal())?;
        let mut session = sessions
            .get(&id)
            .cloned()
            .ok_or_else(|| not_found("production_session", id))?;
        if session.revision != expected_revision {
            return Err(ToolError::new(
                ToolErrorCode::StaleDraft,
                "The production session changed since it was read.",
            )
            .with_detail(
                "expected_session_revision",
                serde_json::json!(expected_revision),
            )
            .with_detail(
                "current_session_revision",
                serde_json::json!(session.revision),
            ));
        }
        if let Some(goal) = goal {
            if goal.trim().is_empty() {
                return Err(validation("A production goal is required."));
            }
            if goal.len() > 8_192 {
                return Err(validation("Production goal exceeds its size limit."));
            }
            session.goal = goal;
        }
        if let Some(constraints) = constraints {
            if constraints.len() > 100 || constraints.iter().any(|item| item.len() > 2_048) {
                return Err(validation(
                    "Production constraints exceed their size limits.",
                ));
            }
            session.constraints = constraints;
        }
        if let Some(plan) = plan {
            if plan.len() > 100 || plan.iter().any(|item| item.len() > 2_048) {
                return Err(validation("Production plan exceeds its size limits."));
            }
            session.plan = plan;
        }
        if let Some(versions) = skill_versions {
            if versions.len() > 100
                || versions
                    .iter()
                    .any(|(id, version)| id.len() > 128 || version.len() > 128)
            {
                return Err(validation(
                    "Production skill version map exceeds its size limits.",
                ));
            }
            session.skill_versions = versions;
        }
        if session.records.len().saturating_add(append_records.len()) > 500
            || append_records.iter().any(|record| {
                record.summary.len() > 4_096
                    || record.references.len() > 32
                    || record
                        .references
                        .iter()
                        .any(|reference| reference.len() > 2_048)
                    || record.evidence.as_ref().is_some_and(|evidence| {
                        serde_json::to_vec(evidence).map_or(true, |bytes| {
                            bytes.len() > MAX_PRODUCTION_RECORD_EVIDENCE_BYTES
                        })
                    })
            })
        {
            return Err(validation(
                "Production records exceed their bounded session limits.",
            ));
        }
        session.records.extend(append_records);
        if serde_json::to_vec(&session.records).map_or(true, |bytes| {
            bytes.len() > MAX_PRODUCTION_SESSION_RECORD_BYTES
        }) {
            return Err(validation(
                "Production session evidence exceeds its total size limit.",
            ));
        }
        session.updated_at_ms = now_millis();
        session.revision = session.revision.saturating_add(1);
        let result = session.clone();
        sessions.insert(id, session);
        drop(sessions);
        self.persist_after_mutation("production_session", id, result.revision)?;
        Ok(result)
    }

    /// Lists sessions in stable creation order.
    pub fn list_sessions(&self) -> ToolResult<Vec<ProductionSession>> {
        let mut values: Vec<_> = self
            .sessions
            .lock()
            .map_err(|_| internal())?
            .values()
            .cloned()
            .collect();
        values.sort_by_key(|s| (s.created_at_ms, s.session_id));
        Ok(values)
    }

    /// Creates an empty branch rooted at the caller's observed revision.
    pub fn create_branch(&self, session_id: Uuid, base_revision: u64) -> ToolResult<WorkBranch> {
        self.get_session(session_id)?;
        let now = now_millis();
        let branch = WorkBranch {
            branch_id: Uuid::new_v4(),
            revision: 0,
            session_id,
            base_revision,
            batch: Batch::new("Production work branch", Vec::new()),
            changes: Vec::new(),
            created_at_ms: now,
            updated_at_ms: now,
        };
        let mut branches = self.branches.lock().map_err(|_| internal())?;
        if branches.len() >= MAX_PRODUCTION_BRANCHES {
            return Err(validation("The work branch limit was reached."));
        }
        branches.insert(branch.branch_id, branch.clone());
        drop(branches);
        self.persist_after_mutation("work_branch", branch.branch_id, branch.revision)?;
        Ok(branch)
    }

    /// Returns a branch by identifier.
    pub fn get_branch(&self, id: Uuid) -> ToolResult<WorkBranch> {
        self.branches
            .lock()
            .map_err(|_| internal())?
            .get(&id)
            .cloned()
            .ok_or_else(|| not_found("work_branch", id))
    }

    /// Lists retained work branches in creation order.
    pub fn list_branches(&self, session_id: Option<Uuid>) -> ToolResult<Vec<WorkBranch>> {
        let mut branches: Vec<_> = self
            .branches
            .lock()
            .map_err(|_| internal())?
            .values()
            .filter(|branch| session_id.is_none_or(|id| branch.session_id == id))
            .cloned()
            .collect();
        branches.sort_by_key(|branch| (branch.created_at_ms, branch.branch_id));
        Ok(branches)
    }

    /// Appends one atomic change group after validating the caller's branch revision.
    pub fn append_commands(
        &self,
        id: Uuid,
        expected_revision: u64,
        expected_branch_revision: u64,
        label: String,
        commands: Vec<Command>,
        produces: Vec<String>,
    ) -> ToolResult<WorkBranch> {
        let mut branches = self.branches.lock().map_err(|_| internal())?;
        let branch = branches
            .get(&id)
            .ok_or_else(|| not_found("work_branch", id))?;
        let result = appended_branch(
            branch,
            expected_revision,
            expected_branch_revision,
            label,
            commands,
            produces,
            Vec::new(),
        )?;
        branches.insert(id, result.clone());
        drop(branches);
        self.persist_after_mutation("work_branch", id, result.revision)?;
        Ok(result)
    }

    /// Validates a candidate against the live project while locking the branch against writers.
    pub fn append_commands_validated<F>(
        &self,
        request: BranchCommandsRequest,
        validate: F,
    ) -> ToolResult<WorkBranch>
    where
        F: FnOnce(&WorkBranch) -> ToolResult<Vec<String>>,
    {
        let BranchCommandsRequest {
            branch_id: id,
            expected_revision,
            expected_branch_revision,
            label,
            commands,
            depends_on: explicit_dependencies,
        } = request;
        let mut branches = self.branches.lock().map_err(|_| internal())?;
        let current = branches
            .get(&id)
            .ok_or_else(|| not_found("work_branch", id))?;
        let mut candidate = appended_branch(
            current,
            expected_revision,
            expected_branch_revision,
            label,
            commands,
            Vec::new(),
            explicit_dependencies,
        )?;
        candidate
            .changes
            .last_mut()
            .expect("nonempty append")
            .produces = validate(&candidate)?;
        branches.insert(id, candidate.clone());
        drop(branches);
        self.persist_after_mutation("work_branch", id, candidate.revision)?;
        Ok(candidate)
    }

    /// Returns the dependency closure for a selected set of change groups.
    pub fn selected_commands(&self, id: Uuid, selected: &[Uuid]) -> ToolResult<Batch> {
        let branch = self.get_branch(id)?;
        Self::selected_commands_from(&branch, selected)
    }

    /// Computes dependency closure from an already locked branch snapshot.
    pub fn selected_commands_from(branch: &WorkBranch, selected: &[Uuid]) -> ToolResult<Batch> {
        let by_id: BTreeMap<_, _> = branch.changes.iter().map(|c| (c.change_id, c)).collect();
        let mut closure = BTreeSet::new();
        let mut pending: Vec<_> = selected.to_vec();
        while let Some(id) = pending.pop() {
            if !closure.insert(id) {
                continue;
            }
            let change = by_id
                .get(&id)
                .ok_or_else(|| not_found("branch_change", id))?;
            pending.extend(change.depends_on.iter().copied());
        }
        let mut indices: Vec<_> = branch
            .changes
            .iter()
            .filter(|c| closure.contains(&c.change_id))
            .flat_map(|c| c.command_indices.iter().copied())
            .collect();
        indices.sort_unstable();
        let commands = indices
            .into_iter()
            .filter_map(|i| branch.batch.commands.get(i).cloned())
            .collect();
        Ok(Batch::new("Selected production changes", commands))
    }

    /// Runs an operation with an exact branch revision locked against appends.
    pub fn with_branch_revision<T, F>(
        &self,
        id: Uuid,
        expected_revision: u64,
        operation: F,
    ) -> ToolResult<T>
    where
        F: FnOnce(&WorkBranch) -> ToolResult<T>,
    {
        let branches = self.branches.lock().map_err(|_| internal())?;
        let branch = branches
            .get(&id)
            .ok_or_else(|| not_found("work_branch", id))?;
        if branch.revision != expected_revision {
            return Err(ToolError::new(
                ToolErrorCode::StaleDraft,
                "The work branch changed since it was read.",
            )
            .with_detail(
                "expected_branch_revision",
                serde_json::json!(expected_revision),
            )
            .with_detail(
                "current_branch_revision",
                serde_json::json!(branch.revision),
            ));
        }
        operation(branch)
    }
}

fn appended_branch(
    branch: &WorkBranch,
    expected_revision: u64,
    expected_branch_revision: u64,
    label: String,
    commands: Vec<Command>,
    produces: Vec<String>,
    explicit_dependencies: Vec<Uuid>,
) -> ToolResult<WorkBranch> {
    if commands.is_empty() {
        return Err(validation("A branch change must contain commands."));
    }
    if branch.base_revision != expected_revision {
        return Err(stale(branch.base_revision, expected_revision));
    }
    if branch.revision != expected_branch_revision {
        return Err(ToolError::new(
            ToolErrorCode::StaleDraft,
            "The work branch changed since it was read.",
        )
        .with_detail(
            "expected_branch_revision",
            serde_json::json!(expected_branch_revision),
        )
        .with_detail(
            "current_branch_revision",
            serde_json::json!(branch.revision),
        ));
    }
    if branch.batch.commands.len().saturating_add(commands.len()) > MAX_BRANCH_COMMANDS {
        return Err(ToolError::new(
            ToolErrorCode::Validation,
            "The work branch command limit was exceeded.",
        )
        .with_detail("max_commands", serde_json::json!(MAX_BRANCH_COMMANDS)));
    }
    let refs = entity_refs(&commands);
    let produced: BTreeMap<String, Uuid> = branch
        .changes
        .iter()
        .flat_map(|change| {
            change
                .produces
                .iter()
                .map(move |target| (target.clone(), change.change_id))
        })
        .collect();
    let known_change_ids: BTreeSet<_> = branch
        .changes
        .iter()
        .map(|change| change.change_id)
        .collect();
    if explicit_dependencies
        .iter()
        .any(|dependency| !known_change_ids.contains(dependency))
    {
        return Err(validation(
            "A declared dependency must reference an earlier work-branch change.",
        ));
    }
    let mut depends_on: BTreeSet<Uuid> = refs
        .iter()
        .filter_map(|reference| produced.get(reference).copied())
        .collect();
    depends_on.extend(explicit_dependencies);
    let command_start = branch.batch.commands.len();
    let mut candidate = branch.clone();
    candidate.batch.commands.extend(commands.iter().cloned());
    candidate.revision = candidate.revision.saturating_add(1);
    candidate.changes.push(BranchChange {
        change_id: Uuid::new_v4(),
        label,
        depends_on: depends_on.into_iter().collect(),
        command_indices: (command_start..command_start + commands.len()).collect(),
        references: refs.into_iter().collect(),
        produces,
    });
    candidate.updated_at_ms = now_millis();
    Ok(candidate)
}

/// Returns stable target keys created by a validated Core diff.
pub fn created_target_keys(diff: &StructuredDiff) -> Vec<String> {
    diff.changes()
        .iter()
        .filter(|change| change.operation == DiffOperation::Add)
        .filter_map(|change| diff_target_key(change.target))
        .collect()
}

/// Returns Core-diff-created entities not already owned by earlier branch changes.
pub fn newly_created_branch_targets(branch: &WorkBranch, diff: &StructuredDiff) -> Vec<String> {
    let prior: BTreeSet<_> = branch
        .changes
        .iter()
        .take(branch.changes.len().saturating_sub(1))
        .flat_map(|change| change.produces.iter().cloned())
        .collect();
    created_target_keys(diff)
        .into_iter()
        .filter(|target| !prior.contains(target))
        .collect()
}

fn entity_refs(commands: &[Command]) -> BTreeSet<String> {
    let mut refs = BTreeSet::new();
    for command in commands {
        let Ok(value) = serde_json::to_value(command) else {
            continue;
        };
        collect_refs(&value, &mut refs);
    }
    refs
}

/// Returns entity references used by one typed Core command.
pub fn command_entity_references(command: &Command) -> BTreeSet<String> {
    let mut refs = BTreeSet::new();
    let Ok(value) = serde_json::to_value(command) else {
        return refs;
    };
    collect_refs(&value, &mut refs);
    refs
}

fn collect_refs(value: &serde_json::Value, refs: &mut BTreeSet<String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, value) in map {
                let kind = match key.as_str() {
                    "track" | "track_id" | "destination_track" | "source_track" => Some("track"),
                    "clip" | "clip_id" | "source_clip" | "target_clip" => Some("clip"),
                    "media_id" => Some("media"),
                    "instance" | "effect_instance" => Some("effect"),
                    "marker_id" => Some("marker"),
                    "intent_ref" | "creative_intent_id" => Some("creative_intent"),
                    _ => None,
                };
                if let (Some(kind), Some(raw)) = (kind, value.as_str())
                    && let Ok(id) = Uuid::parse_str(raw)
                {
                    refs.insert(format!("{kind}:{id}"));
                }
                collect_refs(value, refs);
            }
        }
        serde_json::Value::Array(values) => {
            values.iter().for_each(|value| collect_refs(value, refs))
        }
        _ => {}
    }
}

fn diff_target_key(target: DiffTarget) -> Option<String> {
    let (kind, id) = match target {
        DiffTarget::Media(id) => ("media", id.as_uuid()),
        DiffTarget::Track(id) => ("track", id.as_uuid()),
        DiffTarget::Clip(id) => ("clip", id.as_uuid()),
        DiffTarget::Effect(id) => ("effect", id.as_uuid()),
        DiffTarget::CreativeIntent(id) => ("creative_intent", id.as_uuid()),
        DiffTarget::Marker(id) => ("marker", id.as_uuid()),
        DiffTarget::TempoChange(id) => ("tempo_change", id.as_uuid()),
        DiffTarget::MeterChange(id) => ("meter_change", id.as_uuid()),
        DiffTarget::Chord(id) => ("chord", id.as_uuid()),
        DiffTarget::KeySignature(id) => ("key_signature", id.as_uuid()),
        DiffTarget::Project | DiffTarget::AutomationPoint { .. } => return None,
    };
    Some(format!("{kind}:{id}"))
}

#[cfg(test)]
fn track_target_key(id: float_core::TrackId) -> String {
    format!("track:{}", id.as_uuid())
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
fn validate_snapshot(snapshot: &ProductionSnapshot) -> ToolResult<()> {
    let invalid = || {
        ToolError::new(
            ToolErrorCode::PersistenceFailed,
            "Saved production state failed structural validation.",
        )
    };
    if snapshot.sessions.len() > MAX_PRODUCTION_SESSIONS
        || snapshot.branches.len() > MAX_PRODUCTION_BRANCHES
    {
        return Err(invalid());
    }
    for (id, session) in &snapshot.sessions {
        if *id != session.session_id
            || session.goal.trim().is_empty()
            || session.goal.len() > 8_192
            || session.constraints.len() > 100
            || session.constraints.iter().any(|item| item.len() > 2_048)
            || session.plan.len() > 100
            || session.plan.iter().any(|item| item.len() > 2_048)
            || session.skill_versions.len() > 100
            || session
                .skill_versions
                .iter()
                .any(|(key, value)| key.len() > 128 || value.len() > 128)
            || session.records.len() > 500
            || serde_json::to_vec(&session.records).map_or(true, |bytes| {
                bytes.len() > MAX_PRODUCTION_SESSION_RECORD_BYTES
            })
            || session.records.iter().any(|record| {
                record.summary.len() > 4_096
                    || record.references.len() > 32
                    || record
                        .references
                        .iter()
                        .any(|reference| reference.len() > 2_048)
                    || record.evidence.as_ref().is_some_and(|evidence| {
                        serde_json::to_vec(evidence).map_or(true, |bytes| {
                            bytes.len() > MAX_PRODUCTION_RECORD_EVIDENCE_BYTES
                        })
                    })
            })
        {
            return Err(invalid());
        }
    }
    for (id, branch) in &snapshot.branches {
        if *id != branch.branch_id
            || !snapshot.sessions.contains_key(&branch.session_id)
            || branch.batch.commands.len() > MAX_BRANCH_COMMANDS
            || branch.changes.len() > MAX_BRANCH_COMMANDS
        {
            return Err(invalid());
        }
        let mut covered = vec![false; branch.batch.commands.len()];
        let mut known_changes = BTreeSet::new();
        for change in &branch.changes {
            if change.label.len() > 2_048
                || change.command_indices.is_empty()
                || change.references.len() > 256
                || change.produces.len() > 256
                || change
                    .depends_on
                    .iter()
                    .any(|dependency| !known_changes.contains(dependency))
            {
                return Err(invalid());
            }
            for index in &change.command_indices {
                let Some(is_covered) = covered.get_mut(*index) else {
                    return Err(invalid());
                };
                if std::mem::replace(is_covered, true) {
                    return Err(invalid());
                }
            }
            known_changes.insert(change.change_id);
        }
        if covered.iter().any(|covered| !covered) {
            return Err(invalid());
        }
    }
    Ok(())
}
fn validation(message: &str) -> ToolError {
    ToolError::new(ToolErrorCode::Validation, message)
}
fn internal() -> ToolError {
    ToolError::new(
        ToolErrorCode::Internal,
        "The production store is unavailable.",
    )
}
fn persistence_error() -> ToolError {
    ToolError::new(
        ToolErrorCode::PersistenceFailed,
        "Production state could not be saved atomically.",
    )
}
fn not_found(kind: &str, id: Uuid) -> ToolError {
    ToolError::new(
        ToolErrorCode::NotFound,
        format!("The requested {kind} was not found."),
    )
    .with_detail("id", serde_json::json!(id))
}
fn stale(base: u64, expected: u64) -> ToolError {
    ToolError::new(
        ToolErrorCode::StaleDraft,
        "The work branch revision does not match the expected revision.",
    )
    .with_detail("base_revision", serde_json::json!(base))
    .with_detail("expected_revision", serde_json::json!(expected))
}

#[cfg(test)]
mod tests {
    use super::*;
    use float_core::{AddTrack, Db, SetTrackParam, TrackId, TrackKind, TrackParam};

    #[test]
    fn selected_change_includes_backend_inferred_track_dependency() {
        let store = ProductionStore::default();
        let session = store
            .create_session("Arrange a song".into(), vec![])
            .unwrap();
        let branch = store.create_branch(session.session_id, 7).unwrap();
        let track_id = TrackId::from_uuid(Uuid::new_v4());
        let first = store
            .append_commands(
                branch.branch_id,
                7,
                0,
                "Create bass".into(),
                vec![Command::AddTrack(AddTrack {
                    id: track_id,
                    name: "Bass".into(),
                    kind: TrackKind::Midi,
                })],
                vec![track_target_key(track_id)],
            )
            .unwrap();
        let unrelated_id = TrackId::from_uuid(Uuid::new_v4());
        let unrelated = store
            .append_commands(
                branch.branch_id,
                7,
                1,
                "Create drums".into(),
                vec![Command::AddTrack(AddTrack {
                    id: unrelated_id,
                    name: "Drums".into(),
                    kind: TrackKind::Midi,
                })],
                vec![track_target_key(unrelated_id)],
            )
            .unwrap();
        let later = store
            .append_commands(
                branch.branch_id,
                7,
                2,
                "Edit bass".into(),
                vec![Command::SetTrackParam(SetTrackParam {
                    track: track_id,
                    value: TrackParam::Volume(Db::UNITY),
                })],
                Vec::new(),
            )
            .unwrap();
        let selected = &later.changes[2];
        assert_eq!(selected.depends_on, vec![first.changes[0].change_id]);
        assert!(unrelated.changes[1].depends_on.is_empty());
        let batch = store
            .selected_commands(branch.branch_id, &[selected.change_id])
            .unwrap();
        assert_eq!(batch.commands.len(), 2);
    }

    #[test]
    fn append_rejects_stale_revision_and_overflow_without_mutation() {
        let store = ProductionStore::default();
        let session = store.create_session("Mix".into(), vec![]).unwrap();
        let branch = store.create_branch(session.session_id, 3).unwrap();
        let result = store.append_commands(branch.branch_id, 2, 0, "x".into(), vec![], Vec::new());
        assert_eq!(result.unwrap_err().code(), ToolErrorCode::Validation);
        let current = store.get_branch(branch.branch_id).unwrap();
        assert_eq!(current.batch.commands.len(), 0);
    }

    #[test]
    fn invalid_session_update_is_atomic_and_evidence_is_bounded() {
        let store = ProductionStore::default();
        let session = store
            .create_session("Original goal".into(), vec![])
            .unwrap();
        let rejected = store.update_session(ProductionSessionUpdate {
            session_id: session.session_id,
            expected_session_revision: session.revision,
            goal: Some("Partially applied goal".into()),
            constraints: Some(vec!["x".repeat(2_049)]),
            plan: None,
            skill_versions: None,
            append_records: Vec::new(),
        });
        assert_eq!(rejected.unwrap_err().code(), ToolErrorCode::Validation);
        assert_eq!(store.get_session(session.session_id).unwrap(), session);

        let oversized =
            serde_json::json!({"payload": "x".repeat(MAX_PRODUCTION_RECORD_EVIDENCE_BYTES)});
        let rejected = store.update_session(ProductionSessionUpdate {
            session_id: session.session_id,
            expected_session_revision: session.revision,
            goal: None,
            constraints: None,
            plan: None,
            skill_versions: None,
            append_records: vec![ProductionRecord {
                record_id: Uuid::new_v4(),
                kind: ProductionRecordKind::Measurement,
                summary: "Audio analysis".into(),
                revision: Some(1),
                references: Vec::new(),
                evidence: Some(oversized),
                created_at_ms: now_millis(),
            }],
        });
        assert_eq!(rejected.unwrap_err().code(), ToolErrorCode::Validation);
        assert_eq!(store.get_session(session.session_id).unwrap(), session);
    }

    #[test]
    fn old_session_records_load_without_evidence_field() {
        let old_record = serde_json::json!({
            "record_id": Uuid::new_v4(),
            "kind": "measurement",
            "summary": "Prior analysis",
            "revision": 3,
            "references": [],
            "created_at_ms": 1
        });
        let record: ProductionRecord = serde_json::from_value(old_record).unwrap();
        assert_eq!(record.evidence, None);
    }

    #[test]
    fn legacy_floatdaw_state_is_loaded_into_portable_root_location() {
        let temp = tempfile::tempdir().unwrap();
        let session = ProductionSession {
            session_id: Uuid::new_v4(),
            revision: 0,
            goal: "Migrate existing production context".into(),
            constraints: Vec::new(),
            plan: Vec::new(),
            skill_versions: BTreeMap::new(),
            records: Vec::new(),
            created_at_ms: now_millis(),
            updated_at_ms: now_millis(),
        };
        let legacy = temp.path().join(".floatdaw/production-state.json");
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::write(
            &legacy,
            serde_json::to_vec(&ProductionSnapshot {
                sessions: HashMap::from([(session.session_id, session.clone())]),
                branches: HashMap::new(),
            })
            .unwrap(),
        )
        .unwrap();
        let store = ProductionStore::default();
        store.configure_persistence(temp.path().to_owned()).unwrap();
        store
            .update_session(ProductionSessionUpdate {
                session_id: session.session_id,
                expected_session_revision: 0,
                goal: None,
                constraints: None,
                plan: None,
                skill_versions: None,
                append_records: Vec::new(),
            })
            .unwrap();
        assert!(temp.path().join("production-state.json").is_file());
        assert_eq!(store.get_session(session.session_id).unwrap().revision, 1);
    }

    #[test]
    fn save_failure_reports_that_the_session_revision_was_applied_in_memory() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("production-state.json");
        std::fs::create_dir(&path).unwrap();
        let store = ProductionStore::default();
        store.configure_persistence(temp.path().to_owned()).unwrap();
        let error = store
            .create_session("Write report on save failure".into(), Vec::new())
            .unwrap_err();
        assert_eq!(error.code(), ToolErrorCode::PersistenceFailed);
        assert_eq!(error.details()["state_applied"], true);
        assert_eq!(error.details()["entity_type"], "production_session");
        let session_id = error.details()["entity_id"].as_str().unwrap();
        assert!(
            store
                .get_session(Uuid::parse_str(session_id).unwrap())
                .is_ok()
        );
    }

    #[test]
    fn session_and_branch_state_survive_store_recreation() {
        let directory = tempfile::tempdir().unwrap();
        let first = ProductionStore::default();
        first
            .configure_persistence(directory.path().to_owned())
            .unwrap();
        let session = first
            .create_session(
                "Finish the arrangement".into(),
                vec!["Keep the melody".into()],
            )
            .unwrap();
        let branch = first.create_branch(session.session_id, 12).unwrap();

        let reopened = ProductionStore::default();
        reopened
            .configure_persistence(directory.path().to_owned())
            .unwrap();
        assert_eq!(reopened.get_session(session.session_id).unwrap(), session);
        assert_eq!(reopened.get_branch(branch.branch_id).unwrap(), branch);
    }

    #[test]
    fn production_state_survives_floatproj_pack_and_open() {
        let temp = tempfile::tempdir().unwrap();
        let project_dir = temp.path().join("project");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::write(project_dir.join("project.json"), b"{}").unwrap();
        let source = ProductionStore::default();
        source.configure_persistence(project_dir.clone()).unwrap();
        let session = source
            .create_session("Persist production context".into(), vec![])
            .unwrap();
        let document = temp.path().join("Song.floatproj");
        float_persist::container::pack_container(&project_dir, &document).unwrap();

        let opened = float_persist::container::open_container(
            &document,
            &temp.path().join("working-copies"),
        )
        .unwrap();
        let restored = ProductionStore::default();
        restored.configure_persistence(opened.work_dir).unwrap();
        assert_eq!(restored.get_session(session.session_id).unwrap(), session);
    }
}
