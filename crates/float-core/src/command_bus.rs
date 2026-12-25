//! v3 §4 transactional CommandBus, permission enforcement, drafts, and undo/redo.

use crate::{
    ActionId, ActionSource, Actor, Batch, Command, CommandCapability, CommandError, CommandImpl,
    CommandKind, HistoryEntry, HistoryEntryId, PermissionClass, PluginStateIdentity, Project,
    SnapshotRef, StructuredDiff, Timestamp, UndoGroup, UndoStrategy, apply_command,
    command_capability, ensure_available, validate_batch_structure,
};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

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
    history_confirmation_for: Vec<CommandKind>,
    max_batch_size: usize,
    max_history_size: usize,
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
            history_confirmation_for: require_confirmation_for.clone(),
            require_confirmation_for,
            max_batch_size,
            max_history_size: max_batch_size,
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
            PermissionLevel::ExecuteDestructiveRequiresConfirm => {
                Self::new(permission_level, true, true, Vec::new(), max_batch_size)
            }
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

    /// Returns whether irreversible commands are allowed.
    pub const fn allow_destructive(&self) -> bool {
        self.allow_destructive
    }

    /// Returns command kinds that require caller confirmation.
    pub fn require_confirmation_for(&self) -> &[CommandKind] {
        &self.require_confirmation_for
    }

    /// Sets the bounded command and impact budget for grouped commits and history moves.
    /// It does not change the limit on an individual transaction or any permission.
    #[must_use]
    pub const fn with_history_budget(mut self, maximum: usize) -> Self {
        self.max_history_size = maximum;
        self
    }

    /// Returns the maximum aggregate command count and impact of a history group.
    pub const fn max_history_size(&self) -> usize {
        self.max_history_size
    }

    fn history_policy(&self) -> Self {
        let mut policy = self.clone();
        policy.max_batch_size = self.max_history_size;
        policy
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
    confirmation_target_only: bool,
    /// Refinement lineage summary associated with adoption.
    pub lineage_summary: Option<crate::LineageSummary>,
    // Only frozen batches have an exact history suffix; inherited writes are hints.
    lane_writes: Vec<Command>,
    frozen_batch: bool,
    source: ActionSource,
    action_id: Option<ActionId>,
    undo_group: Option<UndoGroup>,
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
            confirmation_target_only: false,
            lineage_summary: None,
            source,
            action_id: None,
            undo_group: None,
            lane_writes: Vec::new(),
            frozen_batch: false,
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
            confirmation_target_only: false,
            lineage_summary: None,
            source,
            action_id: None,
            undo_group: None,
            lane_writes: Vec::new(),
            frozen_batch: false,
        }
    }

    /// Do not re-expand an already reviewed batch, even when it has no derived writes.
    pub fn frozen(mut self, writes: Vec<Command>) -> Self {
        self.lane_writes = writes;
        self.frozen_batch = true;
        self
    }
    /// Keep the value of a lane already evaluated by the parent proposal.
    pub fn inherit_lane_writes(mut self, writes: Vec<Command>) -> Self {
        self.frozen_batch = false;
        self.lane_writes = writes;
        self
    }
    /// The reviewed suffix (including an empty one) or hints for refinement.
    pub fn lane_writes(&self) -> (&[Command], bool) {
        (&self.lane_writes, self.frozen_batch)
    }
    /// Records explicit confirmation for policy-gated execution.
    pub const fn with_confirmation(mut self, confirmed: bool) -> Self {
        self.confirmed = confirmed;
        self
    }

    /// Restricts the explicit confirmation entry point to an eligible target.
    /// The EngineService checks dynamic external processor loss at the commit revision.
    pub const fn with_confirmation_target_only(mut self) -> Self {
        self.confirmation_target_only = true;
        self
    }

    /// Whether the engine must reject a batch with no confirmation-eligible target.
    pub const fn confirmation_target_only(&self) -> bool {
        self.confirmation_target_only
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

    /// Places the committed entry in an agent-run Undo group.
    pub fn with_undo_group(mut self, group: Option<UndoGroup>) -> Self {
        self.undo_group = group;
        self
    }

    /// Returns the Undo group the committed entry joins, if any.
    pub const fn undo_group(&self) -> Option<&UndoGroup> {
        self.undo_group.as_ref()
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

/// Result of a non-undoable maintenance commit that still passed CommandBus policy.
#[derive(Clone, Debug, PartialEq)]
pub struct MaintenanceCommitResult {
    revision: ProjectRevision,
    structured_diff: StructuredDiff,
    audit_entry: HistoryEntry,
}

impl MaintenanceCommitResult {
    /// Returns the project revision after the maintenance commit.
    pub const fn revision(&self) -> ProjectRevision {
        self.revision
    }

    /// Returns the structured diff that passed policy checks.
    pub const fn structured_diff(&self) -> &StructuredDiff {
        &self.structured_diff
    }

    /// Returns the audit entry; it is intentionally not added to undo history.
    pub const fn audit_entry(&self) -> &HistoryEntry {
        &self.audit_entry
    }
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
    resolved_instruments: Vec<crate::PluginId>,
    resolved_effects: Vec<crate::PluginId>,
    project: Project,
    revision: ProjectRevision,
    history: Arc<Vec<HistoryEntry>>,
    history_cursor: usize,
    next_history_id: u64,
}

impl CommandBus {
    /// Creates a bus at revision zero with empty history.
    pub fn new(project: Project) -> Self {
        Self {
            resolved_instruments: Vec::new(),
            resolved_effects: Vec::new(),
            project,
            revision: ProjectRevision::ZERO,
            history: Arc::new(Vec::new()),
            history_cursor: 0,
            next_history_id: 1,
        }
    }

    /// Creates a bus from an externally loaded revision without replaying history.
    pub fn with_revision(project: Project, revision: ProjectRevision) -> Self {
        Self {
            resolved_instruments: Vec::new(),
            resolved_effects: Vec::new(),
            project,
            revision,
            history: Arc::new(Vec::new()),
            history_cursor: 0,
            next_history_id: 1,
        }
    }

    /// Returns the current immutable project snapshot.
    pub const fn project(&self) -> &Project {
        &self.project
    }

    /// Records host-resolved instrument roles, never caller/model claims.
    ///
    /// This runtime metadata is retained across Undo/Redo and does not modify the
    /// project or its schema. Core performs no discovery or I/O.
    pub fn register_instruments(&mut self, plugins: impl IntoIterator<Item = crate::PluginId>) {
        for plugin in plugins {
            if !self.resolved_instruments.contains(&plugin) {
                self.resolved_instruments.push(plugin);
            }
        }
    }

    /// Records host-confirmed effects (including MIDI effects) for unresolved-role checks.
    pub fn register_effects(&mut self, plugins: impl IntoIterator<Item = crate::PluginId>) {
        for plugin in plugins {
            if !self.resolved_effects.contains(&plugin) {
                self.resolved_effects.push(plugin);
            }
        }
    }

    /// Revalidates a proposal after the host resolves previously unknown roles.
    pub fn validate_draft_instruments(&self, draft: &Draft) -> Result<(), CommandError> {
        dry_run_apply(&draft.batch, &self.project, &self.resolved_instruments)?;
        self.validate_resolved_chains(&draft.batch, draft.project())
    }

    fn validate_resolved_chains(
        &self,
        batch: &Batch,
        project: &Project,
    ) -> Result<(), CommandError> {
        for command in &batch.commands {
            let tracks = match command {
                Command::InsertEffect(insert) => vec![insert.track],
                Command::ReplacePluginChain(replace) => vec![replace.track],
                Command::DuplicateTracks(copy) => copy
                    .tracks
                    .iter()
                    .map(|id| copy.copied_track_id(*id))
                    .collect(),
                _ => continue,
            };
            for track in tracks {
                let Some(track_state) = project.track(track) else {
                    continue;
                };
                if track_state.chain().iter().any(|effect| {
                    effect.plugin_id().is_instrument()
                        || self.resolved_instruments.contains(effect.plugin_id())
                }) && track_state.chain().iter().any(|effect| {
                    effect.plugin_id().backend != crate::PluginBackendKind::BuiltIn
                        && !self.resolved_instruments.contains(effect.plugin_id())
                        && !self.resolved_effects.contains(effect.plugin_id())
                }) {
                    return Err(CommandError::PluginRoleUnresolved(track));
                }
            }
        }
        Ok(())
    }

    /// Lists legacy tracks with multiple known instruments without rejecting load.
    pub fn instrument_conflicts(&self) -> Vec<crate::TrackId> {
        self.project
            .tracks()
            .iter()
            .filter(|track| {
                track
                    .chain()
                    .iter()
                    .filter(|effect| {
                        effect.plugin_id().is_instrument()
                            || self.resolved_instruments.contains(effect.plugin_id())
                    })
                    .count()
                    > 1
            })
            .map(|track| track.id())
            .collect()
    }

    /// Resamples the internal project state to a new sample rate.
    pub fn resample(&mut self, new_sample_rate: u32) -> Result<(), crate::ProjectError> {
        self.project = self.project.resample(new_sample_rate)?;
        self.revision = self.revision.next().unwrap();
        // A sample-rate transition is a persistence/runtime transaction boundary.
        // Prior snapshots use another sample domain and cannot safely participate in
        // later Undo/Redo, so make the boundary explicit instead of retaining stale state.
        if !self.history.is_empty() {
            Arc::make_mut(&mut self.history).clear();
        }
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
        self.history.as_slice()
    }

    /// Returns the retained history as an immutable, structurally shared snapshot.
    ///
    /// Cloning the returned `Arc` is constant-time. The history detaches on the next
    /// CommandBus mutation, so existing snapshots remain unchanged.
    pub fn shared_history(&self) -> Arc<Vec<HistoryEntry>> {
        Arc::clone(&self.history)
    }

    /// Returns the number of entries currently applied.
    pub const fn history_cursor(&self) -> usize {
        self.history_cursor
    }

    /// Applies captured plug-in state references without creating a user Undo step.
    ///
    /// This is restricted to `LoadPluginPreset` batches. It runs the same command
    /// validation, dry-run, structured-diff, and permission checks as `apply_batch`,
    /// then advances the project revision while preserving both the history cursor
    /// and any redo tail. Snapshot references in the current undo segment are rebased
    /// only when both the plug-in instance and its previous reference match.
    pub fn apply_plugin_state_maintenance(
        &mut self,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<MaintenanceCommitResult, CommandError> {
        self.apply_plugin_state_maintenance_with_readings(batch, context, HashMap::new())
    }

    /// Atomically reconcile existing overrides with the same stopped processor snapshot.
    pub fn apply_plugin_state_maintenance_with_readings(
        &mut self,
        batch: Batch,
        context: ApplyContext,
        readings: HashMap<crate::InstanceId, BTreeMap<String, f64>>,
    ) -> Result<MaintenanceCommitResult, CommandError> {
        self.apply_plugin_state_maintenance_inner(batch, context, None, readings)
    }

    /// Captures retiring processors on the history endpoint the next move leaves.
    /// Other instances retain the normal save-maintenance rebase semantics.
    pub fn apply_history_departure_plugin_state_maintenance(
        &mut self,
        batch: Batch,
        context: ApplyContext,
        undo: bool,
        retiring: &[crate::InstanceId],
    ) -> Result<MaintenanceCommitResult, CommandError> {
        self.apply_plugin_state_maintenance_inner(
            batch,
            context,
            Some((undo, retiring)),
            HashMap::new(),
        )
    }

    fn apply_plugin_state_maintenance_inner(
        &mut self,
        batch: Batch,
        context: ApplyContext,
        departure: Option<(bool, &[crate::InstanceId])>,
        mut readings: HashMap<crate::InstanceId, BTreeMap<String, f64>>,
    ) -> Result<MaintenanceCommitResult, CommandError> {
        if context.mode != ApplyMode::Execute {
            return Err(CommandError::ExecuteNotAllowed);
        }
        if context.lineage_summary.is_some() {
            return Err(CommandError::MaintenanceLineageNotAllowed);
        }
        if batch
            .commands
            .iter()
            .any(|command| !matches!(command, Command::LoadPluginPreset(_)))
        {
            return Err(CommandError::MaintenanceOnlyPluginState);
        }

        let mut batch = batch;
        // Only existing keys of captured instances may enter the replay and audit.
        for effect in self.project.tracks().iter().flat_map(|t| t.chain()) {
            let instance = effect.id();
            if let Some(values) = readings.get_mut(&instance)
                && batch.commands.iter().any(|c| match c {
                    Command::LoadPluginPreset(p) => {
                        p.instance == instance && !p.clear_parameter_overrides
                    }
                    _ => false,
                })
            {
                values.retain(|k, v| v.is_finite() && effect.params().contains_key(k));
                for (k, v) in values {
                    let set = crate::SetEffectParam {
                        instance,
                        param_id: k.clone(),
                        value: *v,
                    };
                    batch.commands.push(Command::SetEffectParam(set));
                }
            }
        }
        validate_all(&batch, false)?;
        let draft_project = dry_run_apply(&batch, &self.project, &self.resolved_instruments)?;
        let structured_diff = build_structured_diff(&batch, &self.project, &draft_project)?;
        check_permission(
            &batch.commands,
            &structured_diff,
            &context.policy,
            context.mode,
            context.confirmed,
        )?;

        let base_revision = self.revision;
        let revision = base_revision.next()?;
        let next_history_id = self
            .next_history_id
            .checked_add(1)
            .ok_or(CommandError::RevisionOverflow)?;
        let mut requested_instances = std::collections::HashMap::new();
        for command in &batch.commands {
            if let Command::LoadPluginPreset(command) = command {
                requested_instances
                    .entry(command.instance)
                    .and_modify(|clear| *clear |= command.clear_parameter_overrides)
                    .or_insert(command.clear_parameter_overrides);
            }
        }
        let changes = requested_instances
            .into_iter()
            .filter_map(|(instance, clear_parameter_overrides)| {
                let previous_effect = self
                    .project
                    .tracks()
                    .iter()
                    .flat_map(|track| track.chain())
                    .find(|effect| effect.id() == instance)?;
                let old_hash = previous_effect
                    .state_ref()
                    .map(|state_ref| state_ref.hash.clone());
                let new_hash = draft_project
                    .tracks()
                    .iter()
                    .flat_map(|track| track.chain())
                    .find(|effect| effect.id() == instance)?
                    .state_ref()?
                    .hash
                    .clone();
                (departure.is_some_and(|(_, retiring)| retiring.contains(&instance))
                    || readings.contains_key(&instance)
                    || old_hash.as_deref() != Some(new_hash.as_str())
                    || clear_parameter_overrides && !previous_effect.params().is_empty())
                .then_some((
                    instance,
                    PluginStateIdentity::from_effect(previous_effect),
                    old_hash,
                    new_hash,
                    clear_parameter_overrides,
                ))
            })
            .collect::<Vec<_>>();

        let before = SnapshotRef::new(self.project.clone());
        let after = SnapshotRef::new(draft_project.clone());
        let action_id = context.action_id.clone().unwrap_or_else(|| {
            if batch.commands.len() == 1 {
                ActionId::for_command(batch.commands[0].kind())
            } else {
                ActionId::new("batch.custom")
            }
        });
        let undo_label = batch.label.clone();
        let audit_entry = HistoryEntry::new(
            HistoryEntryId::new(self.next_history_id),
            context.actor,
            batch.label,
            batch.commands,
            structured_diff.clone(),
            UndoStrategy::Snapshot { before, after },
            context.timestamp,
            None,
            context.source,
            action_id,
            undo_label,
            base_revision,
            revision,
            context.undo_group,
        );

        for (instance, mut identity, old_hash, new_hash, clear_parameter_overrides) in changes {
            if let Some((undo, retiring)) = departure
                && retiring.contains(&instance)
            {
                let endpoint = if undo {
                    self.history_cursor.checked_sub(1)
                } else {
                    Some(self.history_cursor).filter(|&index| index < self.history.len())
                };
                if let Some(index) = endpoint {
                    Arc::make_mut(&mut self.history)[index].rebase_departure_plugin_state_ref(
                        undo,
                        instance,
                        &identity,
                        &new_hash,
                        clear_parameter_overrides,
                    );
                }
                continue;
            }
            identity.readings = readings.remove(&instance).unwrap_or_default();
            let is_explicit_boundary = |entry: &HistoryEntry| {
                let commands = entry.forward_commands();
                let authored = &commands[..commands.len() - entry.lane_writes];
                authored.iter().any(|command| {
                    // Each command-authored plug-in edit owns exact before/after
                    // states, even in a mixed batch or the redo tail. Rebasing
                    // either side would replace its values with the newest blob.
                    match command {
                        Command::LoadPluginPreset(command) => command.instance == instance,
                        Command::SetEffectParam(command) => command.instance == instance,
                        Command::SetPluginMedia(command) => command.instance == instance,
                        Command::SetEffectEnabled(command) => command.instance == instance,
                        _ => false,
                    }
                })
            };
            let start = self.history[..self.history_cursor]
                .iter()
                .rposition(is_explicit_boundary)
                .map_or(0, |index| index + 1);
            let end = self.history[self.history_cursor..]
                .iter()
                .position(is_explicit_boundary)
                .map_or(self.history.len(), |offset| self.history_cursor + offset);
            if start < end {
                // Walk outward from the save cursor: unrelated edits on the current
                // side use the blob. Crossing a clear preserves both Undo and Redo values.
                let history = Arc::make_mut(&mut self.history);
                for i in (start..self.history_cursor)
                    .rev()
                    .chain(self.history_cursor..end)
                {
                    if i == self.history_cursor {
                        identity.derived.clear();
                    }
                    let entry = &mut history[i];
                    let commands = entry.forward_commands();
                    for c in &commands[commands.len() - entry.lane_writes..] {
                        if let Command::SetEffectParam(x) = c
                            && x.instance == instance
                        {
                            identity.derived.insert(x.param_id.clone());
                        }
                    }

                    entry.rebase_plugin_state_ref(
                        instance,
                        &identity,
                        old_hash.as_deref(),
                        &new_hash,
                        clear_parameter_overrides,
                    );
                }
            }
        }
        self.project = draft_project;
        self.revision = revision;
        self.next_history_id = next_history_id;

        Ok(MaintenanceCommitResult {
            revision,
            structured_diff,
            audit_entry,
        })
    }

    // Resolve before the dry run so every paste in a batch sees the same
    // unmodified source, including the first edit after an Undo. Never fall
    // back to a changed live clip if the copied revision has been discarded.
    fn clipboard_project(&self, revision: u64) -> Result<&Project, CommandError> {
        if self.revision.get() == revision {
            return Ok(&self.project);
        }
        self.history
            .iter()
            .rev()
            .find_map(|entry| {
                let UndoStrategy::Snapshot { before, after } = entry.undo_strategy() else {
                    return None;
                };
                if entry.base_revision().get() == revision {
                    Some(before.project())
                } else if entry.resulting_revision().get() == revision {
                    Some(after.project())
                } else {
                    None
                }
            })
            .ok_or(CommandError::StaleDraft {
                base: revision,
                current: self.revision.get(),
            })
    }

    /// Inspect each pre-command snapshot when expanding an edit. No authority to
    /// commit: the expanded batch still passes through `apply_batch` in full.
    pub fn preview_steps(
        &self,
        mut batch: Batch,
        context: &ApplyContext,
        mut visit: impl FnMut(&Project, &Command),
    ) -> Result<Project, CommandError> {
        self.resolve_commands(&mut batch, context)?;
        let mut draft = self.project.clone();
        for command in &batch.commands {
            visit(&draft, command);
            apply_command(command, &mut draft)?;
        }
        Ok(draft)
    }
    fn resolve_commands(
        &self,
        batch: &mut Batch,
        context: &ApplyContext,
    ) -> Result<(), CommandError> {
        // 1. Validate availability and command-local structure without resolving entities.
        validate_all(batch, context.mode == ApplyMode::Propose)?;
        for command in &mut batch.commands {
            if let Command::DuplicateClip(duplicate) = command
                && let Some(copy) = &mut duplicate.clipboard
            {
                if context.actor != Actor::User || context.source != ActionSource::Ui {
                    return Err(CommandError::ExecuteNotAllowed);
                }
                let source = self
                    .clipboard_project(copy.revision)?
                    .clip(duplicate.source_clip_id)
                    .ok_or(CommandError::ClipNotFound(duplicate.source_clip_id))?
                    .1;
                copy.source = Some(Box::new(source.clone()));
            }
        }
        Ok(())
    }

    /// v3 §4: validate → dry-run → diff → permission → commit/propose.
    pub fn apply_batch(
        &mut self,
        mut batch: Batch,
        context: ApplyContext,
    ) -> Result<ApplyBatchResult, CommandError> {
        let proposing = context.mode == ApplyMode::Propose;

        self.resolve_commands(&mut batch, &context)?;

        // 2. Apply only to a structurally shared draft snapshot.
        let draft_project = dry_run_apply(&batch, &self.project, &self.resolved_instruments)?;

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
        let history_count = batch
            .commands
            .len()
            .max(inverse_history_kinds(&batch.commands, &structured_diff).len());
        if history_count > context.policy.max_history_size() {
            return Err(CommandError::BatchTooLarge {
                actual: history_count,
                maximum: context.policy.max_history_size(),
            });
        }
        // A committed group must remain movable with the policy that accepts it.
        // Check the combined forward and inverse budgets before publishing state.
        if let Some(group) = context.undo_group.as_ref() {
            let prior = self.undo_span().filter(|span| {
                self.history[span.end - 1]
                    .undo_group()
                    .is_some_and(|previous| previous.id == group.id)
            });
            if let Some(span) = prior {
                let entries = &self.history[span];
                let forward_count = entries
                    .iter()
                    .map(|entry| entry.forward_commands().len())
                    .sum::<usize>()
                    + batch.commands.len();
                let inverse_count = entries
                    .iter()
                    .map(|entry| {
                        inverse_history_kinds(entry.forward_commands(), entry.structured_diff())
                            .len()
                    })
                    .sum::<usize>()
                    + inverse_history_kinds(&batch.commands, &structured_diff).len();
                let count = forward_count.max(inverse_count);
                if count > context.policy.max_history_size() {
                    return Err(CommandError::BatchTooLarge {
                        actual: count,
                        maximum: context.policy.max_history_size(),
                    });
                }
                let combined = StructuredDiff::concat(
                    entries
                        .iter()
                        .map(|entry| entry.structured_diff().clone())
                        .chain(std::iter::once(structured_diff.clone())),
                );
                if combined.impact().affected_entities() > context.policy.max_history_size() {
                    return Err(CommandError::DiffTooLarge {
                        actual: combined.impact().affected_entities(),
                        maximum: context.policy.max_history_size(),
                    });
                }
            }
        }
        self.validate_resolved_chains(&batch, &draft_project)?;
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

    /// History indexes that the next undo would revert, oldest first.
    pub fn undo_span(&self) -> Option<std::ops::Range<usize>> {
        if self.history_cursor == 0 {
            return None;
        }
        let last = self.history_cursor - 1;
        let Some(group) = self.history[last].undo_group() else {
            return Some(last..self.history_cursor);
        };
        let start = self.history[..last]
            .iter()
            .rposition(|entry| entry.undo_group().is_none_or(|other| other.id != group.id))
            .map_or(0, |index| index + 1);
        Some(start..self.history_cursor)
    }

    /// History indexes that the next redo would reapply, oldest first.
    pub fn redo_span(&self) -> Option<std::ops::Range<usize>> {
        if self.history_cursor >= self.history.len() {
            return None;
        }
        let first = self.history_cursor;
        let Some(group) = self.history[first].undo_group() else {
            return Some(first..first + 1);
        };
        let end = self.history[first + 1..]
            .iter()
            .position(|entry| entry.undo_group().is_none_or(|other| other.id != group.id))
            .map_or(self.history.len(), |offset| first + 1 + offset);
        Some(first..end)
    }

    /// v3 §3.4: switches to the previous exact snapshot through CommandBus policy.
    ///
    /// Entries of one Undo group revert together as a single revision step.
    pub fn undo(
        &mut self,
        policy: &CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, CommandError> {
        let span = self.undo_span().ok_or(CommandError::NothingToUndo)?;
        let entries = self.history[span.clone()].to_vec();
        let reverse_diff = StructuredDiff::concat(
            entries
                .iter()
                .rev()
                .map(|entry| entry.structured_diff().reversed()),
        );
        let forward_kinds = entries
            .iter()
            .flat_map(|entry| entry.forward_commands().iter().map(Command::kind))
            .collect::<Vec<_>>();
        let history_kinds = entries
            .iter()
            .rev()
            .flat_map(|entry| {
                inverse_history_kinds(entry.forward_commands(), entry.structured_diff())
            })
            .collect::<Vec<_>>();
        check_permission_for_kinds(
            &history_kinds,
            &history_kinds,
            &forward_kinds,
            &reverse_diff,
            &policy.history_policy(),
            ApplyMode::Execute,
            confirmed,
        )?;
        if entries
            .iter()
            .any(|entry| !matches!(entry.undo_strategy(), UndoStrategy::Snapshot { .. }))
        {
            return Err(CommandError::NothingToUndo);
        }
        let UndoStrategy::Snapshot { before, .. } = entries[0].undo_strategy() else {
            return Err(CommandError::NothingToUndo);
        };
        let revision = self.revision.next()?;
        self.project = before.project().clone();
        self.revision = revision;
        self.history_cursor = span.start;
        Ok(HistoryMoveResult {
            revision,
            structured_diff: reverse_diff,
        })
    }

    /// v3 §3.4: switches to the next exact snapshot through CommandBus policy.
    ///
    /// Entries of one Undo group reapply together as a single revision step.
    pub fn redo(
        &mut self,
        policy: &CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, CommandError> {
        let span = self.redo_span().ok_or(CommandError::NothingToRedo)?;
        let entries = self.history[span.clone()].to_vec();
        let forward_diff =
            StructuredDiff::concat(entries.iter().map(|entry| entry.structured_diff().clone()));
        let forward_kinds = entries
            .iter()
            .flat_map(|entry| entry.forward_commands().iter().map(Command::kind))
            .collect::<Vec<_>>();
        check_permission_for_kinds(
            &forward_kinds,
            &forward_kinds,
            &[],
            &forward_diff,
            &policy.history_policy(),
            ApplyMode::Execute,
            confirmed,
        )?;
        if entries
            .iter()
            .any(|entry| !matches!(entry.undo_strategy(), UndoStrategy::Snapshot { .. }))
        {
            return Err(CommandError::NothingToRedo);
        }
        let UndoStrategy::Snapshot { after, .. } = entries[entries.len() - 1].undo_strategy()
        else {
            return Err(CommandError::NothingToRedo);
        };
        let revision = self.revision.next()?;
        self.project = after.project().clone();
        self.revision = revision;
        self.history_cursor = span.end;
        Ok(HistoryMoveResult {
            revision,
            structured_diff: forward_diff,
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
        let mut entry = HistoryEntry::new(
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
            context.undo_group,
        );

        // The suffix check bounds lane_writes by the immutable forward command count.
        if context.frozen_batch && entry.forward_commands().ends_with(&context.lane_writes) {
            entry.lane_writes = context.lane_writes.len();
        }
        let history = Arc::make_mut(&mut self.history);
        history.truncate(self.history_cursor);
        self.project = draft_project;
        self.revision = revision;
        history.push(entry);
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
    let kinds = commands.iter().map(Command::kind).collect::<Vec<_>>();
    check_permission_for_kinds(&kinds, &kinds, &[], diff, policy, mode, confirmed)
}

fn check_permission_for_kinds(
    permission_kinds: &[CommandKind],
    policy_confirmation_kinds: &[CommandKind],
    explicit_history_confirmation_kinds: &[CommandKind],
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
    if permission_kinds.len() > policy.max_batch_size {
        return Err(CommandError::BatchTooLarge {
            actual: permission_kinds.len(),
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

    let destructive_command = permission_kinds.iter().copied().find(|kind| {
        let capability: CommandCapability = command_capability(*kind);
        capability.permission_class() == PermissionClass::Destructive
    });
    if destructive_command.is_some() && !policy.allow_destructive {
        return Err(CommandError::DestructiveNotAllowed);
    }

    let required_kind = policy_confirmation_kinds
        .iter()
        .copied()
        .find(|kind| policy.require_confirmation_for.contains(kind))
        .or_else(|| {
            explicit_history_confirmation_kinds
                .iter()
                .copied()
                .find(|kind| policy.history_confirmation_for.contains(kind))
        });
    let required_kind = required_kind.or_else(|| {
        if policy.permission_level == PermissionLevel::ExecuteDestructiveRequiresConfirm {
            destructive_command
        } else {
            None
        }
    });
    if !confirmed && required_kind.is_some() {
        return Err(CommandError::ConfirmationRequired {
            kind: required_kind,
            unavailable_plugins: Vec::new(),
        });
    }
    Ok(())
}

fn inverse_history_kinds(commands: &[Command], diff: &StructuredDiff) -> Vec<CommandKind> {
    let mut send_changes = diff.changes().iter().filter(|change| {
        matches!(change.before, Some(crate::DiffValue::SendRoute(_)))
            || matches!(change.after, Some(crate::DiffValue::SendRoute(_)))
    });
    // Harmony upserts are matched to their own diff entry by target ID, in order.
    let mut harmony_used = vec![false; diff.changes().len()];
    let mut harmony_created = |target: crate::DiffTarget| -> bool {
        for (index, change) in diff.changes().iter().enumerate() {
            if !harmony_used[index] && change.target == target {
                harmony_used[index] = true;
                return change.before.is_none();
            }
        }
        false
    };

    commands
        .iter()
        .map(|command| {
            if matches!(command, Command::UpsertSend(_)) {
                // UpsertSend can either add a route or replace its fields. Only the
                // former reverses to a removal; an update reverses to another set.
                return match send_changes.next() {
                    Some(change)
                        if change.before.is_none()
                            && matches!(change.after, Some(crate::DiffValue::SendRoute(_))) =>
                    {
                        CommandKind::RemoveSend
                    }
                    _ => CommandKind::UpsertSend,
                };
            }
            // An upsert that created its entity reverses to a deletion; an update
            // reverses to another upsert of the previous value.
            if let Command::UpsertChord(upsert) = command {
                return if harmony_created(crate::DiffTarget::Chord(upsert.chord.id)) {
                    CommandKind::DeleteChord
                } else {
                    CommandKind::UpsertChord
                };
            }
            if let Command::UpsertKeySignature(upsert) = command {
                return if harmony_created(crate::DiffTarget::KeySignature(upsert.key.id)) {
                    CommandKind::DeleteKeySignature
                } else {
                    CommandKind::UpsertKeySignature
                };
            }
            inverse_history_kind(command.kind())
        })
        .collect()
}

fn inverse_history_kind(kind: CommandKind) -> CommandKind {
    match kind {
        CommandKind::CreateTrackGroup => CommandKind::UngroupTracks,
        CommandKind::UngroupTracks => CommandKind::CreateTrackGroup,
        CommandKind::AddTrack => CommandKind::DeleteTrack,
        CommandKind::DeleteTrack => CommandKind::AddTrack,
        CommandKind::AddClip | CommandKind::DuplicateClip => CommandKind::DeleteClip,
        CommandKind::DeleteClip => CommandKind::AddClip,
        CommandKind::AddTempoChange => CommandKind::DeleteTempoChange,
        CommandKind::DeleteTempoChange => CommandKind::AddTempoChange,
        CommandKind::AddMeterChange => CommandKind::DeleteMeterChange,
        CommandKind::DeleteMeterChange => CommandKind::AddMeterChange,
        CommandKind::AddNotes => CommandKind::DeleteNotes,
        CommandKind::DeleteNotes => CommandKind::AddNotes,
        CommandKind::AddMidiEvents => CommandKind::DeleteMidiEvents,
        CommandKind::DeleteMidiEvents => CommandKind::AddMidiEvents,
        // AddAutomationPoint appends a new value (including when another point
        // already shares its position), so its inverse is a point removal.
        CommandKind::AddAutomationPoint => CommandKind::DeleteAutomationPoint,
        CommandKind::DeleteAutomationPoint => CommandKind::AddAutomationPoint,
        // Clearing automation is undone by restoring the previous curve.
        CommandKind::ClearAutomation => CommandKind::AddAutomationPoint,
        // UpsertSend is handled with its before/after route presence above.
        CommandKind::UpsertSend => CommandKind::UpsertSend,
        CommandKind::RemoveSend => CommandKind::UpsertSend,
        CommandKind::RemoveEffect => CommandKind::InsertEffect,
        CommandKind::AddMarker => CommandKind::DeleteMarker,
        CommandKind::DeleteMarker => CommandKind::AddMarker,
        CommandKind::DeleteChord => CommandKind::UpsertChord,
        CommandKind::DeleteKeySignature => CommandKind::UpsertKeySignature,
        other => other,
    }
}

fn validate_all(batch: &Batch, proposing: bool) -> Result<(), CommandError> {
    validate_batch_structure(batch)?;
    for command in &batch.commands {
        ensure_available(command, proposing)?;
    }
    Ok(())
}

fn dry_run_apply(
    batch: &Batch,
    project: &Project,
    instruments: &[crate::PluginId],
) -> Result<Project, CommandError> {
    let mut draft = project.clone();
    for command in &batch.commands {
        apply_command(command, &mut draft)?;
        if let Command::DuplicateTracks(copy) = command {
            for id in &copy.tracks {
                let track = copy.copied_track_id(*id);
                if draft.track(track).is_some_and(|track| {
                    track
                        .chain()
                        .iter()
                        .filter(|effect| {
                            effect.plugin_id().is_instrument()
                                || instruments.contains(effect.plugin_id())
                        })
                        .count()
                        > 1
                }) {
                    return Err(CommandError::MultipleInstruments(track));
                }
            }
        }
        let track = match command {
            Command::InsertEffect(insert) => {
                let effect = draft
                    .track(insert.track)
                    .unwrap()
                    .chain()
                    .iter()
                    .find(|effect| effect.id() == insert.instance)
                    .unwrap();
                if !effect.plugin_id().is_instrument() && !instruments.contains(effect.plugin_id())
                {
                    continue;
                }
                insert.track
            }
            Command::ReplacePluginChain(replace) => replace.track,
            _ => continue,
        };
        if draft
            .track(track)
            .unwrap()
            .chain()
            .iter()
            .filter(|effect| {
                effect.plugin_id().is_instrument() || instruments.contains(effect.plugin_id())
            })
            .count()
            > 1
        {
            return Err(CommandError::MultipleInstruments(track));
        }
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

#[cfg(test)]
mod plugin_capture_history_tests {
    include!("command_bus/plugin_state_boundary_tests.rs");

    use super::*;
    use crate::{
        Db, InstanceId, PluginBackendKind, PluginId, TrackId, TrackKind, TrackMixState, TrackParam,
    };
    use uuid::Uuid;

    fn fixture() -> (Project, TrackId, InstanceId) {
        let sample_rate = 48_000;
        let meta = crate::ProjectMeta::new(
            1,
            crate::ProjectId::from_uuid(Uuid::from_u128(0x9_701)),
            sample_rate,
            crate::TempoMap::constant(sample_rate, 120.0).unwrap(),
            crate::TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let track_id = TrackId::from_uuid(Uuid::from_u128(0x9_702));
        let instance = InstanceId::from_uuid(Uuid::from_u128(0x9_703));
        let track = crate::Track::from_parts(
            track_id,
            TrackKind::Audio,
            "Track",
            Vec::new(),
            vec![crate::EffectInstance::new(
                instance,
                PluginId {
                    backend: PluginBackendKind::Vst3,
                    id: "test.capture-plugin".into(),
                },
                "FX",
                0,
            )],
            Vec::new(),
            TrackMixState::default(),
        );
        (
            Project::new(meta, vec![track], crate::MixerState::default(), Vec::new()).unwrap(),
            track_id,
            instance,
        )
    }

    fn user_context(timestamp: i64) -> ApplyContext {
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(timestamp),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
        )
    }

    fn automation_fixture() -> (Project, TrackId, String, Vec<crate::AutomationPoint>) {
        let sample_rate = 48_000;
        let meta = crate::ProjectMeta::new(
            1,
            crate::ProjectId::from_uuid(Uuid::from_u128(0x9_711)),
            sample_rate,
            crate::TempoMap::constant(sample_rate, 120.0).unwrap(),
            crate::TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let track_id = TrackId::from_uuid(Uuid::from_u128(0x9_712));
        let target = format!("track:{}:fader", track_id.as_uuid());
        let points = (0..775)
            .map(|index| crate::AutomationPoint {
                at: crate::ClipPlacement::Musical {
                    start: crate::BeatTick::new(index * 100).unwrap(),
                },
                value: -4.0,
                curve: if index % 2 == 0 {
                    crate::CurveShape::Bezier { tension: 0.35 }
                } else {
                    crate::CurveShape::Hold
                },
            })
            .collect::<Vec<_>>();
        let mut lane = crate::AutomationLane::new(
            crate::AutomationLaneId::from_uuid(Uuid::from_u128(0x9_713)),
            crate::AutomationTarget::TrackFader { track: track_id },
            crate::AutomationTimebase::Musical,
        );
        lane.points_mut().extend(points.iter().copied());
        let track = crate::Track::from_parts(
            track_id,
            TrackKind::Audio,
            "Automation",
            Vec::new(),
            Vec::new(),
            vec![lane],
            TrackMixState::default(),
        );
        let project =
            Project::new(meta, vec![track], crate::MixerState::default(), Vec::new()).unwrap();
        (project, track_id, target, points)
    }

    #[test]
    fn clone_undo_redo_share_history_until_a_commit_mutates_it() {
        let (project, track, _) = fixture();
        let mut original = CommandBus::new(project);
        original
            .apply_batch(
                Batch::new(
                    "Change volume",
                    vec![Command::SetTrackParam(crate::SetTrackParam {
                        track,
                        value: TrackParam::Volume(Db::new(-4.5).unwrap()),
                    })],
                ),
                user_context(1),
            )
            .unwrap();

        let original_history = original.history().to_vec();
        let mut branch = original.clone();
        assert!(Arc::ptr_eq(&original.history, &branch.history));
        assert!(Arc::ptr_eq(
            &original.shared_history(),
            &branch.shared_history()
        ));

        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8);
        branch.undo(&policy, false).unwrap();
        assert!(Arc::ptr_eq(&original.history, &branch.history));
        branch.redo(&policy, false).unwrap();
        assert!(Arc::ptr_eq(&original.history, &branch.history));

        branch
            .apply_batch(
                Batch::new(
                    "Change volume again",
                    vec![Command::SetTrackParam(crate::SetTrackParam {
                        track,
                        value: TrackParam::Volume(Db::new(-8.0).unwrap()),
                    })],
                ),
                user_context(2),
            )
            .unwrap();

        assert!(!Arc::ptr_eq(&original.history, &branch.history));
        assert_eq!(original.history(), original_history);
        assert_eq!(branch.history().len(), original_history.len() + 1);
    }

    #[test]
    fn one_point_update_on_large_lane_preserves_curve_and_is_undoable() {
        let (project, track_id, target, original) = automation_fixture();
        let mut bus = CommandBus::new(project);
        let index = 400;
        let expected = original[index];
        let updated_at = crate::ClipPlacement::Musical {
            start: crate::BeatTick::new(100_000).unwrap(),
        };
        let command = Command::UpdateAutomationPoint(crate::UpdateAutomationPoint {
            target,
            point_index: index,
            expected,
            at: updated_at,
            value: -3.5,
        });
        let wire = serde_json::to_value(&command).unwrap();
        assert_eq!(wire["kind"], "update_automation_point");
        assert_eq!(serde_json::from_value::<Command>(wire).unwrap(), command);
        let result = bus
            .apply_batch(
                Batch::new("Move automation point", vec![command.clone()]),
                user_context(1),
            )
            .unwrap();
        let ApplyBatchResult::Committed(result) = result else {
            panic!("execute context must commit");
        };
        assert_eq!(result.structured_diff().changes().len(), 1);
        assert_eq!(
            bus.project().track(track_id).unwrap().automation()[0]
                .points()
                .len(),
            775
        );
        let moved = bus.project().track(track_id).unwrap().automation()[0]
            .points()
            .iter()
            .find(|point| point.at == updated_at)
            .copied()
            .unwrap();
        assert_eq!(moved.value, -3.5);
        assert_eq!(moved.curve, expected.curve);

        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 1);
        bus.undo(&policy, false).unwrap();
        assert_eq!(
            bus.project().track(track_id).unwrap().automation()[0].points(),
            original
        );
        bus.redo(&policy, false).unwrap();
        let moved_again = bus.project().track(track_id).unwrap().automation()[0]
            .points()
            .iter()
            .find(|point| point.at == updated_at)
            .copied()
            .unwrap();
        assert_eq!(moved_again, moved);
    }

    #[test]
    fn one_point_delete_needs_no_confirmation_and_is_undoable() {
        let (project, track_id, target, original) = automation_fixture();
        let mut bus = CommandBus::new(project);
        let index = 127;
        let expected = original[index];
        let command = Command::DeleteAutomationPoint(crate::DeleteAutomationPoint {
            target,
            point_index: index,
            expected,
        });
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 1);

        let result = bus
            .apply_batch(
                Batch::new("Delete automation point", vec![command]),
                ApplyContext::execute(Actor::User, Timestamp::new(2), policy.clone()),
            )
            .unwrap();
        let ApplyBatchResult::Committed(result) = result else {
            panic!("execute context must commit");
        };
        assert_eq!(result.structured_diff().impact().destructive_effects(), 1);
        let after_delete = bus.project().track(track_id).unwrap().automation()[0]
            .points()
            .to_vec();
        assert_eq!(after_delete.len(), 774);
        assert!(!after_delete.contains(&expected));
        let undo = bus.undo(&policy, false).unwrap();
        assert_eq!(undo.structured_diff().impact().destructive_effects(), 0);
        assert_eq!(
            bus.project().track(track_id).unwrap().automation()[0].points(),
            original
        );
        bus.redo(&policy, false).unwrap();
        assert_eq!(
            bus.project().track(track_id).unwrap().automation()[0].points(),
            after_delete
        );
    }

    #[test]
    fn undoing_an_add_removes_the_track_without_confirmation() {
        let (project, _, _) = fixture();
        let mut bus = CommandBus::new(project);
        let added_track = TrackId::from_uuid(Uuid::from_u128(0x9_704));
        bus.apply_batch(
            Batch::new(
                "Add track",
                vec![Command::AddTrack(crate::AddTrack {
                    id: added_track,
                    kind: TrackKind::Audio,
                    name: "Added".to_owned(),
                })],
            ),
            user_context(1),
        )
        .unwrap();

        let policy =
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 8);
        let undo = bus.undo(&policy, false).unwrap();
        assert_eq!(undo.structured_diff().impact().destructive_effects(), 1);
        assert!(bus.project().track(added_track).is_none());

        let redo = bus.redo(&policy, false).unwrap();
        assert_eq!(redo.structured_diff().impact().destructive_effects(), 0);
        assert!(bus.project().track(added_track).is_some());
    }

    #[test]
    fn history_moves_preserve_custom_confirmation_for_safe_commands() {
        let (project, track, _) = fixture();
        let mut bus = CommandBus::new(project);
        bus.apply_batch(
            Batch::new(
                "Change volume",
                vec![Command::SetTrackParam(crate::SetTrackParam {
                    track,
                    value: TrackParam::Volume(Db::new(-6.0).unwrap()),
                })],
            ),
            user_context(1),
        )
        .unwrap();
        let policy = CommandPolicy::new(
            PermissionLevel::ExecuteSafe,
            true,
            false,
            vec![CommandKind::SetTrackParam],
            8,
        );

        assert!(matches!(
            bus.undo(&policy, false),
            Err(CommandError::ConfirmationRequired {
                kind: Some(CommandKind::SetTrackParam),
                ..
            })
        ));
        bus.undo(&policy, true).unwrap();
        assert!(matches!(
            bus.redo(&policy, false),
            Err(CommandError::ConfirmationRequired {
                kind: Some(CommandKind::SetTrackParam),
                ..
            })
        ));
        bus.redo(&policy, true).unwrap();

        let before = bus.project().clone();
        let cursor = bus.history_cursor();
        assert!(matches!(
            bus.undo(
                &CommandPolicy::for_level(PermissionLevel::ProposeOnly, 8),
                false
            ),
            Err(CommandError::ExecuteNotAllowed)
        ));
        assert_eq!(bus.project(), &before);
        assert_eq!(bus.history_cursor(), cursor);
    }

    #[test]
    fn undoing_clear_automation_restores_points_and_redo_clears_them() {
        let (project, _, target, points) = automation_fixture();
        let mut bus = CommandBus::new(project);
        let policy =
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 1024);
        bus.apply_batch(
            Batch::new(
                "Clear automation",
                vec![Command::ClearAutomation(crate::ClearAutomation {
                    target,
                    range: None,
                })],
            ),
            ApplyContext::execute(Actor::User, Timestamp::new(1), policy.clone()),
        )
        .unwrap();
        assert!(
            bus.project().tracks()[0].automation()[0]
                .points()
                .is_empty()
        );

        bus.undo(&policy, false).unwrap();
        assert_eq!(bus.project().tracks()[0].automation()[0].points(), points);
        bus.redo(&policy, false).unwrap();
        assert!(
            bus.project().tracks()[0].automation()[0]
                .points()
                .is_empty()
        );
    }

    #[test]
    fn automation_point_add_diff_tracks_duplicate_append_and_history_roundtrip() {
        let (project, track_id, target, original) = automation_fixture();
        let lane_id = project.track(track_id).unwrap().automation()[0].id();
        let mut bus = CommandBus::new(project.clone());
        let duplicate = original[2];
        let batch = Batch::new(
            "Append duplicate automation point",
            vec![Command::AddAutomationPoint(crate::AddAutomationPoint {
                target,
                at: duplicate.at,
                value: duplicate.value,
                curve: Some(duplicate.curve),
            })],
        );
        let safe = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8);
        let proposal = bus
            .apply_batch(
                batch.clone(),
                ApplyContext::propose(Actor::User, Timestamp::new(1), safe),
            )
            .unwrap();
        let ApplyBatchResult::Proposed(draft) = proposal else {
            panic!("proposal context must return a draft");
        };
        let diff = draft.structured_diff();
        assert_eq!(diff.changes().len(), 1);
        assert_eq!(
            diff.changes()[0].target,
            crate::DiffTarget::AutomationPoint {
                lane: lane_id,
                index: 3,
            }
        );
        assert_eq!(diff.changes()[0].operation, crate::DiffOperation::Add);
        assert!(diff.changes()[0].before.is_none());
        assert_eq!(
            diff.changes()[0].after,
            Some(crate::DiffValue::AutomationPoint(duplicate))
        );
        assert_eq!(diff.impact().affected_entities(), 1);
        assert_eq!(diff.impact().destructive_effects(), 0);
        assert_eq!(
            bus.project(),
            &project,
            "proposal must not mutate live state"
        );

        let committed = bus.apply_batch(batch, user_context(2)).unwrap();
        let ApplyBatchResult::Committed(committed) = committed else {
            panic!("execute context must commit");
        };
        assert_eq!(committed.structured_diff(), diff);
        let after = bus.project().track(track_id).unwrap().automation()[0]
            .points()
            .to_vec();
        assert_eq!(after.len(), original.len() + 1);
        assert_eq!(after[3], duplicate);

        let policy =
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 8);
        bus.undo(&policy, false).unwrap();
        assert_eq!(
            bus.project().track(track_id).unwrap().automation()[0].points(),
            original
        );
        bus.redo(&policy, false).unwrap();
        assert_eq!(
            bus.project().track(track_id).unwrap().automation()[0].points(),
            after
        );
    }

    #[test]
    fn clear_automation_diff_lists_each_removed_point_and_preserves_history() {
        let (project, track_id, target, original) = automation_fixture();
        let lane_id = project.track(track_id).unwrap().automation()[0].id();
        let mut bus = CommandBus::new(project.clone());
        let batch = Batch::new(
            "Clear automation",
            vec![Command::ClearAutomation(crate::ClearAutomation {
                target: target.clone(),
                range: None,
            })],
        );
        let policy =
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 1024);
        let proposal = bus
            .apply_batch(
                batch.clone(),
                ApplyContext::propose(Actor::User, Timestamp::new(1), policy.clone()),
            )
            .unwrap();
        let ApplyBatchResult::Proposed(draft) = proposal else {
            panic!("proposal context must return a draft");
        };
        let diff = draft.structured_diff();
        assert_eq!(diff.changes().len(), original.len());
        for (index, (change, point)) in diff.changes().iter().zip(&original).enumerate() {
            assert_eq!(
                change.target,
                crate::DiffTarget::AutomationPoint {
                    lane: lane_id,
                    index
                }
            );
            assert_eq!(change.operation, crate::DiffOperation::Delete);
            assert_eq!(
                change.before,
                Some(crate::DiffValue::AutomationPoint(*point))
            );
            assert!(change.after.is_none());
        }
        assert_eq!(diff.impact().affected_entities(), original.len());
        assert_eq!(diff.impact().destructive_effects(), original.len());
        assert_eq!(
            bus.project(),
            &project,
            "proposal must not mutate live state"
        );

        let committed = bus
            .apply_batch(
                batch,
                ApplyContext::execute(Actor::User, Timestamp::new(2), policy.clone()),
            )
            .unwrap();
        let ApplyBatchResult::Committed(committed) = committed else {
            panic!("execute context must commit");
        };
        assert_eq!(committed.structured_diff(), diff);
        assert!(
            bus.project().track(track_id).unwrap().automation()[0]
                .points()
                .is_empty()
        );

        let undo = bus.undo(&policy, false).unwrap();
        assert_eq!(undo.structured_diff().changes().len(), original.len());
        assert!(
            undo.structured_diff()
                .changes()
                .iter()
                .all(|change| change.operation == crate::DiffOperation::Add)
        );
        assert_eq!(
            bus.project().track(track_id).unwrap().automation()[0].points(),
            original
        );
        bus.redo(&policy, false).unwrap();
        assert!(
            bus.project().track(track_id).unwrap().automation()[0]
                .points()
                .is_empty()
        );

        let empty_clear = bus
            .apply_batch(
                Batch::new(
                    "Clear empty automation",
                    vec![Command::ClearAutomation(crate::ClearAutomation {
                        target,
                        range: None,
                    })],
                ),
                ApplyContext::execute(Actor::User, Timestamp::new(3), policy),
            )
            .unwrap();
        let ApplyBatchResult::Committed(empty_clear) = empty_clear else {
            panic!("execute context must commit");
        };
        assert!(empty_clear.structured_diff().changes().is_empty());
        assert_eq!(
            empty_clear.structured_diff().impact().affected_entities(),
            0
        );
        assert_eq!(
            empty_clear.structured_diff().impact().destructive_effects(),
            0
        );
    }

    #[test]
    fn upsert_send_undo_restores_both_route_creation_and_update() {
        let (project, source, _) = fixture();
        let mut bus = CommandBus::new(project);
        let destination = TrackId::from_uuid(Uuid::from_u128(0x9_705));
        bus.apply_batch(
            Batch::new(
                "Add bus",
                vec![Command::AddTrack(crate::AddTrack {
                    id: destination,
                    kind: TrackKind::Bus,
                    name: "Bus".to_owned(),
                })],
            ),
            user_context(1),
        )
        .unwrap();
        let send = |gain| {
            Command::UpsertSend(crate::UpsertSend {
                source,
                destination,
                gain: Db::new(gain).unwrap(),
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            })
        };
        let safe = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8);
        bus.apply_batch(Batch::new("Create send", vec![send(-3.0)]), user_context(2))
            .unwrap();
        assert_eq!(bus.project().mixer().sends().len(), 1);
        bus.undo(&safe, false).unwrap();
        assert!(bus.project().mixer().sends().is_empty());

        bus.apply_batch(
            Batch::new("Recreate send", vec![send(-3.0)]),
            user_context(3),
        )
        .unwrap();
        bus.apply_batch(Batch::new("Update send", vec![send(-9.0)]), user_context(4))
            .unwrap();
        bus.undo(&safe, false).unwrap();
        assert_eq!(
            bus.project().mixer().sends()[0].gain,
            Db::new(-3.0).unwrap()
        );
    }

    #[test]
    fn automation_point_expected_mismatch_rejects_without_partial_commit() {
        let (project, track_id, target, original) = automation_fixture();
        let mut bus = CommandBus::new(project);
        let index = 20;
        let mut stale = original[index];
        stale.value += 1.0;
        let before_revision = bus.revision();
        let error = bus
            .apply_batch(
                Batch::new(
                    "Stale automation edit",
                    vec![
                        Command::SetTrackParam(crate::SetTrackParam {
                            track: track_id,
                            value: TrackParam::Volume(Db::new(-3.0).unwrap()),
                        }),
                        Command::UpdateAutomationPoint(crate::UpdateAutomationPoint {
                            target,
                            point_index: index,
                            expected: stale,
                            at: original[index].at,
                            value: original[index].value,
                        }),
                    ],
                ),
                user_context(1),
            )
            .unwrap_err();
        assert!(matches!(
            error,
            CommandError::AutomationPointConflict { point_index: 20 }
        ));
        assert_eq!(bus.revision(), before_revision);
        assert_eq!(
            bus.project().track(track_id).unwrap().automation()[0].points(),
            original
        );
        assert_eq!(bus.project().track(track_id).unwrap().volume(), Db::UNITY);
    }

    #[test]
    fn automation_point_commands_are_published_in_command_json_schema() {
        let schema = serde_json::to_string(&schemars::schema_for!(Command)).unwrap();
        assert!(schema.contains("update_automation_point"));
        assert!(schema.contains("delete_automation_point"));
        assert!(schema.contains("expected"));
        assert!(schema.contains("point_index"));
    }

    #[test]
    fn maintenance_detaches_history_before_rebasing_snapshots() {
        let (project, track, instance) = fixture();
        let mut original = CommandBus::new(project);
        original
            .apply_batch(
                Batch::new(
                    "Change volume",
                    vec![Command::SetTrackParam(crate::SetTrackParam {
                        track,
                        value: TrackParam::Volume(Db::new(-4.5).unwrap()),
                    })],
                ),
                user_context(1),
            )
            .unwrap();

        let original_history = original.history().to_vec();
        let mut branch = original.clone();
        assert!(Arc::ptr_eq(&original.history, &branch.history));
        branch
            .apply_plugin_state_maintenance(
                Batch::new(
                    "Capture live plugin state",
                    vec![Command::LoadPluginPreset(crate::LoadPluginPreset {
                        instance,
                        preset_ref: "captured-state-q".into(),
                        clear_parameter_overrides: false,
                    })],
                ),
                user_context(2),
            )
            .unwrap();

        assert!(!Arc::ptr_eq(&original.history, &branch.history));
        assert_eq!(original.history(), original_history);
        assert_eq!(branch.history().len(), 1);
        assert_eq!(branch.history_cursor(), original.history_cursor());
    }

    #[test]
    fn plugin_capture_is_not_an_undo_step_and_volume_undo_keeps_capture_ref() {
        let (project, track, instance) = fixture();
        let mut bus = CommandBus::new(project);
        bus.apply_batch(
            Batch::new(
                "Change volume",
                vec![Command::SetTrackParam(crate::SetTrackParam {
                    track,
                    value: TrackParam::Volume(Db::new(-4.5).unwrap()),
                })],
            ),
            user_context(1),
        )
        .unwrap();
        bus.apply_plugin_state_maintenance(
            Batch::new(
                "Capture live plugin state",
                vec![Command::LoadPluginPreset(crate::LoadPluginPreset {
                    instance,
                    preset_ref: "captured-state-q".into(),
                    clear_parameter_overrides: false,
                })],
            ),
            user_context(2),
        )
        .unwrap();
        assert_eq!(bus.history().len(), 1);
        assert_eq!(bus.history_cursor(), 1);

        bus.undo(
            &CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
            false,
        )
        .unwrap();
        let effect = &bus.project().tracks()[0].chain()[0];
        assert_eq!(bus.project().tracks()[0].volume(), Db::UNITY);
        assert_eq!(effect.state_ref().unwrap().hash, "captured-state-q");
    }

    #[test]
    fn maintenance_keeps_redo_tail_and_rebases_only_current_preset_segment() {
        let (project, track, instance) = fixture();
        let mut bus = CommandBus::new(project);
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8);
        bus.apply_batch(
            Batch::new(
                "Load preset A",
                vec![Command::LoadPluginPreset(crate::LoadPluginPreset {
                    instance,
                    preset_ref: "preset-a".into(),
                    clear_parameter_overrides: false,
                })],
            ),
            user_context(1),
        )
        .unwrap();
        bus.apply_batch(
            Batch::new(
                "Load preset P",
                vec![Command::LoadPluginPreset(crate::LoadPluginPreset {
                    instance,
                    preset_ref: "preset-p".into(),
                    clear_parameter_overrides: false,
                })],
            ),
            user_context(2),
        )
        .unwrap();
        bus.apply_batch(
            Batch::new(
                "Change volume",
                vec![Command::SetTrackParam(crate::SetTrackParam {
                    track,
                    value: TrackParam::Volume(Db::new(-4.5).unwrap()),
                })],
            ),
            user_context(3),
        )
        .unwrap();
        bus.apply_batch(
            Batch::new(
                "Mute track",
                vec![Command::SetTrackParam(crate::SetTrackParam {
                    track,
                    value: TrackParam::Mute(true),
                })],
            ),
            user_context(4),
        )
        .unwrap();
        bus.undo(&policy, false).unwrap();
        assert_eq!(bus.history_cursor(), 3);
        let old_history_snapshot = bus.history().to_vec();

        let audit = bus
            .apply_plugin_state_maintenance(
                Batch::new(
                    "Capture live plugin state",
                    vec![Command::LoadPluginPreset(crate::LoadPluginPreset {
                        instance,
                        preset_ref: "capture-q".into(),
                        clear_parameter_overrides: false,
                    })],
                ),
                user_context(5),
            )
            .unwrap();
        assert_eq!(bus.history().len(), 4);
        assert_eq!(bus.history_cursor(), 3);
        assert_eq!(audit.audit_entry().id().get(), 5);
        assert_eq!(bus.history().last().unwrap().id().get(), 4);
        let UndoStrategy::Snapshot { after, .. } = old_history_snapshot[2].undo_strategy() else {
            panic!("expected snapshot undo strategy");
        };
        assert_eq!(
            after.project().tracks()[0].chain()[0]
                .state_ref()
                .unwrap()
                .hash,
            "preset-p",
            "previously shared snapshots stay immutable after COW rebase"
        );

        bus.redo(&policy, false).unwrap();
        assert!(bus.project().tracks()[0].mute());
        assert_eq!(
            bus.project().tracks()[0].chain()[0]
                .state_ref()
                .unwrap()
                .hash,
            "capture-q"
        );
        bus.undo(&policy, false).unwrap();
        assert!(!bus.project().tracks()[0].mute());
        bus.undo(&policy, false).unwrap();
        assert_eq!(bus.project().tracks()[0].volume(), Db::UNITY);
        assert_eq!(
            bus.project().tracks()[0].chain()[0]
                .state_ref()
                .unwrap()
                .hash,
            "capture-q"
        );
        bus.undo(&policy, false).unwrap();
        assert_eq!(
            bus.project().tracks()[0].chain()[0]
                .state_ref()
                .unwrap()
                .hash,
            "preset-a"
        );
        bus.redo(&policy, false).unwrap();
        assert_eq!(
            bus.project().tracks()[0].chain()[0]
                .state_ref()
                .unwrap()
                .hash,
            "preset-p"
        );
        bus.redo(&policy, false).unwrap();
        assert_eq!(bus.project().tracks()[0].volume(), Db::new(-4.5).unwrap());
        assert_eq!(
            bus.project().tracks()[0].chain()[0]
                .state_ref()
                .unwrap()
                .hash,
            "capture-q"
        );
        bus.redo(&policy, false).unwrap();
        assert!(bus.project().tracks()[0].mute());
        assert_eq!(
            bus.project().tracks()[0].chain()[0]
                .state_ref()
                .unwrap()
                .hash,
            "capture-q"
        );
    }

    #[test]
    fn maintenance_rejects_other_commands_and_denied_policy_atomically() {
        let (project, track, instance) = fixture();
        let mut bus = CommandBus::new(project);
        let original = bus.clone();
        let non_capture = bus
            .apply_plugin_state_maintenance(
                Batch::new(
                    "not maintenance",
                    vec![Command::SetTrackParam(crate::SetTrackParam {
                        track,
                        value: TrackParam::Mute(true),
                    })],
                ),
                user_context(1),
            )
            .unwrap_err();
        assert_eq!(non_capture, CommandError::MaintenanceOnlyPluginState);
        assert_eq!(bus, original);

        let denied = bus
            .apply_plugin_state_maintenance(
                Batch::new(
                    "capture denied",
                    vec![Command::LoadPluginPreset(crate::LoadPluginPreset {
                        instance,
                        preset_ref: "capture-q".into(),
                        clear_parameter_overrides: false,
                    })],
                ),
                ApplyContext::execute(
                    Actor::User,
                    Timestamp::new(2),
                    CommandPolicy::for_level(PermissionLevel::ReadOnly, 8),
                ),
            )
            .unwrap_err();
        assert_eq!(denied, CommandError::ReadOnly);
        assert_eq!(bus, original);
    }

    #[test]
    fn same_hash_explicit_preset_boundary_preserves_both_snapshots() {
        let (project, _, instance) = fixture();
        let mut bus = CommandBus::new(project);
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8);
        for timestamp in [1, 2] {
            bus.apply_batch(
                Batch::new(
                    "Load preset A",
                    vec![Command::LoadPluginPreset(crate::LoadPluginPreset {
                        instance,
                        preset_ref: "preset-a".into(),
                        clear_parameter_overrides: false,
                    })],
                ),
                user_context(timestamp),
            )
            .unwrap();
        }
        assert_eq!(bus.history_cursor(), 2);

        bus.apply_plugin_state_maintenance(
            Batch::new(
                "Capture modified live state",
                vec![Command::LoadPluginPreset(crate::LoadPluginPreset {
                    instance,
                    preset_ref: "capture-q".into(),
                    clear_parameter_overrides: false,
                })],
            ),
            user_context(3),
        )
        .unwrap();

        bus.undo(&policy, false).unwrap();
        assert_eq!(
            bus.project().tracks()[0].chain()[0]
                .state_ref()
                .unwrap()
                .hash,
            "preset-a"
        );
        bus.redo(&policy, false).unwrap();
        assert_eq!(
            bus.project().tracks()[0].chain()[0]
                .state_ref()
                .unwrap()
                .hash,
            "preset-a"
        );
        bus.undo(&policy, false).unwrap();
        assert_eq!(
            bus.project().tracks()[0].chain()[0]
                .state_ref()
                .unwrap()
                .hash,
            "preset-a"
        );
        bus.undo(&policy, false).unwrap();
        assert!(bus.project().tracks()[0].chain()[0].state_ref().is_none());
    }

    #[test]
    fn maintenance_rebase_does_not_cross_reused_instance_with_different_plugin() {
        let (project, track, _) = fixture();
        let mut bus = CommandBus::new(project);
        let policy =
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 8);
        for (timestamp, plugin_id) in [(1, "vst3:plugin-b"), (2, "vst3:plugin-a")] {
            bus.apply_batch(
                Batch::new(
                    "Replace effect chain",
                    vec![Command::ReplacePluginChain(crate::ReplacePluginChain {
                        track,
                        plugin_ids: vec![plugin_id.into()],
                    })],
                ),
                ApplyContext::execute(Actor::User, Timestamp::new(timestamp), policy.clone())
                    .with_confirmation(true),
            )
            .unwrap();
        }
        let instance = bus.project().tracks()[0].chain()[0].id();
        bus.apply_batch(
            Batch::new(
                "Change volume",
                vec![Command::SetTrackParam(crate::SetTrackParam {
                    track,
                    value: TrackParam::Volume(Db::new(-4.5).unwrap()),
                })],
            ),
            user_context(3),
        )
        .unwrap();

        bus.apply_plugin_state_maintenance(
            Batch::new(
                "Capture live plugin state",
                vec![Command::LoadPluginPreset(crate::LoadPluginPreset {
                    instance,
                    preset_ref: "capture-q".into(),
                    clear_parameter_overrides: false,
                })],
            ),
            user_context(4),
        )
        .unwrap();

        bus.undo(&policy, true).unwrap();
        let current = &bus.project().tracks()[0].chain()[0];
        assert_eq!(current.id(), instance);
        assert_eq!(current.plugin_id().id, "plugin-a");
        assert_eq!(current.state_ref().unwrap().hash, "capture-q");

        bus.undo(&policy, true).unwrap();
        let restored_previous_plugin = &bus.project().tracks()[0].chain()[0];
        assert_eq!(restored_previous_plugin.id(), instance);
        assert_eq!(restored_previous_plugin.plugin_id().id, "plugin-b");
        assert!(
            restored_previous_plugin.state_ref().is_none(),
            "capture from plugin-a must not be attached to a different plugin reusing the id"
        );
    }

    #[test]
    fn authoritative_capture_clears_stale_overrides_across_undo_snapshots() {
        let (project, track, instance) = fixture();
        let mut bus = CommandBus::new(project);
        bus.apply_batch(
            Batch::new(
                "Set stale vendor parameter",
                vec![Command::SetEffectParam(crate::SetEffectParam {
                    instance,
                    param_id: "vst3:4".into(),
                    value: 0.259,
                })],
            ),
            user_context(1),
        )
        .unwrap();

        bus.apply_plugin_state_maintenance(
            Batch::new(
                "Capture authoritative vendor state",
                vec![Command::LoadPluginPreset(crate::LoadPluginPreset {
                    instance,
                    preset_ref: "vendor-state".into(),
                    clear_parameter_overrides: true,
                })],
            ),
            user_context(2),
        )
        .unwrap();
        assert!(bus.project().tracks()[0].chain()[0].params().is_empty());

        bus.apply_batch(
            Batch::new(
                "Rename after capture",
                vec![Command::RenameTrack(crate::RenameTrack {
                    track,
                    name: "After capture".into(),
                })],
            ),
            user_context(3),
        )
        .unwrap();
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8);
        bus.undo(&policy, false).unwrap();
        let effect = &bus.project().tracks()[0].chain()[0];
        assert!(effect.params().is_empty());
        assert_eq!(effect.state_ref().unwrap().hash, "vendor-state");
    }

    fn group(id: u128) -> UndoGroup {
        UndoGroup {
            id: Uuid::from_u128(id),
            label: format!("AI: group {id}"),
        }
    }

    fn grouped(timestamp: i64, group: Option<UndoGroup>) -> ApplyContext {
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(timestamp),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64),
        )
        .with_undo_group(group)
    }

    fn volume_batch(label: &str, track: TrackId, count: usize, base: f64) -> Batch {
        Batch::new(
            label,
            (0..count)
                .map(|index| {
                    Command::SetTrackParam(crate::SetTrackParam {
                        track,
                        value: TrackParam::Volume(Db::new(base - index as f64 * 0.01).unwrap()),
                    })
                })
                .collect(),
        )
    }

    fn mute_batch(track: TrackId, mute: bool) -> Batch {
        Batch::new(
            "Mute",
            vec![Command::SetTrackParam(crate::SetTrackParam {
                track,
                value: TrackParam::Mute(mute),
            })],
        )
    }

    #[test]
    fn caller_batch_limit_remains_independent_of_history_limit() {
        let (project, track, _) = fixture();
        let mut bus = CommandBus::new(project);
        let before = bus.project().clone();
        let policy =
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64).with_history_budget(4096);
        let error = bus
            .apply_batch(
                volume_batch("Caller limit", track, 65, -1.0),
                ApplyContext::execute(Actor::User, Timestamp::new(1), policy),
            )
            .unwrap_err();
        assert!(matches!(
            error,
            CommandError::BatchTooLarge {
                actual: 65,
                maximum: 64
            }
        ));
        assert_eq!(bus.project(), &before);
        assert_eq!(bus.history_cursor(), 0);
        assert_eq!(bus.revision(), ProjectRevision::ZERO);
        let policy =
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 4096).with_history_budget(64);
        assert_eq!(policy.max_batch_size(), 4096);
        assert_eq!(policy.max_history_size(), 64);
    }

    #[test]
    fn grouped_history_moves_enforce_the_combined_command_budget() {
        let (project, track, _) = fixture();
        let mut bus = CommandBus::new(project);
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64);
        let g = group(1);
        bus.apply_batch(
            volume_batch("First", track, 40, -1.0),
            grouped(1, Some(g.clone())),
        )
        .unwrap();
        bus.apply_batch(
            volume_batch("Second", track, 40, -3.0),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(2),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 128),
            )
            .with_undo_group(Some(g)),
        )
        .unwrap();
        let committed_volume = bus.project().tracks()[0].volume();
        let committed_revision = bus.revision();
        assert_eq!(bus.undo_span(), Some(0..2));
        assert_eq!(bus.redo_span(), None);

        assert!(matches!(
            bus.undo(&policy, false),
            Err(CommandError::BatchTooLarge {
                actual: 80,
                maximum: 64
            })
        ));
        assert_eq!(bus.revision(), committed_revision);
        assert_eq!(bus.history_cursor(), 2);
        assert_eq!(bus.project().tracks()[0].volume(), committed_volume);
        let authorized = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 128);
        let undo = bus.undo(&authorized, false).unwrap();
        assert_eq!(bus.project().tracks()[0].volume(), Db::UNITY);
        assert_eq!(bus.history_cursor(), 0);
        assert_eq!(undo.revision, committed_revision.next().unwrap());
        assert_eq!(undo.structured_diff.changes().len(), 80);
        assert_eq!(bus.undo_span(), None);
        assert_eq!(bus.redo_span(), Some(0..2));
        assert!(matches!(
            bus.undo(&policy, false),
            Err(CommandError::NothingToUndo)
        ));

        assert!(matches!(
            bus.redo(&policy, false),
            Err(CommandError::BatchTooLarge {
                actual: 80,
                maximum: 64
            })
        ));
        assert_eq!(bus.revision(), undo.revision);
        assert_eq!(bus.history_cursor(), 0);
        assert_eq!(bus.project().tracks()[0].volume(), Db::UNITY);
        let redo = bus.redo(&authorized, false).unwrap();
        assert_eq!(bus.project().tracks()[0].volume(), committed_volume);
        assert_eq!(bus.history_cursor(), 2);
        assert_eq!(redo.revision, undo.revision.next().unwrap());
        assert_eq!(redo.structured_diff.changes().len(), 80);
        assert!(matches!(
            bus.redo(&policy, false),
            Err(CommandError::NothingToRedo)
        ));
    }

    #[test]
    fn grouped_commit_rejects_an_append_that_exceeds_the_undo_budget() {
        let (project, track, _) = fixture();
        let mut bus = CommandBus::new(project);
        let g = group(100);
        bus.apply_batch(
            volume_batch("First", track, 40, -1.0),
            grouped(1, Some(g.clone())),
        )
        .unwrap();
        let before = bus.project().clone();
        let revision = bus.revision();
        assert!(matches!(
            bus.apply_batch(volume_batch("Second", track, 40, -3.0), grouped(2, Some(g))),
            Err(CommandError::BatchTooLarge {
                actual: 80,
                maximum: 64
            })
        ));
        assert_eq!(bus.project(), &before);
        assert_eq!(bus.revision(), revision);
        assert_eq!(bus.history_cursor(), 1);
        bus.undo(
            &CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64),
            false,
        )
        .unwrap();
        assert_eq!(bus.project().tracks()[0].volume(), Db::UNITY);
    }

    #[test]
    fn history_budget_allows_long_runs_without_enlarging_transactions() {
        let (project, track, _) = fixture();
        let mut bus = CommandBus::new(project.clone());
        let policy =
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64).with_history_budget(128);
        let g = group(101);
        for index in 0..65 {
            bus.apply_batch(
                volume_batch("Small edit", track, 1, -1.0 - index as f64 * 0.01),
                ApplyContext::execute(Actor::User, Timestamp::new(index), policy.clone())
                    .with_undo_group(Some(g.clone())),
            )
            .unwrap();
        }
        let after = bus.project().clone();
        let revision = bus.revision();
        assert_eq!(bus.undo_span(), Some(0..65));
        assert!(matches!(
            bus.apply_batch(
                volume_batch("Oversized transaction", track, 65, -3.0),
                ApplyContext::execute(Actor::User, Timestamp::new(66), policy.clone()),
            ),
            Err(CommandError::BatchTooLarge {
                actual: 65,
                maximum: 64
            })
        ));
        assert_eq!(bus.project(), &after);
        assert_eq!(bus.revision(), revision);
        bus.undo(&policy, false).unwrap();
        assert_eq!(bus.project(), &project);
        bus.redo(&policy, false).unwrap();
        assert_eq!(bus.project(), &after);
        // A smaller aggregate budget cannot move or append to the accepted group.
        let small = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64);
        let before_failed_undo = bus.revision();
        assert!(bus.undo(&small, false).is_err());
        assert_eq!(bus.revision(), before_failed_undo);
        assert_eq!(bus.project(), &after);
        let bounded = policy.with_history_budget(65);
        assert!(
            bus.apply_batch(
                volume_batch("Over history budget", track, 1, -5.0),
                ApplyContext::execute(Actor::User, Timestamp::new(67), bounded)
                    .with_undo_group(Some(g)),
            )
            .is_err()
        );
        assert_eq!(bus.project(), &after);
        assert_eq!(bus.history_cursor(), 65);
    }

    #[test]
    fn ungrouped_edit_between_grouped_entries_splits_the_undo_spans() {
        let (project, track, _) = fixture();
        let mut bus = CommandBus::new(project);
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8);
        let g = group(2);
        bus.apply_batch(mute_batch(track, true), grouped(1, Some(g.clone())))
            .unwrap();
        bus.apply_batch(volume_batch("GUI", track, 1, -2.0), grouped(2, None))
            .unwrap();
        bus.apply_batch(volume_batch("Again", track, 1, -4.0), grouped(3, Some(g)))
            .unwrap();
        assert_eq!(bus.undo_span(), Some(2..3));
        bus.undo(&policy, false).unwrap();
        assert_eq!(bus.project().tracks()[0].volume(), Db::new(-2.0).unwrap());
        assert_eq!(bus.undo_span(), Some(1..2));
        assert_eq!(bus.redo_span(), Some(2..3));
        bus.undo(&policy, false).unwrap();
        assert_eq!(bus.project().tracks()[0].volume(), Db::UNITY);
        assert!(bus.project().tracks()[0].mute());
        assert_eq!(bus.undo_span(), Some(0..1));
        bus.undo(&policy, false).unwrap();
        assert!(!bus.project().tracks()[0].mute());
    }

    #[test]
    fn adjacent_distinct_groups_undo_separately() {
        let (project, track, _) = fixture();
        let mut bus = CommandBus::new(project);
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8);
        for (index, id) in [(0, 10_u128), (1, 10), (2, 11), (3, 11)] {
            bus.apply_batch(
                volume_batch("Step", track, 1, -1.0 - index as f64),
                grouped(index, Some(group(id))),
            )
            .unwrap();
        }
        assert_eq!(bus.undo_span(), Some(2..4));
        bus.undo(&policy, false).unwrap();
        assert_eq!(bus.project().tracks()[0].volume(), Db::new(-2.0).unwrap());
        assert_eq!(bus.undo_span(), Some(0..2));
        bus.undo(&policy, false).unwrap();
        assert_eq!(bus.project().tracks()[0].volume(), Db::UNITY);
        assert_eq!(bus.redo_span(), Some(0..2));
        bus.redo(&policy, false).unwrap();
        assert_eq!(bus.redo_span(), Some(2..4));
    }

    #[test]
    fn preset_boundary_inside_a_group_keeps_captured_state_through_undo_and_redo() {
        let (project, track, instance) = fixture();
        let mut bus = CommandBus::new(project);
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8);
        let load = |preset: &str| {
            Batch::new(
                "Load preset",
                vec![Command::LoadPluginPreset(crate::LoadPluginPreset {
                    instance,
                    preset_ref: preset.into(),
                    clear_parameter_overrides: false,
                })],
            )
        };
        let g = group(3);
        bus.apply_batch(load("preset-a"), grouped(1, None)).unwrap();
        bus.apply_batch(
            volume_batch("Fader", track, 1, -2.0),
            grouped(2, Some(g.clone())),
        )
        .unwrap();
        bus.apply_batch(load("preset-p"), grouped(3, Some(g.clone())))
            .unwrap();
        bus.apply_batch(mute_batch(track, true), grouped(4, Some(g)))
            .unwrap();
        bus.apply_plugin_state_maintenance(load("capture-q"), user_context(5))
            .unwrap();
        let hash = |bus: &CommandBus| {
            bus.project().tracks()[0].chain()[0]
                .state_ref()
                .unwrap()
                .hash
                .clone()
        };
        assert_eq!(hash(&bus), "capture-q");

        assert_eq!(bus.undo_span(), Some(1..4));
        bus.undo(&policy, false).unwrap();
        assert_eq!(bus.project().tracks()[0].volume(), Db::UNITY);
        assert_eq!(hash(&bus), "preset-a");
        bus.redo(&policy, false).unwrap();
        assert!(bus.project().tracks()[0].mute());
        assert_eq!(hash(&bus), "capture-q");
    }

    #[test]
    fn denied_entry_inside_a_group_leaves_project_revision_and_cursor_unchanged() {
        let (project, track, _) = fixture();
        let mut bus = CommandBus::new(project);
        let safe = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8);
        let custom = CommandPolicy::new(
            PermissionLevel::ExecuteSafe,
            true,
            false,
            vec![CommandKind::DeleteTrack],
            8,
        );
        let g = group(4);
        bus.apply_batch(
            Batch::new(
                "Add track",
                vec![Command::AddTrack(crate::AddTrack {
                    id: TrackId::from_uuid(Uuid::from_u128(0x9_7f0)),
                    kind: TrackKind::Audio,
                    name: "Added".to_owned(),
                })],
            ),
            grouped(1, Some(g.clone())),
        )
        .unwrap();
        bus.apply_batch(mute_batch(track, true), grouped(2, Some(g)))
            .unwrap();
        let project_before = bus.project().clone();
        let revision = bus.revision();
        let cursor = bus.history_cursor();
        assert!(matches!(
            bus.undo(&custom, false),
            Err(CommandError::ConfirmationRequired {
                kind: Some(CommandKind::DeleteTrack),
                ..
            })
        ));
        assert_eq!(bus.project(), &project_before);
        assert_eq!(bus.revision(), revision);
        assert_eq!(bus.history_cursor(), cursor);

        bus.undo(&safe, false).unwrap();
        assert_eq!(bus.project().tracks().len(), 1);
        // Redo of the Add track entry is safe, so only the cursor and project move.
        let after_undo = bus.project().clone();
        let redo_revision = bus.revision();
        bus.redo(&safe, false).unwrap();
        assert_ne!(bus.project(), &after_undo);
        assert_eq!(bus.revision(), redo_revision.next().unwrap());
    }

    #[test]
    fn commit_after_undoing_a_group_drops_its_redo_span() {
        let (project, track, _) = fixture();
        let mut bus = CommandBus::new(project);
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8);
        let g = group(5);
        bus.apply_batch(mute_batch(track, true), grouped(1, Some(g.clone())))
            .unwrap();
        bus.apply_batch(volume_batch("Fader", track, 1, -2.0), grouped(2, Some(g)))
            .unwrap();
        bus.undo(&policy, false).unwrap();
        assert_eq!(bus.redo_span(), Some(0..2));
        bus.apply_batch(volume_batch("New", track, 1, -6.0), grouped(3, None))
            .unwrap();
        assert_eq!(bus.redo_span(), None);
        assert_eq!(bus.history().len(), 1);
        assert!(matches!(
            bus.redo(&policy, false),
            Err(CommandError::NothingToRedo)
        ));
    }
}

#[cfg(test)]
mod plugin_chain_reorder_tests {
    use super::*;
    use crate::{
        AutomationLane, AutomationLaneId, AutomationTarget, AutomationTimebase, EffectInstance,
        InstanceId, MixerState, PluginBackendKind, PluginBusPort, PluginId, SendRoute,
        StateBlobRef, Track, TrackId, TrackKind, TrackMixState,
    };
    use uuid::Uuid;

    fn fixture() -> (Project, TrackId, TrackId, Vec<EffectInstance>) {
        let sample_rate = 48_000;
        let meta = crate::ProjectMeta::new(
            1,
            crate::ProjectId::from_uuid(Uuid::from_u128(0x9_801)),
            sample_rate,
            crate::TempoMap::constant(sample_rate, 120.0).unwrap(),
            crate::TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let track_id = TrackId::from_uuid(Uuid::from_u128(0x9_802));
        let bus_id = TrackId::from_uuid(Uuid::from_u128(0x9_803));
        let plugin_id = PluginId {
            backend: PluginBackendKind::BuiltIn,
            id: "float.eq".to_owned(),
        };
        let mut effects = (0..3)
            .map(|index| {
                let mut effect = EffectInstance::new(
                    InstanceId::from_uuid(Uuid::from_u128(0x9_810 + index)),
                    plugin_id.clone(),
                    format!("slot-{index}"),
                    17 + index as u32,
                );
                effect.set_param("mid_gain_db".to_owned(), index as f64 - 1.0);
                effect.set_enabled(index != 1);
                effect.set_state_ref(StateBlobRef {
                    hash: format!("state-hash-{index}"),
                });
                effect
            })
            .collect::<Vec<_>>();
        let first = effects[0].clone();
        let lane = AutomationLane::new(
            AutomationLaneId::from_uuid(Uuid::from_u128(0x9_820)),
            AutomationTarget::Plugin {
                instance_id: first.id(),
                stable_slot_id: first.stable_slot_id().to_owned(),
                plugin_id: first.plugin_id().clone(),
                param_id: "mid_gain_db".to_owned(),
            },
            AutomationTimebase::Musical,
        );
        let track = Track::from_parts(
            track_id,
            TrackKind::Audio,
            "Track",
            Vec::new(),
            effects.clone(),
            vec![lane],
            TrackMixState::default(),
        );
        let bus = Track::new(bus_id, TrackKind::Bus, "Bus");
        let mixer = MixerState::with_sends(
            None,
            vec![SendRoute {
                source: track_id,
                destination: bus_id,
                gain: crate::Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: Some(PluginBusPort {
                    instance: first.id(),
                    bus: 1,
                }),
                destination_input: None,
            }],
        );
        let project = Project::new(meta, vec![track, bus], mixer, Vec::new()).unwrap();
        (project, track_id, bus_id, std::mem::take(&mut effects))
    }

    fn safe_context(timestamp: i64) -> ApplyContext {
        ApplyContext::execute(
            Actor::User,
            Timestamp::new(timestamp),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
        )
    }

    fn reorder(track: TrackId, effects: &[EffectInstance]) -> Command {
        Command::ReorderPluginChain(crate::ReorderPluginChain {
            track,
            instances: effects.iter().rev().map(EffectInstance::id).collect(),
        })
    }

    #[test]
    fn reorders_existing_instances_and_preserves_state_references_and_routes_through_undo_redo() {
        let (project, track_id, _, original) = fixture();
        let mut bus = CommandBus::new(project.clone());
        let command = reorder(track_id, &original);
        assert_eq!(command.kind(), CommandKind::ReorderPluginChain);
        assert_eq!(
            crate::command_capability(command.kind()).permission_class(),
            crate::PermissionClass::Safe
        );
        let diff = command.describe(&project);
        assert_eq!(diff.changes().len(), 1);
        assert_eq!(diff.changes()[0].operation, crate::DiffOperation::Move);
        assert!(matches!(
            diff.changes()[0].before,
            Some(crate::DiffValue::EffectChain(ref chain)) if chain == &original
        ));

        bus.apply_batch(
            Batch::new("Reorder effects", vec![command]),
            safe_context(1),
        )
        .unwrap();
        let after = bus.project().clone();
        let reordered = after.track(track_id).unwrap().chain();
        assert_eq!(
            reordered.iter().map(EffectInstance::id).collect::<Vec<_>>(),
            original
                .iter()
                .rev()
                .map(EffectInstance::id)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            reordered,
            original.iter().rev().cloned().collect::<Vec<_>>()
        );
        assert_eq!(
            after.track(track_id).unwrap().automation(),
            project.track(track_id).unwrap().automation()
        );
        assert_eq!(after.mixer().sends(), project.mixer().sends());

        bus.undo(
            &CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
            false,
        )
        .unwrap();
        assert_eq!(bus.project(), &project);
        bus.redo(
            &CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
            false,
        )
        .unwrap();
        assert_eq!(bus.project(), &after);
    }

    #[test]
    fn rejects_duplicate_missing_and_other_track_instances_atomically() {
        let (project, track_id, bus_id, original) = fixture();
        let ids = original.iter().map(EffectInstance::id).collect::<Vec<_>>();
        let invalid_orders = [
            vec![ids[0], ids[0], ids[2]],
            vec![
                ids[0],
                InstanceId::from_uuid(Uuid::from_u128(0x9_899)),
                ids[2],
            ],
            vec![ids[0], ids[1]],
            vec![
                ids[0],
                ids[1],
                InstanceId::from_uuid(Uuid::from_u128(0x9_899)),
            ],
        ];
        let mut bus = CommandBus::new(project.clone());
        for instances in invalid_orders {
            let invalid = Command::ReorderPluginChain(crate::ReorderPluginChain {
                track: track_id,
                instances,
            });
            assert!(matches!(
                invalid.validate(&project),
                Err(crate::CommandError::InvalidPluginChainPermutation(id)) if id == track_id
            ));
            assert!(
                bus.apply_batch(
                    Batch::new(
                        "Invalid reorder",
                        vec![
                            Command::RenameTrack(crate::RenameTrack {
                                track: track_id,
                                name: "must not commit".to_owned(),
                            }),
                            invalid,
                        ],
                    ),
                    safe_context(1),
                )
                .is_err()
            );
            assert_eq!(bus.project(), &project);
        }

        let foreign = InstanceId::from_uuid(Uuid::from_u128(0x9_899));
        let mut other_track = Track::new(bus_id, TrackKind::Bus, "Bus");
        other_track.chain_mut().push(EffectInstance::new(
            foreign,
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.eq".to_owned(),
            },
            "foreign-slot",
            0,
        ));
        let command = Command::ReorderPluginChain(crate::ReorderPluginChain {
            track: track_id,
            instances: vec![ids[0], ids[1], foreign],
        });
        assert!(matches!(
            command.validate(&Project::new(
                project.meta().clone(),
                vec![project.track(track_id).unwrap().clone(), other_track],
                project.mixer().clone(),
                Vec::new(),
            ).unwrap()),
            Err(crate::CommandError::InvalidPluginChainPermutation(id)) if id == track_id
        ));
    }

    #[test]
    fn command_round_trips_and_is_published_in_schema_and_catalog() {
        let (project, track_id, _, original) = fixture();
        let command = reorder(track_id, &original);
        let value = serde_json::to_value(&command).unwrap();
        assert_eq!(value["kind"], "reorder_plugin_chain");
        assert_eq!(serde_json::from_value::<Command>(value).unwrap(), command);
        assert!(crate::COMMAND_KINDS.contains(&CommandKind::ReorderPluginChain));
        let schema = serde_json::to_string(&schemars::schema_for!(Command)).unwrap();
        assert!(schema.contains("reorder_plugin_chain"));
        assert!(command.validate(&project).is_ok());
    }
}
