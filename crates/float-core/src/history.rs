//! v3 §3.4 shared history records and snapshot-based undo state.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{
    ActionId, ActionSource, Command, InstanceId, Project, ProjectRevision, StateBlobRef,
    StructuredDiff,
};

/// v3 §3.4: stable monotonic identifier for one in-memory history entry.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct HistoryEntryId(u64);

impl HistoryEntryId {
    /// Creates an identifier from a CommandBus-owned sequence number.
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Returns the underlying sequence number.
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// v3 §3.4: externally supplied timestamp value.
///
/// Float Core does not read a clock. Callers choose the epoch and unit and must use
/// one convention consistently when persisting or displaying entries.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(transparent)]
pub struct Timestamp(i64);

impl Timestamp {
    /// Wraps an externally obtained timestamp.
    pub const fn new(value: i64) -> Self {
        Self(value)
    }

    /// Returns the caller-defined timestamp value.
    pub const fn get(self) -> i64 {
        self.0
    }
}

/// v3 §3.4: human and AI operations share the same history representation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Actor {
    /// A human-originated UI or control operation.
    User,
    /// An AI-originated operation for one external session.
    #[serde(rename = "ai")]
    AI {
        /// Stable session identifier supplied by the caller.
        session_id: String,
    },
}

type AbsorbedKeys = std::sync::Arc<std::collections::HashSet<(InstanceId, String)>>;

/// v3 §3.4: cheap immutable project snapshot reference.
#[derive(Clone, Debug, PartialEq)]
pub struct SnapshotRef(Project, Option<AbsorbedKeys>);

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PluginStateIdentity {
    plugin_id: crate::PluginId,
    stable_slot_id: String,
    latency_samples: u32,
    media_slots: Vec<Option<crate::MediaId>>,
    params: std::collections::BTreeMap<String, f64>,
    pub(crate) readings: std::collections::BTreeMap<String, f64>,
    pub(crate) derived: std::collections::BTreeSet<String>,
    enabled: bool,
}

impl PluginStateIdentity {
    pub(crate) fn from_effect(effect: &crate::EffectInstance) -> Self {
        Self {
            plugin_id: effect.plugin_id().clone(),
            stable_slot_id: effect.stable_slot_id().to_owned(),
            latency_samples: effect.latency_samples(),
            media_slots: effect.media_slots().to_vec(),
            params: effect.params().clone(),
            readings: Default::default(),
            derived: Default::default(),
            enabled: effect.enabled(),
        }
    }

    fn matches(&self, effect: &crate::EffectInstance) -> bool {
        let authored = |(k, _): &(&String, &f64)| !self.derived.contains(*k);
        let saved = self.params.iter().filter(authored);
        effect.plugin_id() == &self.plugin_id
            && effect.stable_slot_id() == self.stable_slot_id
            && effect.latency_samples() == self.latency_samples
            && effect.media_slots() == self.media_slots
            && effect.params().iter().filter(authored).eq(saved)
            && effect.enabled() == self.enabled
    }
}

impl SnapshotRef {
    /// Captures an already structurally shared project snapshot.
    pub fn new(project: Project) -> Self {
        Self(project, Default::default())
    }

    // A lane Redo can reintroduce a key previously absorbed into this blob.
    // Crossing an unrelated entry must not remove it and replace the live child.
    pub(crate) fn restored(&self, current: &Project) -> Project {
        let mut project = self.0.clone();
        for (id, key) in self.1.as_deref().into_iter().flatten() {
            if let Ok(src) = crate::command::find_effect(current, *id)
                && let Some(&v) = src.params().get(key)
                && let Ok(dst) = crate::command::find_effect_mut(&mut project, *id)
                && src.state_ref() == dst.state_ref()
                && !dst.params().contains_key(key)
            {
                dst.set_param(key.clone(), v);
            }
        }
        project
    }

    /// Returns the immutable captured project.
    pub const fn project(&self) -> &Project {
        &self.0
    }

    fn rebase_plugin_state_ref(
        &mut self,
        instance: InstanceId,
        identity: &PluginStateIdentity,
        old_hash: Option<&str>,
        new_hash: &str,
        clear_parameter_overrides: bool,
    ) {
        let Some(track_index) = self.0.tracks().iter().position(|track| {
            track.chain().iter().any(|effect| {
                effect.id() == instance
                    && identity.matches(effect)
                    && match old_hash {
                        Some(old_hash) => effect
                            .state_ref()
                            .is_some_and(|state_ref| state_ref.hash == old_hash),
                        None => effect.state_ref().is_none(),
                    }
            })
        }) else {
            return;
        };
        let track = &mut self.0.tracks_mut()[track_index];
        for effect in track.chain_mut() {
            let matches_old = match old_hash {
                Some(old_hash) => effect
                    .state_ref()
                    .is_some_and(|state_ref| state_ref.hash == old_hash),
                None => effect.state_ref().is_none(),
            };
            if effect.id() == instance && identity.matches(effect) && matches_old {
                effect.set_state_ref(StateBlobRef {
                    hash: new_hash.to_owned(),
                });
                if clear_parameter_overrides {
                    for key in effect.params().keys() {
                        if !identity.derived.contains(key) && !identity.readings.contains_key(key) {
                            let keys = self.1.get_or_insert_default();
                            std::sync::Arc::make_mut(keys).insert((instance, key.clone()));
                        }
                    }
                    effect.retain_params(&identity.derived);
                }
                for (key, value) in &identity.readings {
                    if !identity.derived.contains(key) {
                        effect.set_param(key.clone(), *value);
                    }
                }
            }
        }
    }
}

/// v3 §3.4: undo representation selected at commit time.
#[derive(Clone, Debug, PartialEq)]
pub enum UndoStrategy {
    /// Cheap exact inverse commands for a future optimization path.
    InverseCommands(Vec<Command>),
    /// Phase 0 default: exact structurally shared before/after snapshots.
    Snapshot {
        /// Project immediately before the commit.
        before: SnapshotRef,
        /// Project immediately after the commit.
        after: SnapshotRef,
    },
}

/// Phase 3.5: summary of the refinement lineage that led to a committed entry.
#[derive(
    Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
pub struct LineageSummary {
    /// Number of refinement iterations performed before adoption.
    pub refine_count: u32,
    /// Ordered routing path (e.g. adjust, extend).
    pub routing_path: Vec<crate::RefineRouting>,
    /// Accumulated count of rejected/abandoned drafts in this sequence.
    pub rejected_abandoned_count: u32,
    /// Reference to the intent this lineage responded to.
    pub intent_ref: Option<crate::CreativeIntentId>,
}

/// Identifies the edits of one agent run that undo and redo as one unit.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct UndoGroup {
    /// Stable run identifier.
    pub id: uuid::Uuid,
    /// Label shown by Undo for the whole group (for example "AI: lower the lead by 2 dB").
    pub label: String,
}

/// v3 §3.4: one committed human or AI editing transaction.
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryEntry {
    id: HistoryEntryId,
    actor: Actor,
    label: String,
    forward_commands: Vec<Command>,
    pub(crate) lane_writes: usize,
    structured_diff: StructuredDiff,
    undo_strategy: UndoStrategy,
    timestamp: Timestamp,
    lineage: Option<LineageSummary>,
    source: ActionSource,
    action_id: ActionId,
    undo_label: String,
    base_revision: ProjectRevision,
    resulting_revision: ProjectRevision,
    undo_group: Option<UndoGroup>,
}

impl HistoryEntry {
    /// Constructs one CommandBus-owned history entry.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        id: HistoryEntryId,
        actor: Actor,
        label: String,
        forward_commands: Vec<Command>,
        structured_diff: StructuredDiff,
        undo_strategy: UndoStrategy,
        timestamp: Timestamp,
        lineage: Option<LineageSummary>,
        source: ActionSource,
        action_id: ActionId,
        undo_label: String,
        base_revision: ProjectRevision,
        resulting_revision: ProjectRevision,
        undo_group: Option<UndoGroup>,
    ) -> Self {
        Self {
            id,
            actor,
            label,
            forward_commands,
            lane_writes: 0,
            structured_diff,
            undo_strategy,
            timestamp,
            lineage,
            source,
            action_id,
            undo_label,
            base_revision,
            resulting_revision,
            undo_group,
        }
    }

    /// Returns the monotonic entry identifier.
    pub const fn id(&self) -> HistoryEntryId {
        self.id
    }

    /// Returns the operation actor.
    pub const fn actor(&self) -> &Actor {
        &self.actor
    }

    /// Returns the user-facing batch label.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Returns the committed forward commands.
    pub fn forward_commands(&self) -> &[Command] {
        &self.forward_commands
    }

    /// Returns the structured explanation and permission diff.
    pub const fn structured_diff(&self) -> &StructuredDiff {
        &self.structured_diff
    }

    /// Returns the selected undo strategy.
    pub const fn undo_strategy(&self) -> &UndoStrategy {
        &self.undo_strategy
    }

    /// Returns the externally supplied timestamp.
    pub const fn timestamp(&self) -> Timestamp {
        self.timestamp
    }

    /// Returns the refinement lineage summary, if present.
    pub const fn lineage(&self) -> Option<&LineageSummary> {
        self.lineage.as_ref()
    }

    /// Returns the concrete entry point that requested this transaction.
    pub const fn source(&self) -> ActionSource {
        self.source
    }

    /// Returns the stable registry or composite action identifier.
    pub const fn action_id(&self) -> &ActionId {
        &self.action_id
    }

    /// Returns the concrete label shown by Undo.
    pub fn undo_label(&self) -> &str {
        &self.undo_label
    }

    /// Returns the revision snapshot that the transaction validated against.
    pub const fn base_revision(&self) -> ProjectRevision {
        self.base_revision
    }

    /// Returns the revision snapshot produced by the transaction.
    pub const fn resulting_revision(&self) -> ProjectRevision {
        self.resulting_revision
    }

    /// Returns the agent-run group whose entries undo and redo together, if any.
    pub const fn undo_group(&self) -> Option<&UndoGroup> {
        self.undo_group.as_ref()
    }

    pub(crate) fn rebase_departure_plugin_state_ref(
        &mut self,
        undo: bool,
        instance: InstanceId,
        identity: &PluginStateIdentity,
        new_hash: &str,
        clear_parameter_overrides: bool,
    ) {
        let UndoStrategy::Snapshot { before, after } = &mut self.undo_strategy else {
            return;
        };
        let outgoing = if undo { after } else { before };
        // The other entry at this cursor may have captured a newer blob or
        // cleared older parameter overrides. Match placement, not either of
        // those mutable values, when updating this particular endpoint.
        let matches = |effect: &crate::EffectInstance| {
            effect.id() == instance
                && effect.plugin_id() == &identity.plugin_id
                && effect.stable_slot_id() == identity.stable_slot_id
        };
        let Some(track) = outgoing
            .0
            .tracks()
            .iter()
            .position(|track| track.chain().iter().any(matches))
        else {
            return;
        };
        let effect = outgoing.0.tracks_mut()[track]
            .chain_mut()
            .iter_mut()
            .find(|effect| matches(effect))
            .expect("outgoing placement was found");
        effect.set_state_ref(StateBlobRef {
            hash: new_hash.to_owned(),
        });
        effect.clear_params();
        for (parameter, value) in &identity.params {
            if !clear_parameter_overrides || identity.readings.contains_key(parameter) {
                effect.set_param(parameter.clone(), *value);
            }
        }
    }

    pub(crate) fn rebase_plugin_state_ref(
        &mut self,
        instance: InstanceId,
        identity: &PluginStateIdentity,
        old_hash: Option<&str>,
        new_hash: &str,
        clear_parameter_overrides: bool,
    ) {
        if let UndoStrategy::Snapshot { before, after } = &mut self.undo_strategy {
            before.rebase_plugin_state_ref(
                instance,
                identity,
                old_hash,
                new_hash,
                clear_parameter_overrides,
            );
            after.rebase_plugin_state_ref(
                instance,
                identity,
                old_hash,
                new_hash,
                clear_parameter_overrides,
            );
        }
    }
}
