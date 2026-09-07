//! v3 §4 transactional CommandBus, permission enforcement, drafts, and undo/redo.

use crate::{
    ActionId, ActionSource, Actor, Batch, Command, CommandCapability, CommandError, CommandImpl,
    CommandKind, HistoryEntry, HistoryEntryId, PermissionClass, Project, SnapshotRef,
    StructuredDiff, Timestamp, UndoStrategy, apply_command, command_capability, ensure_available,
    validate_batch_structure,
};

/// v3 §4: monotonically increasing committed project revision.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProjectRevision(u64);

impl ProjectRevision {
    /// Initial revision before the first commit.
    pub const ZERO: Self = Self(0);

    /// Creates a revision from a persisted or externally tracked value.
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the underlying sequence number.
    pub const fn get(self) -> u64 {
        self.0
    }

    fn next(self) -> Result<Self, CommandError> {
        self.0
            .checked_add(1)
            .map(Self)
            .ok_or(CommandError::RevisionOverflow)
    }
}

/// v3 §11: caller permission mode.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum PermissionLevel {
    /// State queries only; proposals and execution are denied.
    ReadOnly,
    /// Draft generation is allowed but direct execution is denied.
    ProposeOnly,
    /// Safe edits may execute directly.
    ExecuteSafe,
    /// Destructive edits execute only with explicit confirmation.
    ExecuteDestructiveRequiresConfirm,
}

/// v3 §11.1: Core-enforced command policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandPolicy {
    permission_level: PermissionLevel,
    allow_execute: bool,
    allow_destructive: bool,
    require_confirmation_for: Vec<CommandKind>,
    max_batch_size: usize,
}

impl CommandPolicy {
    /// Creates an explicit policy with all v3 §11 fields.
    pub fn new(
        permission_level: PermissionLevel,
        allow_execute: bool,
        allow_destructive: bool,
        require_confirmation_for: Vec<CommandKind>,
        max_batch_size: usize,
    ) -> Self {
        Self {
            permission_level,
            allow_execute,
            allow_destructive,
            require_confirmation_for,
            max_batch_size,
        }
    }

    /// Creates the standard policy for one permission level.
    pub fn for_level(permission_level: PermissionLevel, max_batch_size: usize) -> Self {
        match permission_level {
            PermissionLevel::ReadOnly => {
                Self::new(permission_level, false, false, Vec::new(), max_batch_size)
            }
            PermissionLevel::ProposeOnly => {
                Self::new(permission_level, false, false, Vec::new(), max_batch_size)
            }
            PermissionLevel::ExecuteSafe => {
                Self::new(permission_level, true, false, Vec::new(), max_batch_size)
            }
            PermissionLevel::ExecuteDestructiveRequiresConfirm => Self::new(
                permission_level,
                true,
                true,
                vec![
                    CommandKind::DeleteTrack,
                    CommandKind::DeleteClip,
                    CommandKind::ReplacePluginChain,
                    CommandKind::ClearAutomation,
                ],
                max_batch_size,
            ),
        }
    }

    /// Returns the high-level permission mode.
    pub const fn permission_level(&self) -> PermissionLevel {
        self.permission_level
    }

    /// Returns whether direct execution is enabled.
    pub const fn allow_execute(&self) -> bool {
        self.allow_execute
    }

    /// Returns whether destructive commands or results are allowed.
    pub const fn allow_destructive(&self) -> bool {
        self.allow_destructive
    }

    /// Returns command kinds that require caller confirmation.
    pub fn require_confirmation_for(&self) -> &[CommandKind] {
        &self.require_confirmation_for
    }

    /// Returns both the command-count and result-impact safety budget.
    pub const fn max_batch_size(&self) -> usize {
        self.max_batch_size
    }
}

/// v3 §4: whether the shared pipeline should commit or return a proposal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyMode {
    /// Run all five stages and atomically commit.
    Execute,
    /// Run through permission checks but return the stage-five draft.
    Propose,
}

/// v3 §4 / §3.4: externally supplied transaction metadata and policy.
#[derive(Clone, Debug, PartialEq)]
pub struct ApplyContext {
    actor: Actor,
    timestamp: Timestamp,
    policy: CommandPolicy,
    mode: ApplyMode,
    confirmed: bool,
    /// Refinement lineage summary associated with adoption.
    pub lineage_summary: Option<crate::LineageSummary>,
    source: ActionSource,
    action_id: Option<ActionId>,
}

impl ApplyContext {
    /// Creates a direct-execution context.
    pub fn execute(actor: Actor, timestamp: Timestamp, policy: CommandPolicy) -> Self {
        let source = default_source(&actor);
        Self {
            actor,
            timestamp,
            policy,
            mode: ApplyMode::Execute,
            confirmed: false,
            lineage_summary: None,
            source,
            action_id: None,
        }
    }

    /// Creates a proposal context.
    pub fn propose(actor: Actor, timestamp: Timestamp, policy: CommandPolicy) -> Self {
        let source = default_source(&actor);
        Self {
            actor,
            timestamp,
            policy,
            mode: ApplyMode::Propose,
            confirmed: false,
            lineage_summary: None,
            source,
            action_id: None,
        }
    }

    /// Records explicit confirmation for policy-gated execution.
    pub const fn with_confirmation(mut self, confirmed: bool) -> Self {
        self.confirmed = confirmed;
        self
    }

    /// Attaches refinement lineage summary to this execution context.
    pub fn with_lineage_summary(mut self, lineage_summary: Option<crate::LineageSummary>) -> Self {
        self.lineage_summary = lineage_summary;
        self
    }

    /// Records the concrete UI, shortcut, controller, AI, MCP, or macro entry point.
    pub const fn with_source(mut self, source: ActionSource) -> Self {
        self.source = source;
        self
    }

    /// Records a stable registry or composite Action ID for history and results.
    pub fn with_action_id(mut self, action_id: impl Into<ActionId>) -> Self {
        self.action_id = Some(action_id.into());
        self
    }

    /// Returns the transaction actor.
    pub const fn actor(&self) -> &Actor {
        &self.actor
    }

    /// Returns the externally supplied timestamp.
    pub const fn timestamp(&self) -> Timestamp {
        self.timestamp
    }

    /// Returns the Core-enforced policy.
    pub const fn policy(&self) -> &CommandPolicy {
        &self.policy
    }

    /// Returns execute or propose mode.
    pub const fn mode(&self) -> ApplyMode {
        self.mode
    }

    /// Returns whether the caller supplied confirmation.
    pub const fn confirmed(&self) -> bool {
        self.confirmed
    }

    /// Returns the concrete request entry point.
    pub const fn source(&self) -> ActionSource {
        self.source
    }

    /// Returns a caller-supplied registry or composite Action ID.
    pub const fn action_id(&self) -> Option<&ActionId> {
        self.action_id.as_ref()
    }
}

impl From<String> for ActionId {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&str> for ActionId {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

fn default_source(actor: &Actor) -> ActionSource {
    match actor {
        Actor::User => ActionSource::Ui,
        Actor::AI { .. } => ActionSource::Ai,
    }
}

/// v3 §4 stage-five direct commit result.
#[derive(Clone, Debug, PartialEq)]
pub struct CommitResult {
    base_revision: ProjectRevision,
    revision: ProjectRevision,
    history_entry: HistoryEntryId,
    structured_diff: StructuredDiff,
    source: ActionSource,
    action_id: ActionId,
    undo_label: String,
}

impl CommitResult {
    /// Returns the snapshot revision validated by the committed action.
    pub const fn base_revision(&self) -> ProjectRevision {
        self.base_revision
    }

    /// Returns the new project revision.
    pub const fn revision(&self) -> ProjectRevision {
        self.revision
    }

    /// Returns the newly appended history entry identifier.
    pub const fn history_entry(&self) -> HistoryEntryId {
        self.history_entry
    }

    /// Returns the committed structured diff.
    pub const fn structured_diff(&self) -> &StructuredDiff {
        &self.structured_diff
    }

    /// Returns the concrete entry point that requested the action.
    pub const fn source(&self) -> ActionSource {
        self.source
    }

    /// Returns the stable registry or composite action identifier.
    pub const fn action_id(&self) -> &ActionId {
        &self.action_id
    }

    /// Returns the concrete Undo label retained in history.
    pub fn undo_label(&self) -> &str {
        &self.undo_label
    }
}

/// v3 §4 stage-five proposal result.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    base_revision: ProjectRevision,
    batch: Batch,
    structured_diff: StructuredDiff,
    project: Project,
}

impl Draft {
    /// Returns the revision against which this proposal was validated.
    pub const fn base_revision(&self) -> ProjectRevision {
        self.base_revision
    }

    /// Returns the proposed command batch.
    pub const fn batch(&self) -> &Batch {
        &self.batch
    }

    /// Returns the proposed structured diff.
    pub const fn structured_diff(&self) -> &StructuredDiff {
        &self.structured_diff
    }

    /// Returns the immutable proposed project snapshot.
    pub const fn project(&self) -> &Project {
        &self.project
    }
}

/// v3 §4: result of the shared execute/propose pipeline.
#[derive(Clone, Debug, PartialEq)]
pub enum ApplyBatchResult {
    /// The draft was atomically committed.
    Committed(CommitResult),
    /// The draft was returned without changing project, revision, or history.
    Proposed(Draft),
}

/// v3 §3.4: result of an undo or redo snapshot switch.
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryMoveResult {
    revision: ProjectRevision,
    structured_diff: StructuredDiff,
}

impl HistoryMoveResult {
    /// Returns the revision after the snapshot switch.
    pub const fn revision(&self) -> ProjectRevision {
        self.revision
    }

    /// Returns the applied forward or reverse diff.
    pub const fn structured_diff(&self) -> &StructuredDiff {
        &self.structured_diff
    }
}

/// v3 §4 / §3.4: sole mutable owner of project revision and edit history.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandBus {
    project: Project,
    revision: ProjectRevision,
    history: Vec<HistoryEntry>,
    history_cursor: usize,
    next_history_id: u64,
}

impl CommandBus {
    /// Creates a bus at revision zero with empty history.
    pub fn new(project: Project) -> Self {
        Self {
            project,
            revision: ProjectRevision::ZERO,
            history: Vec::new(),
            history_cursor: 0,
            next_history_id: 1,
        }
    }

    /// Creates a bus from an externally loaded revision without replaying history.
    pub fn with_revision(project: Project, revision: ProjectRevision) -> Self {
        Self {
            project,
            revision,
            history: Vec::new(),
            history_cursor: 0,
            next_history_id: 1,
        }
    }

    /// Returns the current immutable project snapshot.
    pub const fn project(&self) -> &Project {
        &self.project
    }

    /// Resamples the internal project state to a new sample rate.
    pub fn resample(&mut self, new_sample_rate: u32) -> Result<(), crate::ProjectError> {
        self.project = self.project.resample(new_sample_rate)?;
        self.revision = self.revision.next().unwrap();
        // A sample-rate transition is a persistence/runtime transaction boundary.
        // Prior snapshots use another sample domain and cannot safely participate in
        // later Undo/Redo, so make the boundary explicit instead of retaining stale state.
        self.history.clear();
        self.history_cursor = 0;
        Ok(())
    }

    /// Phase 3.5: directly records a preference event to an intent's log.
    pub fn record_preference(
        &mut self,
        intent_id: crate::CreativeIntentId,
        action: crate::PreferenceAction,
        timestamp_ms: i64,
    ) -> bool {
        if let Some(intent) = self.project.creative_intent_mut(intent_id) {
            let mut log = intent.preference_log().to_vec();
            log.push(crate::PreferenceEvent {
                action,
                timestamp_ms,
                note: None,
            });
            intent.set_preference_log(log);
            self.revision = self.revision.next().expect("preference revision overflow");
            true
        } else {
            false
        }
    }

    /// Returns the current committed project revision.
    pub const fn revision(&self) -> ProjectRevision {
        self.revision
    }

    /// Returns all retained history entries, including the redo tail.
    pub fn history(&self) -> &[HistoryEntry] {
        &self.history
    }

    /// Returns the number of entries currently applied.
    pub const fn history_cursor(&self) -> usize {
        self.history_cursor
    }

    /// v3 §4: validate → dry-run → diff → permission → commit/propose.
    pub fn apply_batch(
        &mut self,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<ApplyBatchResult, CommandError> {
        let proposing = context.mode == ApplyMode::Propose;

        // 1. Validate availability and command-local structure without resolving entities.
        validate_all(&batch, proposing)?;

        // 2. Apply only to a structurally shared draft snapshot.
        let draft_project = dry_run_apply(&batch, &self.project)?;

        // 3. Replay descriptions against drafts to build ordered structured facts.
        let structured_diff = build_structured_diff(&batch, &self.project, &draft_project)?;

        // 4. Enforce both command-kind and result-diff policy.
        check_permission(
            &batch.commands,
            &structured_diff,
            &context.policy,
            context.mode,
            context.confirmed,
        )?;

        // 5. Return a proposal or atomically replace project + append history.
        if proposing {
            return Ok(ApplyBatchResult::Proposed(Draft {
                base_revision: self.revision,
                batch,
                structured_diff,
                project: draft_project,
            }));
        }
        self.commit_atomically(batch, draft_project, structured_diff, context)
            .map(ApplyBatchResult::Committed)
    }

    /// Commits a non-stale proposal by re-running the exact transactional pipeline.
    pub fn commit_draft(
        &mut self,
        draft: Draft,
        context: ApplyContext,
    ) -> Result<CommitResult, CommandError> {
        if draft.base_revision != self.revision {
            return Err(CommandError::StaleDraft {
                base: draft.base_revision.get(),
                current: self.revision.get(),
            });
        }
        if context.mode != ApplyMode::Execute {
            return Err(CommandError::ExecuteNotAllowed);
        }
        match self.apply_batch(draft.batch, context)? {
            ApplyBatchResult::Committed(result) => Ok(result),
            ApplyBatchResult::Proposed(_) => unreachable!("execute context commits"),
        }
    }

    /// v3 §3.4: switches to the previous exact snapshot through CommandBus policy.
    pub fn undo(
        &mut self,
        policy: &CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, CommandError> {
        if self.history_cursor == 0 {
            return Err(CommandError::NothingToUndo);
        }
        let entry = self.history[self.history_cursor - 1].clone();
        let reverse_diff = entry.structured_diff().reversed();
        check_permission(
            entry.forward_commands(),
            &reverse_diff,
            policy,
            ApplyMode::Execute,
            confirmed,
        )?;
        let UndoStrategy::Snapshot { before, .. } = entry.undo_strategy() else {
            return Err(CommandError::NothingToUndo);
        };
        let revision = self.revision.next()?;
        self.project = before.project().clone();
        self.revision = revision;
        self.history_cursor -= 1;
        Ok(HistoryMoveResult {
            revision,
            structured_diff: reverse_diff,
        })
    }

    /// v3 §3.4: switches to the next exact snapshot through CommandBus policy.
    pub fn redo(
        &mut self,
        policy: &CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, CommandError> {
        if self.history_cursor >= self.history.len() {
            return Err(CommandError::NothingToRedo);
        }
        let entry = self.history[self.history_cursor].clone();
        check_permission(
            entry.forward_commands(),
            entry.structured_diff(),
            policy,
            ApplyMode::Execute,
            confirmed,
        )?;
        let UndoStrategy::Snapshot { after, .. } = entry.undo_strategy() else {
            return Err(CommandError::NothingToRedo);
        };
        let revision = self.revision.next()?;
        self.project = after.project().clone();
        self.revision = revision;
        self.history_cursor += 1;
        Ok(HistoryMoveResult {
            revision,
            structured_diff: entry.structured_diff().clone(),
        })
    }

    fn commit_atomically(
        &mut self,
        batch: Batch,
        draft_project: Project,
        structured_diff: StructuredDiff,
        context: ApplyContext,
    ) -> Result<CommitResult, CommandError> {
        let base_revision = self.revision;
        let revision = base_revision.next()?;
        let next_history_id = self
            .next_history_id
            .checked_add(1)
            .ok_or(CommandError::RevisionOverflow)?;
        let history_id = HistoryEntryId::new(self.next_history_id);
        let before = SnapshotRef::new(self.project.clone());

        let mut draft_project = draft_project;
        if let Some(refine) = &context.lineage_summary
            && let Some(intent_ref) = refine.intent_ref
            && let Some(intent) = draft_project.creative_intent_mut(intent_ref)
        {
            let mut log = intent.preference_log().to_vec();
            log.push(crate::PreferenceEvent {
                action: crate::PreferenceAction::Adopted,
                timestamp_ms: context.timestamp.get(),
                note: None,
            });
            intent.set_preference_log(log);
        }

        let after = SnapshotRef::new(draft_project.clone());
        let action_id = context.action_id.clone().unwrap_or_else(|| {
            if batch.commands.len() == 1 {
                ActionId::for_command(batch.commands[0].kind())
            } else {
                ActionId::new("batch.custom")
            }
        });
        let undo_label = batch.label.clone();
        let entry = HistoryEntry::new(
            history_id,
            context.actor.clone(),
            batch.label,
            batch.commands,
            structured_diff.clone(),
            UndoStrategy::Snapshot { before, after },
            context.timestamp,
            context.lineage_summary,
            context.source,
            action_id.clone(),
            undo_label.clone(),
            base_revision,
            revision,
        );

        self.history.truncate(self.history_cursor);
        self.project = draft_project;
        self.revision = revision;
        self.history.push(entry);
        self.history_cursor = self.history.len();
        self.next_history_id = next_history_id;

        Ok(CommitResult {
            base_revision,
            revision,
            history_entry: history_id,
            structured_diff,
            source: context.source,
            action_id,
            undo_label,
        })
    }
}

/// v3 §11.2: checks command classes and result impact inside Float Core.
pub fn check_permission(
    commands: &[Command],
    diff: &StructuredDiff,
    policy: &CommandPolicy,
    mode: ApplyMode,
    confirmed: bool,
) -> Result<(), CommandError> {
    if policy.permission_level == PermissionLevel::ReadOnly {
        return Err(CommandError::ReadOnly);
    }
    if mode == ApplyMode::Execute && !policy.allow_execute {
        return Err(CommandError::ExecuteNotAllowed);
    }
    if commands.len() > policy.max_batch_size {
        return Err(CommandError::BatchTooLarge {
            actual: commands.len(),
            maximum: policy.max_batch_size,
        });
    }
    if diff.impact().affected_entities() > policy.max_batch_size {
        return Err(CommandError::DiffTooLarge {
            actual: diff.impact().affected_entities(),
            maximum: policy.max_batch_size,
        });
    }
    if mode == ApplyMode::Propose {
        return Ok(());
    }

    let destructive_command = commands.iter().find_map(|command| {
        let capability: CommandCapability = command_capability(command.kind());
        (capability.permission_class() == PermissionClass::Destructive).then_some(command.kind())
    });
    let destructive_result = diff.impact().destructive_effects() > 0;
    if (destructive_command.is_some() || destructive_result) && !policy.allow_destructive {
        return Err(CommandError::DestructiveNotAllowed);
    }

    let required_kind = commands.iter().find_map(|command| {
        policy
            .require_confirmation_for
            .contains(&command.kind())
            .then_some(command.kind())
    });
    let level_requires_result_confirmation = destructive_result
        && policy.permission_level == PermissionLevel::ExecuteDestructiveRequiresConfirm;
    if !confirmed && (required_kind.is_some() || level_requires_result_confirmation) {
        return Err(CommandError::ConfirmationRequired {
            kind: required_kind,
        });
    }
    Ok(())
}

fn validate_all(batch: &Batch, proposing: bool) -> Result<(), CommandError> {
    validate_batch_structure(batch)?;
    for command in &batch.commands {
        ensure_available(command, proposing)?;
    }
    Ok(())
}

fn dry_run_apply(batch: &Batch, project: &Project) -> Result<Project, CommandError> {
    let mut draft = project.clone();
    for command in &batch.commands {
        apply_command(command, &mut draft)?;
    }
    Ok(draft)
}

fn build_structured_diff(
    batch: &Batch,
    project: &Project,
    expected_draft: &Project,
) -> Result<StructuredDiff, CommandError> {
    let mut replay = project.clone();
    let mut diff = StructuredDiff::empty();
    for command in &batch.commands {
        diff.append(command.describe(&replay));
        apply_command(command, &mut replay)?;
    }
    if replay != *expected_draft {
        return Err(CommandError::DraftMismatch);
    }
    Ok(diff)
}
