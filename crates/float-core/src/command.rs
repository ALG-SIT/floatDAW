//! v3 §3.2-§3.3 Phase 0 command language and structured diffs.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    BeatTick, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipModelError, ClipPlacement, Db,
    DurationValue, Fade, InstanceId, MediaAsset, MediaId, MidiClipContent, Note, Pan, Project,
    ProjectError, TimeBase, TimeModelError, Track, TrackId, TrackKind, set_clip_timebase,
    track_accepts_clip,
};

/// v3 §3.2: command validation, dry-run, and availability failures.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum CommandError {
    /// A typed but unavailable command was submitted.
    #[error("command {kind:?} is not available (planned phase: {planned_phase:?})")]
    NotAvailable {
        /// Rejected command kind.
        kind: CommandKind,
        /// Planned implementation phase, when known.
        planned_phase: Option<u8>,
    },
    /// A command restricted to proposals was submitted for execution.
    #[error("command {kind:?} may only be proposed")]
    ProposeOnly {
        /// Rejected command kind.
        kind: CommandKind,
    },
    /// A referenced track did not exist.
    #[error("track {0:?} was not found")]
    TrackNotFound(TrackId),
    /// A referenced clip did not exist.
    #[error("clip {0:?} was not found")]
    ClipNotFound(ClipId),
    /// A track identifier was already present.
    #[error("track {0:?} already exists")]
    DuplicateTrack(TrackId),
    /// A clip identifier was already present.
    #[error("clip {0:?} already exists")]
    DuplicateClip(ClipId),
    /// A media identifier was already present.
    #[error("media {0:?} already exists")]
    DuplicateMedia(MediaId),
    /// A second master track was requested.
    #[error("a project may contain at most one master track")]
    MasterTrackAlreadyExists,
    /// A clip did not match the destination track.
    #[error("clip content is incompatible with destination track {track:?} ({kind:?})")]
    IncompatibleTrack {
        /// Destination track.
        track: TrackId,
        /// Destination track role.
        kind: TrackKind,
    },
    /// An audio clip referenced media outside the project pool.
    #[error("media {0:?} was not found in the project pool")]
    MediaNotFound(MediaId),
    /// A duration domain did not match the edited extent.
    #[error("duration domain does not match clip extent")]
    DurationDomainMismatch,
    /// A split point was at or beyond an extent boundary.
    #[error("split point must be strictly inside the clip extent")]
    SplitOutOfBounds,
    /// A trim requested a longer extent than the current clip.
    #[error("trim length may not exceed the current clip extent")]
    TrimOutOfBounds,
    /// A fade was longer than the clip extent or used another domain.
    #[error("fade length must use the clip extent domain and fit inside it")]
    FadeOutOfBounds,
    /// An empty batch was submitted.
    #[error("command batch must contain at least one command")]
    EmptyBatch,
    /// A required user-visible or provider-defined label was empty.
    #[error("{field} must not be empty")]
    EmptyLabel {
        /// Name of the rejected label field.
        field: &'static str,
    },
    /// Independent dry-run and diff replay produced different drafts.
    #[error("structured-diff replay did not match the validated draft")]
    DraftMismatch,
    /// A project revision could not be incremented.
    #[error("project revision overflow")]
    RevisionOverflow,
    /// No committed operation was available to undo.
    #[error("there is no operation to undo")]
    NothingToUndo,
    /// No undone operation was available to redo.
    #[error("there is no operation to redo")]
    NothingToRedo,
    /// A proposal was based on another project revision.
    #[error("draft base revision {base} does not match current revision {current}")]
    StaleDraft {
        /// Revision captured by the draft.
        base: u64,
        /// Current CommandBus revision.
        current: u64,
    },
    /// Policy forbids all modifications.
    #[error("permission level is read-only")]
    ReadOnly,
    /// Policy forbids direct execution.
    #[error("policy allows proposals but not direct execution")]
    ExecuteNotAllowed,
    /// Policy forbids a destructive command or result.
    #[error("destructive operation is not allowed")]
    DestructiveNotAllowed,
    /// A command or resulting diff requires confirmation.
    #[error("confirmation is required for {kind:?}")]
    ConfirmationRequired {
        /// Command kind that triggered confirmation, if command-based.
        kind: Option<CommandKind>,
    },
    /// The command count exceeded the policy budget.
    #[error("batch size {actual} exceeds maximum {maximum}")]
    BatchTooLarge {
        /// Submitted command count.
        actual: usize,
        /// Policy limit.
        maximum: usize,
    },
    /// The resulting diff affected more entities than the policy budget.
    #[error("diff impact {actual} exceeds maximum {maximum}")]
    DiffTooLarge {
        /// Computed result impact.
        actual: usize,
        /// Policy limit.
        maximum: usize,
    },
    /// A nested project invariant failed.
    #[error(transparent)]
    Project(#[from] ProjectError),
    /// A nested clip invariant failed.
    #[error(transparent)]
    Clip(#[from] ClipModelError),
    /// A nested time operation failed.
    #[error(transparent)]
    Time(#[from] TimeModelError),
}

/// v2 §3.2 / v3 §3.3: stable command vocabulary used by policy and capability queries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CommandKind {
    /// Register one imported media asset in the project pool.
    AddMediaAsset,
    /// Add an empty track.
    AddTrack,
    /// Delete a track and all of its clips.
    DeleteTrack,
    /// Change one typed track parameter.
    SetTrackParam,
    /// Add a clip from explicit placement, extent, and content.
    AddClip,
    /// Move a clip and optionally change its track.
    MoveClip,
    /// Split a clip into two clips.
    SplitClip,
    /// Trim a clip from one edge.
    TrimClip,
    /// Change one edge fade.
    SetFade,
    /// Change clip gain.
    SetClipGain,
    /// Convert clip placement timebase.
    SetClipTimebase,
    /// Delete one clip.
    DeleteClip,
    /// Change project tempo.
    SetTempo,
    /// Add MIDI notes.
    AddNotes,
    /// Insert an effect.
    InsertEffect,
    /// Change an effect parameter.
    SetEffectParam,
    /// Enable or disable an effect.
    SetEffectEnabled,
    /// Load effect state.
    LoadPluginPreset,
    /// Replace an effect chain.
    ReplacePluginChain,
    /// Add one automation point.
    AddAutomationPoint,
    /// Replace one automation curve.
    SetAutomationCurve,
    /// Clear automation.
    ClearAutomation,
}

/// v3 §3.3: complete command-kind catalog for capability enumeration.
pub const COMMAND_KINDS: &[CommandKind] = &[
    CommandKind::AddMediaAsset,
    CommandKind::AddTrack,
    CommandKind::DeleteTrack,
    CommandKind::SetTrackParam,
    CommandKind::AddClip,
    CommandKind::MoveClip,
    CommandKind::SplitClip,
    CommandKind::TrimClip,
    CommandKind::SetFade,
    CommandKind::SetClipGain,
    CommandKind::SetClipTimebase,
    CommandKind::DeleteClip,
    CommandKind::SetTempo,
    CommandKind::AddNotes,
    CommandKind::InsertEffect,
    CommandKind::SetEffectParam,
    CommandKind::SetEffectEnabled,
    CommandKind::LoadPluginPreset,
    CommandKind::ReplacePluginChain,
    CommandKind::AddAutomationPoint,
    CommandKind::SetAutomationCurve,
    CommandKind::ClearAutomation,
];

/// v3 §3.3: whether a command may be exposed or applied.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CommandAvailability {
    /// Fully implemented and executable subject to policy.
    Available,
    /// Implemented for draft generation but not direct execution.
    ProposeOnly,
    /// Typed but intentionally unavailable until a future phase.
    Planned {
        /// Design phase that is expected to implement the command.
        phase: u8,
    },
    /// Explicitly disabled independently of implementation phase.
    Disabled {
        /// Human-readable operational reason.
        reason: String,
    },
}

/// v3 §3.3 / §11: coarse command permission class.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PermissionClass {
    /// Non-destructive edit under normal Phase 0 semantics.
    Safe,
    /// Deletion or replacement that requires elevated policy.
    Destructive,
}

/// v3 §3.3: one queryable command capability.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CommandCapability {
    kind: CommandKind,
    availability: CommandAvailability,
    permission_class: PermissionClass,
}

impl CommandCapability {
    /// Returns the command kind.
    pub const fn kind(&self) -> CommandKind {
        self.kind
    }

    /// Returns current implementation availability.
    pub const fn availability(&self) -> &CommandAvailability {
        &self.availability
    }

    /// Returns the coarse policy class.
    pub const fn permission_class(&self) -> PermissionClass {
        self.permission_class
    }
}

/// v3 §3.3: returns the Phase 0 capability for one command kind.
pub fn command_capability(kind: CommandKind) -> CommandCapability {
    let availability = match kind {
        CommandKind::SetTempo => CommandAvailability::Planned { phase: 1 },
        CommandKind::AddNotes => CommandAvailability::Planned { phase: 4 },
        CommandKind::InsertEffect
        | CommandKind::SetEffectParam
        | CommandKind::SetEffectEnabled
        | CommandKind::LoadPluginPreset
        | CommandKind::ReplacePluginChain
        | CommandKind::AddAutomationPoint
        | CommandKind::SetAutomationCurve
        | CommandKind::ClearAutomation => CommandAvailability::Planned { phase: 3 },
        _ => CommandAvailability::Available,
    };
    let permission_class = match kind {
        CommandKind::DeleteTrack
        | CommandKind::DeleteClip
        | CommandKind::ReplacePluginChain
        | CommandKind::ClearAutomation => PermissionClass::Destructive,
        _ => PermissionClass::Safe,
    };
    CommandCapability {
        kind,
        availability,
        permission_class,
    }
}

/// v3 §3.2: typed track parameter update.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum TrackParam {
    /// Track gain.
    Volume(Db),
    /// Normalized stereo pan.
    Pan(Pan),
    /// Mute state.
    Mute(bool),
    /// Solo state.
    Solo(bool),
}

/// v2 §3.2: clip or fade edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Edge {
    /// Timeline start.
    Start,
    /// Timeline end.
    End,
}

/// v3 §3.2: add an empty deterministic track.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AddTrack {
    /// Caller-allocated stable track identifier.
    pub id: TrackId,
    /// Track role.
    pub kind: TrackKind,
    /// Untrusted user-visible name.
    pub name: String,
}

/// v3 §10: register one Service-resolved media record without performing I/O in Core.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AddMediaAsset {
    /// Complete imported asset with project-relative references.
    pub asset: MediaAsset,
}

/// v2 §3.2: destructive track deletion.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeleteTrack {
    /// Track to delete.
    pub track: TrackId,
}

/// v2 §3.2: typed replacement of one track parameter.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetTrackParam {
    /// Track to edit.
    pub track: TrackId,
    /// New typed parameter value.
    pub value: TrackParam,
}

/// v3.3 §1 / Phase 0 import placement: add one explicit clip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AddClip {
    /// Destination track.
    pub track: TrackId,
    /// Caller-allocated stable clip identifier.
    pub clip: ClipId,
    /// Explicit musical or absolute timeline start.
    pub placement: ClipPlacement,
    /// Explicit timeline duration.
    pub extent: ClipExtent,
    /// Explicit audio or MIDI source content.
    pub content: ClipContent,
}

/// v2 §3.2 adapted to v3.3 placement typing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MoveClip {
    /// Clip to move.
    pub clip: ClipId,
    /// New type-safe placement.
    pub to: ClipPlacement,
    /// Optional destination track; `None` keeps the current track.
    pub track: Option<TrackId>,
}

/// v2 §3.2 adapted to a v3.3 relative duration split point.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SplitClip {
    /// Clip to split.
    pub clip: ClipId,
    /// Caller-allocated identifier for the right-hand clip.
    pub right_clip: ClipId,
    /// Relative split offset in the extent's duration domain.
    pub at: DurationValue,
}

/// v2 §3.2 adapted to an explicit v3.3 target extent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TrimClip {
    /// Clip to trim.
    pub clip: ClipId,
    /// Edge from which material is removed.
    pub edge: Edge,
    /// Resulting extent length in the current extent domain.
    pub new_length: DurationValue,
}

/// v2 §3.2 adapted to v3.3 duration typing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetFade {
    /// Clip to edit.
    pub clip: ClipId,
    /// Fade edge.
    pub edge: Edge,
    /// New optional fade; `None` clears the edge fade.
    pub fade: Option<Fade>,
}

/// v3.3 §1.2: change clip gain.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetClipGain {
    /// Clip to edit.
    pub clip: ClipId,
    /// New finite gain.
    pub gain: Db,
}

/// v3.3 §2: change placement representation and report quantization.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetClipTimebase {
    /// Clip to convert.
    pub clip: ClipId,
    /// Target placement timebase.
    pub timebase: TimeBase,
}

/// v2 §3.2: destructive clip deletion.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeleteClip {
    /// Clip to delete.
    pub clip: ClipId,
}

/// v2 §3.2: planned tempo edit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetTempo {
    /// New constant tempo.
    pub bpm: f64,
    /// Optional musical anchor.
    pub at: Option<BeatTick>,
}

/// v2 §3.2: planned MIDI note insertion.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AddNotes {
    /// MIDI clip to edit.
    pub clip: ClipId,
    /// Notes to add.
    pub notes: Vec<Note>,
}

/// v2 §3.2: planned effect insertion.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct InsertEffect {
    /// Destination track.
    pub track: TrackId,
    /// Stable instance identifier.
    pub instance: InstanceId,
    /// Provider-defined plugin identifier.
    pub plugin_id: String,
    /// Insertion index.
    pub at: usize,
}

/// v2 §3.2: planned effect parameter edit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetEffectParam {
    /// Effect instance.
    pub instance: InstanceId,
    /// Provider-defined parameter identifier.
    pub param_id: String,
    /// New normalized value.
    pub value: f64,
}

/// v2 §3.2: planned effect bypass edit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetEffectEnabled {
    /// Effect instance.
    pub instance: InstanceId,
    /// New enabled state.
    pub enabled: bool,
}

/// v2 §3.2: planned preset load.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LoadPluginPreset {
    /// Effect instance.
    pub instance: InstanceId,
    /// Provider-defined preset reference.
    pub preset_ref: String,
}

/// v2 §3.2: planned destructive chain replacement.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReplacePluginChain {
    /// Track whose chain would be replaced.
    pub track: TrackId,
    /// Provider-defined plugin identifiers in new order.
    pub plugin_ids: Vec<String>,
}

/// v2 §3.2: planned automation point insertion.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AddAutomationPoint {
    /// Stable provider-defined target reference.
    pub target: String,
    /// Explicit timeline placement.
    pub at: ClipPlacement,
    /// Parameter value.
    pub value: f64,
}

/// v2 §3.2: planned automation curve replacement.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetAutomationCurve {
    /// Stable provider-defined target reference.
    pub target: String,
    /// Opaque Phase 0 point count placeholder.
    pub point_count: usize,
}

/// v2 §3.2: planned destructive automation clear.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ClearAutomation {
    /// Stable provider-defined target reference.
    pub target: String,
    /// Optional explicit range duration.
    pub range: Option<DurationValue>,
}

/// v3 §3.2: the shared human/AI editing language.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub enum Command {
    /// Register an imported media asset.
    AddMediaAsset(AddMediaAsset),
    /// Add an empty track.
    AddTrack(AddTrack),
    /// Delete a track.
    DeleteTrack(DeleteTrack),
    /// Set one track parameter.
    SetTrackParam(SetTrackParam),
    /// Add a clip.
    AddClip(AddClip),
    /// Move a clip.
    MoveClip(MoveClip),
    /// Split a clip.
    SplitClip(SplitClip),
    /// Trim a clip.
    TrimClip(TrimClip),
    /// Set or clear a fade.
    SetFade(SetFade),
    /// Set clip gain.
    SetClipGain(SetClipGain),
    /// Change clip placement timebase.
    SetClipTimebase(SetClipTimebase),
    /// Delete a clip.
    DeleteClip(DeleteClip),
    /// Planned tempo edit.
    SetTempo(SetTempo),
    /// Planned MIDI note edit.
    AddNotes(AddNotes),
    /// Planned effect insertion.
    InsertEffect(InsertEffect),
    /// Planned effect parameter edit.
    SetEffectParam(SetEffectParam),
    /// Planned effect enable edit.
    SetEffectEnabled(SetEffectEnabled),
    /// Planned preset load.
    LoadPluginPreset(LoadPluginPreset),
    /// Planned chain replacement.
    ReplacePluginChain(ReplacePluginChain),
    /// Planned automation point edit.
    AddAutomationPoint(AddAutomationPoint),
    /// Planned automation curve replacement.
    SetAutomationCurve(SetAutomationCurve),
    /// Planned automation clear.
    ClearAutomation(ClearAutomation),
}

#[allow(dead_code)]
#[derive(JsonSchema)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
enum PublishedCommandSchema {
    AddMediaAsset(AddMediaAsset),
    AddTrack(AddTrack),
    DeleteTrack(DeleteTrack),
    SetTrackParam(SetTrackParam),
    AddClip(AddClip),
    MoveClip(MoveClip),
    SplitClip(SplitClip),
    TrimClip(TrimClip),
    SetFade(SetFade),
    SetClipGain(SetClipGain),
    SetClipTimebase(SetClipTimebase),
    DeleteClip(DeleteClip),
}

impl JsonSchema for Command {
    fn schema_name() -> Cow<'static, str> {
        "Command".into()
    }

    fn schema_id() -> Cow<'static, str> {
        concat!(module_path!(), "::Command").into()
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        PublishedCommandSchema::json_schema(generator)
    }
}

/// v3 §4: one transactional, explanatory, and undoable command unit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Batch {
    /// User-visible history and proposal label.
    pub label: String,
    /// Commands committed all-or-nothing.
    pub commands: Vec<Command>,
}

impl Batch {
    /// Creates a labeled command batch.
    pub fn new(label: impl Into<String>, commands: Vec<Command>) -> Self {
        Self {
            label: label.into(),
            commands,
        }
    }
}

/// v3 §4 name used by the transactional pipeline.
pub type CommandBatch = Batch;

/// v3 §3.2: structured diff target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", content = "id", rename_all = "snake_case")]
pub enum DiffTarget {
    /// Whole-project metadata or policy-visible state.
    Project,
    /// One media-pool asset.
    Media(MediaId),
    /// One track.
    Track(TrackId),
    /// One clip.
    Clip(ClipId),
}

/// v3 §3.2: structured edit operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DiffOperation {
    /// Entity creation.
    Add,
    /// Entity deletion.
    Delete,
    /// Parameter replacement.
    Set,
    /// Timeline or track movement.
    Move,
    /// One clip split into two.
    Split,
    /// Extent reduction.
    Trim,
    /// Placement timebase conversion.
    SetTimebase,
}

/// v3 §3.2: immutable clip plus owning track for before/after values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ClipState {
    /// Owning track.
    pub track: TrackId,
    /// Full clip value.
    pub clip: Clip,
}

/// v3 §3.2: typed before/after payload.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum DiffValue {
    /// Full media-pool record.
    MediaAsset(MediaAsset),
    /// Full track state.
    Track(Track),
    /// One typed track parameter.
    TrackParam(TrackParam),
    /// Full clip state with owner.
    Clip(ClipState),
    /// Multiple clip states, used by split.
    Clips(Vec<ClipState>),
    /// Optional edge fade.
    Fade(Option<Fade>),
    /// Clip gain.
    Gain(Db),
    /// Clip placement.
    Placement(ClipPlacement),
}

/// v3 §3.2 / v3.3 §2: one structured target operation and before/after pair.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DiffChange {
    /// Changed target.
    pub target: DiffTarget,
    /// Semantic operation.
    pub operation: DiffOperation,
    /// Value before the command, when applicable.
    pub before: Option<DiffValue>,
    /// Value after the command, when applicable.
    pub after: Option<DiffValue>,
    /// v3.3 §2 signed residual for timebase conversion.
    pub quantize_error_samples: Option<i64>,
}

/// v3 §4: policy-visible size and destructive effect summary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiffImpact {
    affected_entities: usize,
    destructive_effects: usize,
}

impl DiffImpact {
    /// Returns the number of entities materially affected by the result.
    pub const fn affected_entities(self) -> usize {
        self.affected_entities
    }

    /// Returns result-level destructive effects, including zero-length trims.
    pub const fn destructive_effects(self) -> usize {
        self.destructive_effects
    }
}

/// v3 §3.2 / §4: machine-readable explanation and permission input.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct StructuredDiff {
    changes: Vec<DiffChange>,
    impact: DiffImpact,
}

impl StructuredDiff {
    /// Returns an empty diff for an invalid or unavailable pre-validation query.
    pub const fn empty() -> Self {
        Self {
            changes: Vec::new(),
            impact: DiffImpact {
                affected_entities: 0,
                destructive_effects: 0,
            },
        }
    }

    /// Returns ordered command-level changes.
    pub fn changes(&self) -> &[DiffChange] {
        &self.changes
    }

    /// Returns the policy-visible result impact.
    pub const fn impact(&self) -> DiffImpact {
        self.impact
    }

    pub(crate) fn append(&mut self, mut other: Self) {
        self.changes.append(&mut other.changes);
        self.impact.affected_entities = self
            .impact
            .affected_entities
            .saturating_add(other.impact.affected_entities);
        self.impact.destructive_effects = self
            .impact
            .destructive_effects
            .saturating_add(other.impact.destructive_effects);
    }

    pub(crate) fn reversed(&self) -> Self {
        let mut reversed = self.clone();
        reversed.changes.reverse();
        for change in &mut reversed.changes {
            std::mem::swap(&mut change.before, &mut change.after);
            change.operation = match change.operation {
                DiffOperation::Add => DiffOperation::Delete,
                DiffOperation::Delete => DiffOperation::Add,
                operation => operation,
            };
            if let Some(error) = &mut change.quantize_error_samples {
                *error = -*error;
            }
        }
        reversed
    }
}

/// v3 §3.2: required command metadata operations.
pub trait CommandImpl {
    /// Validates this command against one immutable project snapshot.
    fn validate(&self, project: &Project) -> Result<(), CommandError>;
    /// Returns the stable policy kind.
    fn kind(&self) -> CommandKind;
    /// Describes a validated command as a structured before/after diff.
    fn describe(&self, project: &Project) -> StructuredDiff;
}

impl CommandImpl for Command {
    fn validate(&self, project: &Project) -> Result<(), CommandError> {
        validate_command(self, project)
    }

    fn kind(&self) -> CommandKind {
        command_kind(self)
    }

    fn describe(&self, project: &Project) -> StructuredDiff {
        describe_command(self, project)
    }
}

macro_rules! impl_command {
    ($type:ty, $variant:ident, $kind:ident) => {
        impl CommandImpl for $type {
            fn validate(&self, project: &Project) -> Result<(), CommandError> {
                validate_command(&Command::$variant(self.clone()), project)
            }

            fn kind(&self) -> CommandKind {
                CommandKind::$kind
            }

            fn describe(&self, project: &Project) -> StructuredDiff {
                describe_command(&Command::$variant(self.clone()), project)
            }
        }
    };
}

impl_command!(AddTrack, AddTrack, AddTrack);
impl_command!(AddMediaAsset, AddMediaAsset, AddMediaAsset);
impl_command!(DeleteTrack, DeleteTrack, DeleteTrack);
impl_command!(SetTrackParam, SetTrackParam, SetTrackParam);
impl_command!(AddClip, AddClip, AddClip);
impl_command!(MoveClip, MoveClip, MoveClip);
impl_command!(SplitClip, SplitClip, SplitClip);
impl_command!(TrimClip, TrimClip, TrimClip);
impl_command!(SetFade, SetFade, SetFade);
impl_command!(SetClipGain, SetClipGain, SetClipGain);
impl_command!(SetClipTimebase, SetClipTimebase, SetClipTimebase);
impl_command!(DeleteClip, DeleteClip, DeleteClip);
impl_command!(SetTempo, SetTempo, SetTempo);
impl_command!(AddNotes, AddNotes, AddNotes);
impl_command!(InsertEffect, InsertEffect, InsertEffect);
impl_command!(SetEffectParam, SetEffectParam, SetEffectParam);
impl_command!(SetEffectEnabled, SetEffectEnabled, SetEffectEnabled);
impl_command!(LoadPluginPreset, LoadPluginPreset, LoadPluginPreset);
impl_command!(ReplacePluginChain, ReplacePluginChain, ReplacePluginChain);
impl_command!(AddAutomationPoint, AddAutomationPoint, AddAutomationPoint);
impl_command!(SetAutomationCurve, SetAutomationCurve, SetAutomationCurve);
impl_command!(ClearAutomation, ClearAutomation, ClearAutomation);

pub(crate) fn ensure_available(command: &Command, proposing: bool) -> Result<(), CommandError> {
    let capability = command_capability(command.kind());
    match capability.availability {
        CommandAvailability::Available => Ok(()),
        CommandAvailability::ProposeOnly if proposing => Ok(()),
        CommandAvailability::ProposeOnly => Err(CommandError::ProposeOnly {
            kind: command.kind(),
        }),
        CommandAvailability::Planned { phase } => Err(CommandError::NotAvailable {
            kind: command.kind(),
            planned_phase: Some(phase),
        }),
        CommandAvailability::Disabled { .. } => Err(CommandError::NotAvailable {
            kind: command.kind(),
            planned_phase: None,
        }),
    }
}

pub(crate) fn validate_batch_structure(batch: &Batch) -> Result<(), CommandError> {
    if batch.commands.is_empty() {
        return Err(CommandError::EmptyBatch);
    }
    require_non_empty("batch label", &batch.label)?;
    for command in &batch.commands {
        validate_command_structure(command)?;
    }
    Ok(())
}

pub(crate) fn apply_command(command: &Command, project: &mut Project) -> Result<(), CommandError> {
    validate_command(command, project)?;
    match command {
        Command::AddMediaAsset(command) => {
            project.pool_mut().push(command.asset.clone());
        }
        Command::AddTrack(command) => {
            project
                .tracks_mut()
                .push(Track::new(command.id, command.kind, command.name.clone()));
            if command.kind == TrackKind::Master {
                project.mixer_mut().set_master_track(Some(command.id));
            }
        }
        Command::DeleteTrack(command) => {
            let index = project
                .tracks()
                .iter()
                .position(|track| track.id() == command.track)
                .ok_or(CommandError::TrackNotFound(command.track))?;
            project.tracks_mut().remove(index);
            if project.mixer().master_track() == Some(command.track) {
                project.mixer_mut().set_master_track(None);
            }
        }
        Command::SetTrackParam(command) => {
            let track = project
                .track_mut(command.track)
                .ok_or(CommandError::TrackNotFound(command.track))?;
            match command.value {
                TrackParam::Volume(value) => track.set_volume(value),
                TrackParam::Pan(value) => track.set_pan(value),
                TrackParam::Mute(value) => track.set_mute(value),
                TrackParam::Solo(value) => track.set_solo(value),
            }
        }
        Command::AddClip(command) => {
            let clip = Clip::new(
                command.clip,
                command.placement,
                command.extent,
                command.content.clone(),
                ClipFades::default(),
                Db::UNITY,
            )?;
            project
                .track_mut(command.track)
                .ok_or(CommandError::TrackNotFound(command.track))?
                .clips_mut()
                .push(clip);
        }
        Command::MoveClip(command) => apply_move_clip(command, project)?,
        Command::SplitClip(command) => apply_split_clip(command, project)?,
        Command::TrimClip(command) => apply_trim_clip(command, project)?,
        Command::SetFade(command) => {
            let (_, clip) = project
                .clip_mut(command.clip)
                .ok_or(CommandError::ClipNotFound(command.clip))?;
            match command.edge {
                Edge::Start => clip.fades.fade_in = command.fade,
                Edge::End => clip.fades.fade_out = command.fade,
            }
        }
        Command::SetClipGain(command) => {
            let (_, clip) = project
                .clip_mut(command.clip)
                .ok_or(CommandError::ClipNotFound(command.clip))?;
            clip.gain = command.gain;
        }
        Command::SetClipTimebase(command) => {
            let tempo_map = project.meta().tempo_map().clone();
            let (_, clip) = project
                .clip_mut(command.clip)
                .ok_or(CommandError::ClipNotFound(command.clip))?;
            set_clip_timebase(clip, command.timebase, &tempo_map);
        }
        Command::DeleteClip(command) => {
            let (track_id, _) = project
                .clip(command.clip)
                .ok_or(CommandError::ClipNotFound(command.clip))?;
            let track = project
                .track_mut(track_id)
                .ok_or(CommandError::TrackNotFound(track_id))?;
            let index = track
                .clips()
                .iter()
                .position(|clip| clip.id == command.clip)
                .ok_or(CommandError::ClipNotFound(command.clip))?;
            track.clips_mut().remove(index);
        }
        _ => {
            let capability = command_capability(command.kind());
            let phase = match capability.availability {
                CommandAvailability::Planned { phase } => Some(phase),
                _ => None,
            };
            return Err(CommandError::NotAvailable {
                kind: command.kind(),
                planned_phase: phase,
            });
        }
    }
    project.validate()?;
    Ok(())
}

fn validate_command_structure(command: &Command) -> Result<(), CommandError> {
    match command {
        Command::AddMediaAsset(command) => {
            require_non_empty("media proxy reference", command.asset.proxy_ref())?;
            require_non_empty("media hash", command.asset.hash())?;
        }
        Command::AddTrack(command) => {
            require_non_empty("track name", &command.name)?;
        }
        Command::SetTrackParam(command) => {
            validate_track_param(command.value)?;
        }
        Command::AddClip(command) => {
            command.extent.validate()?;
            command.content.validate()?;
            Clip::new(
                command.clip,
                command.placement,
                command.extent,
                command.content.clone(),
                ClipFades::default(),
                Db::UNITY,
            )?;
        }
        Command::SplitClip(command) => {
            command.at.validate()?;
        }
        Command::TrimClip(command) => {
            command.new_length.validate()?;
        }
        Command::SetFade(command) => {
            if let Some(fade) = command.fade {
                fade.validate()?;
            }
        }
        Command::SetClipGain(command) => {
            Db::new(command.gain.get())?;
        }
        Command::SetTempo(command) => {
            if !command.bpm.is_finite() || command.bpm <= 0.0 {
                return Err(TimeModelError::InvalidTempo(command.bpm).into());
            }
            if let Some(at) = command.at {
                at.validate()?;
            }
        }
        Command::InsertEffect(command) => {
            require_non_empty("plugin id", &command.plugin_id)?;
        }
        Command::SetEffectParam(command) => {
            require_non_empty("parameter id", &command.param_id)?;
            if !command.value.is_finite() {
                return Err(ClipModelError::NonFiniteValue {
                    field: "effect parameter",
                    value: command.value,
                }
                .into());
            }
        }
        Command::LoadPluginPreset(command) => {
            require_non_empty("preset reference", &command.preset_ref)?;
        }
        Command::ReplacePluginChain(command) => {
            for plugin_id in &command.plugin_ids {
                require_non_empty("plugin id", plugin_id)?;
            }
        }
        Command::AddAutomationPoint(command) => {
            require_non_empty("automation target", &command.target)?;
            if !command.value.is_finite() {
                return Err(ClipModelError::NonFiniteValue {
                    field: "automation value",
                    value: command.value,
                }
                .into());
            }
        }
        Command::SetAutomationCurve(command) => {
            require_non_empty("automation target", &command.target)?;
        }
        Command::ClearAutomation(command) => {
            require_non_empty("automation target", &command.target)?;
            if let Some(range) = command.range {
                range.validate()?;
            }
        }
        Command::DeleteTrack(_)
        | Command::MoveClip(_)
        | Command::SetClipTimebase(_)
        | Command::DeleteClip(_)
        | Command::AddNotes(_)
        | Command::SetEffectEnabled(_) => {}
    }
    Ok(())
}

fn validate_command(command: &Command, project: &Project) -> Result<(), CommandError> {
    match command {
        Command::AddMediaAsset(command) => {
            if project.media_asset(command.asset.id()).is_some() {
                return Err(CommandError::DuplicateMedia(command.asset.id()));
            }
        }
        Command::AddTrack(command) => {
            if project.track(command.id).is_some() {
                return Err(CommandError::DuplicateTrack(command.id));
            }
            if command.kind == TrackKind::Master
                && project
                    .tracks()
                    .iter()
                    .any(|track| track.kind() == TrackKind::Master)
            {
                return Err(CommandError::MasterTrackAlreadyExists);
            }
        }
        Command::DeleteTrack(command) => {
            require_track(project, command.track)?;
        }
        Command::SetTrackParam(command) => {
            require_track(project, command.track)?;
            validate_track_param(command.value)?;
        }
        Command::AddClip(command) => {
            if project.clip(command.clip).is_some() {
                return Err(CommandError::DuplicateClip(command.clip));
            }
            let track = require_track(project, command.track)?;
            if !track_accepts_clip(track.kind(), &command.content) {
                return Err(CommandError::IncompatibleTrack {
                    track: command.track,
                    kind: track.kind(),
                });
            }
            if let ClipContent::Audio(audio) = &command.content {
                require_media(project, audio.media_id)?;
            }
            Clip::new(
                command.clip,
                command.placement,
                command.extent,
                command.content.clone(),
                ClipFades::default(),
                Db::UNITY,
            )?;
        }
        Command::MoveClip(command) => {
            let (current_track, clip) = require_clip(project, command.clip)?;
            let target = command.track.unwrap_or(current_track);
            let track = require_track(project, target)?;
            if !track_accepts_clip(track.kind(), &clip.content) {
                return Err(CommandError::IncompatibleTrack {
                    track: target,
                    kind: track.kind(),
                });
            }
        }
        Command::SplitClip(command) => {
            if project.clip(command.right_clip).is_some() {
                return Err(CommandError::DuplicateClip(command.right_clip));
            }
            let (_, clip) = require_clip(project, command.clip)?;
            validate_split(clip.extent, command.at)?;
        }
        Command::TrimClip(command) => {
            let (_, clip) = require_clip(project, command.clip)?;
            validate_trim(clip.extent, command.new_length)?;
        }
        Command::SetFade(command) => {
            let (_, clip) = require_clip(project, command.clip)?;
            if let Some(fade) = command.fade {
                fade.validate()?;
                if !duration_fits_extent(clip.extent, fade.len) {
                    return Err(CommandError::FadeOutOfBounds);
                }
            }
        }
        Command::SetClipGain(command) => {
            require_clip(project, command.clip)?;
            Db::new(command.gain.get())?;
        }
        Command::SetClipTimebase(command) => {
            require_clip(project, command.clip)?;
        }
        Command::DeleteClip(command) => {
            require_clip(project, command.clip)?;
        }
        _ => {}
    }
    Ok(())
}

fn command_kind(command: &Command) -> CommandKind {
    match command {
        Command::AddMediaAsset(_) => CommandKind::AddMediaAsset,
        Command::AddTrack(_) => CommandKind::AddTrack,
        Command::DeleteTrack(_) => CommandKind::DeleteTrack,
        Command::SetTrackParam(_) => CommandKind::SetTrackParam,
        Command::AddClip(_) => CommandKind::AddClip,
        Command::MoveClip(_) => CommandKind::MoveClip,
        Command::SplitClip(_) => CommandKind::SplitClip,
        Command::TrimClip(_) => CommandKind::TrimClip,
        Command::SetFade(_) => CommandKind::SetFade,
        Command::SetClipGain(_) => CommandKind::SetClipGain,
        Command::SetClipTimebase(_) => CommandKind::SetClipTimebase,
        Command::DeleteClip(_) => CommandKind::DeleteClip,
        Command::SetTempo(_) => CommandKind::SetTempo,
        Command::AddNotes(_) => CommandKind::AddNotes,
        Command::InsertEffect(_) => CommandKind::InsertEffect,
        Command::SetEffectParam(_) => CommandKind::SetEffectParam,
        Command::SetEffectEnabled(_) => CommandKind::SetEffectEnabled,
        Command::LoadPluginPreset(_) => CommandKind::LoadPluginPreset,
        Command::ReplacePluginChain(_) => CommandKind::ReplacePluginChain,
        Command::AddAutomationPoint(_) => CommandKind::AddAutomationPoint,
        Command::SetAutomationCurve(_) => CommandKind::SetAutomationCurve,
        Command::ClearAutomation(_) => CommandKind::ClearAutomation,
    }
}

fn describe_command(command: &Command, project: &Project) -> StructuredDiff {
    let mut after = project.clone();
    if apply_command(command, &mut after).is_err() {
        return StructuredDiff::empty();
    }

    let change = match command {
        Command::AddMediaAsset(command) => DiffChange {
            target: DiffTarget::Media(command.asset.id()),
            operation: DiffOperation::Add,
            before: None,
            after: after
                .media_asset(command.asset.id())
                .cloned()
                .map(DiffValue::MediaAsset),
            quantize_error_samples: None,
        },
        Command::AddTrack(command) => DiffChange {
            target: DiffTarget::Track(command.id),
            operation: DiffOperation::Add,
            before: None,
            after: after.track(command.id).cloned().map(DiffValue::Track),
            quantize_error_samples: None,
        },
        Command::DeleteTrack(command) => DiffChange {
            target: DiffTarget::Track(command.track),
            operation: DiffOperation::Delete,
            before: project.track(command.track).cloned().map(DiffValue::Track),
            after: None,
            quantize_error_samples: None,
        },
        Command::SetTrackParam(command) => DiffChange {
            target: DiffTarget::Track(command.track),
            operation: DiffOperation::Set,
            before: project
                .track(command.track)
                .map(|track| DiffValue::TrackParam(read_track_param(track, command.value))),
            after: after
                .track(command.track)
                .map(|track| DiffValue::TrackParam(read_track_param(track, command.value))),
            quantize_error_samples: None,
        },
        Command::AddClip(command) => DiffChange {
            target: DiffTarget::Clip(command.clip),
            operation: DiffOperation::Add,
            before: None,
            after: clip_state(&after, command.clip).map(DiffValue::Clip),
            quantize_error_samples: None,
        },
        Command::MoveClip(command) => DiffChange {
            target: DiffTarget::Clip(command.clip),
            operation: DiffOperation::Move,
            before: clip_state(project, command.clip).map(DiffValue::Clip),
            after: clip_state(&after, command.clip).map(DiffValue::Clip),
            quantize_error_samples: None,
        },
        Command::SplitClip(command) => DiffChange {
            target: DiffTarget::Clip(command.clip),
            operation: DiffOperation::Split,
            before: clip_state(project, command.clip).map(DiffValue::Clip),
            after: Some(DiffValue::Clips(
                [command.clip, command.right_clip]
                    .into_iter()
                    .filter_map(|id| clip_state(&after, id))
                    .collect(),
            )),
            quantize_error_samples: None,
        },
        Command::TrimClip(command) => DiffChange {
            target: DiffTarget::Clip(command.clip),
            operation: DiffOperation::Trim,
            before: clip_state(project, command.clip).map(DiffValue::Clip),
            after: clip_state(&after, command.clip).map(DiffValue::Clip),
            quantize_error_samples: None,
        },
        Command::SetFade(command) => {
            let before = project
                .clip(command.clip)
                .map(|(_, clip)| fade_at(clip, command.edge));
            let after_fade = after
                .clip(command.clip)
                .map(|(_, clip)| fade_at(clip, command.edge));
            DiffChange {
                target: DiffTarget::Clip(command.clip),
                operation: DiffOperation::Set,
                before: before.map(DiffValue::Fade),
                after: after_fade.map(DiffValue::Fade),
                quantize_error_samples: None,
            }
        }
        Command::SetClipGain(command) => DiffChange {
            target: DiffTarget::Clip(command.clip),
            operation: DiffOperation::Set,
            before: project
                .clip(command.clip)
                .map(|(_, clip)| DiffValue::Gain(clip.gain)),
            after: after
                .clip(command.clip)
                .map(|(_, clip)| DiffValue::Gain(clip.gain)),
            quantize_error_samples: None,
        },
        Command::SetClipTimebase(command) => {
            let old_placement = project.clip(command.clip).map(|(_, clip)| clip.placement);
            let new_placement = after.clip(command.clip).map(|(_, clip)| clip.placement);
            let error = old_placement.zip(new_placement).map(|(old, new)| {
                old.resolve_to_sample(project.meta().tempo_map()).get()
                    - new.resolve_to_sample(project.meta().tempo_map()).get()
            });
            DiffChange {
                target: DiffTarget::Clip(command.clip),
                operation: DiffOperation::SetTimebase,
                before: old_placement.map(DiffValue::Placement),
                after: new_placement.map(DiffValue::Placement),
                quantize_error_samples: error,
            }
        }
        Command::DeleteClip(command) => DiffChange {
            target: DiffTarget::Clip(command.clip),
            operation: DiffOperation::Delete,
            before: clip_state(project, command.clip).map(DiffValue::Clip),
            after: None,
            quantize_error_samples: None,
        },
        _ => return StructuredDiff::empty(),
    };

    let affected_entities = match command {
        Command::AddMediaAsset(_) | Command::AddTrack(_) | Command::SetTrackParam(_) => 1,
        Command::DeleteTrack(command) => project
            .track(command.track)
            .map_or(1, |track| 1usize.saturating_add(track.clips().len())),
        Command::SplitClip(_) => 2,
        _ => 1,
    };
    let destructive_effects = match command {
        Command::DeleteTrack(_) | Command::DeleteClip(_) => 1,
        Command::TrimClip(command) => usize::from(duration_is_zero(command.new_length)),
        _ => 0,
    };

    StructuredDiff {
        changes: vec![change],
        impact: DiffImpact {
            affected_entities,
            destructive_effects,
        },
    }
}

fn require_track(project: &Project, id: TrackId) -> Result<&Track, CommandError> {
    project.track(id).ok_or(CommandError::TrackNotFound(id))
}

fn require_clip(project: &Project, id: ClipId) -> Result<(TrackId, &Clip), CommandError> {
    project.clip(id).ok_or(CommandError::ClipNotFound(id))
}

fn require_media(project: &Project, id: MediaId) -> Result<(), CommandError> {
    if project.pool().iter().any(|asset| asset.id() == id) {
        Ok(())
    } else {
        Err(CommandError::MediaNotFound(id))
    }
}

fn require_non_empty(field: &'static str, value: &str) -> Result<(), CommandError> {
    if value.trim().is_empty() {
        Err(CommandError::EmptyLabel { field })
    } else {
        Ok(())
    }
}

fn validate_track_param(value: TrackParam) -> Result<(), CommandError> {
    match value {
        TrackParam::Volume(value) => {
            Db::new(value.get())?;
        }
        TrackParam::Pan(value) => {
            Pan::new(value.get())?;
        }
        TrackParam::Mute(_) | TrackParam::Solo(_) => {}
    }
    Ok(())
}

fn validate_split(extent: ClipExtent, at: DurationValue) -> Result<(), CommandError> {
    let (total, split) = matching_lengths(extent, at)?;
    if split == 0 || split >= total {
        return Err(CommandError::SplitOutOfBounds);
    }
    Ok(())
}

fn validate_trim(extent: ClipExtent, length: DurationValue) -> Result<(), CommandError> {
    let (total, requested) = matching_lengths(extent, length)?;
    if requested > total {
        return Err(CommandError::TrimOutOfBounds);
    }
    Ok(())
}

fn duration_fits_extent(extent: ClipExtent, duration: DurationValue) -> bool {
    matching_lengths(extent, duration).is_ok_and(|(total, value)| value <= total)
}

fn matching_lengths(
    extent: ClipExtent,
    duration: DurationValue,
) -> Result<(i64, i64), CommandError> {
    match (extent, duration) {
        (ClipExtent::Musical { len }, DurationValue::Musical(value)) => {
            Ok((len.get(), value.get()))
        }
        (ClipExtent::Samples { len }, DurationValue::Samples(value)) => Ok((len, value)),
        _ => Err(CommandError::DurationDomainMismatch),
    }
}

fn duration_is_zero(duration: DurationValue) -> bool {
    match duration {
        DurationValue::Musical(value) => value == BeatTick::ZERO,
        DurationValue::Samples(value) => value == 0,
    }
}

fn extent_from_duration(duration: DurationValue) -> ClipExtent {
    match duration {
        DurationValue::Musical(len) => ClipExtent::Musical { len },
        DurationValue::Samples(len) => ClipExtent::Samples { len },
    }
}

fn duration_difference(
    extent: ClipExtent,
    new_length: DurationValue,
) -> Result<DurationValue, CommandError> {
    match (extent, new_length) {
        (ClipExtent::Musical { len }, DurationValue::Musical(new_len)) => Ok(
            DurationValue::Musical(BeatTick::new(len.get() - new_len.get())?),
        ),
        (ClipExtent::Samples { len }, DurationValue::Samples(new_len)) => {
            Ok(DurationValue::Samples(len - new_len))
        }
        _ => Err(CommandError::DurationDomainMismatch),
    }
}

fn advance_placement(
    placement: ClipPlacement,
    amount: DurationValue,
    project: &Project,
) -> Result<ClipPlacement, CommandError> {
    let tempo_map = project.meta().tempo_map();
    match (placement, amount) {
        (ClipPlacement::Musical { start }, DurationValue::Musical(delta)) => {
            Ok(ClipPlacement::Musical {
                start: start.checked_add(delta.get())?,
            })
        }
        (ClipPlacement::Absolute { start }, DurationValue::Samples(delta)) => {
            Ok(ClipPlacement::Absolute {
                start: start.checked_add(delta)?,
            })
        }
        (ClipPlacement::Musical { start }, DurationValue::Samples(delta)) => {
            let advanced = tempo_map.beat_to_sample(start).checked_add(delta)?;
            Ok(ClipPlacement::Musical {
                start: tempo_map.sample_to_beat(advanced),
            })
        }
        (ClipPlacement::Absolute { start }, DurationValue::Musical(delta)) => {
            let beat = tempo_map.sample_to_beat(start).checked_add(delta.get())?;
            Ok(ClipPlacement::Absolute {
                start: tempo_map.beat_to_sample(beat),
            })
        }
    }
}

fn apply_move_clip(command: &MoveClip, project: &mut Project) -> Result<(), CommandError> {
    let (source_track, _) = require_clip(project, command.clip)?;
    let target_track = command.track.unwrap_or(source_track);
    if source_track == target_track {
        let (_, clip) = project
            .clip_mut(command.clip)
            .ok_or(CommandError::ClipNotFound(command.clip))?;
        clip.placement = command.to;
        return Ok(());
    }

    let source = project
        .track_mut(source_track)
        .ok_or(CommandError::TrackNotFound(source_track))?;
    let index = source
        .clips()
        .iter()
        .position(|clip| clip.id == command.clip)
        .ok_or(CommandError::ClipNotFound(command.clip))?;
    let mut clip = source.clips_mut().remove(index);
    clip.placement = command.to;
    project
        .track_mut(target_track)
        .ok_or(CommandError::TrackNotFound(target_track))?
        .clips_mut()
        .push(clip);
    Ok(())
}

fn apply_split_clip(command: &SplitClip, project: &mut Project) -> Result<(), CommandError> {
    let (track_id, original) = require_clip(project, command.clip)?;
    let mut left = original.clone();
    let mut right = original.clone();
    right.id = command.right_clip;
    right.placement = advance_placement(original.placement, command.at, project)?;
    let (total, split) = matching_lengths(original.extent, command.at)?;
    left.extent = extent_from_duration(command.at);
    right.extent = extent_with_raw_length(original.extent, total - split)?;
    split_content(&mut left.content, &mut right.content, split, total)?;
    left.fades.fade_out = None;
    right.fades.fade_in = None;

    let track = project
        .track_mut(track_id)
        .ok_or(CommandError::TrackNotFound(track_id))?;
    let index = track
        .clips()
        .iter()
        .position(|clip| clip.id == command.clip)
        .ok_or(CommandError::ClipNotFound(command.clip))?;
    track.clips_mut()[index] = left;
    track.clips_mut().insert(index + 1, right);
    Ok(())
}

fn apply_trim_clip(command: &TrimClip, project: &mut Project) -> Result<(), CommandError> {
    let (_, original) = require_clip(project, command.clip)?;
    let old_extent = original.extent;
    let removed = duration_difference(old_extent, command.new_length)?;
    let old_length = extent_raw_length(old_extent);
    let new_length = duration_raw_length(command.new_length);
    let new_placement = if command.edge == Edge::Start {
        Some(advance_placement(original.placement, removed, project)?)
    } else {
        None
    };

    let (_, clip) = project
        .clip_mut(command.clip)
        .ok_or(CommandError::ClipNotFound(command.clip))?;
    if command.edge == Edge::Start {
        trim_content_start(&mut clip.content, old_length - new_length, old_length)?;
        clip.placement = new_placement.expect("start trim computes a placement");
    } else {
        trim_content_end(&mut clip.content, new_length, old_length)?;
    }
    clip.extent = extent_from_duration(command.new_length);
    Ok(())
}

fn extent_raw_length(extent: ClipExtent) -> i64 {
    match extent {
        ClipExtent::Musical { len } => len.get(),
        ClipExtent::Samples { len } => len,
    }
}

fn duration_raw_length(duration: DurationValue) -> i64 {
    match duration {
        DurationValue::Musical(len) => len.get(),
        DurationValue::Samples(len) => len,
    }
}

fn extent_with_raw_length(template: ClipExtent, length: i64) -> Result<ClipExtent, CommandError> {
    match template {
        ClipExtent::Musical { .. } => Ok(ClipExtent::Musical {
            len: BeatTick::new(length)?,
        }),
        ClipExtent::Samples { .. } => Ok(ClipExtent::samples(length)?),
    }
}

fn split_content(
    left: &mut ClipContent,
    right: &mut ClipContent,
    split: i64,
    total: i64,
) -> Result<(), CommandError> {
    match (left, right) {
        (ClipContent::Audio(left), ClipContent::Audio(right)) => {
            let source_split = proportional_length(left.source_len, split, total);
            left.source_len = source_split;
            right.source_start = right.source_start.checked_add(source_split)?;
            right.source_len -= source_split;
        }
        (ClipContent::Midi(left), ClipContent::Midi(right)) => {
            split_midi(left, right, split)?;
        }
        _ => unreachable!("left and right are cloned from the same content"),
    }
    Ok(())
}

fn trim_content_start(
    content: &mut ClipContent,
    removed: i64,
    total: i64,
) -> Result<(), CommandError> {
    match content {
        ClipContent::Audio(audio) => {
            let source_removed = proportional_length(audio.source_len, removed, total);
            audio.source_start = audio.source_start.checked_add(source_removed)?;
            audio.source_len -= source_removed;
        }
        ClipContent::Midi(midi) => trim_midi_start(midi, removed)?,
    }
    Ok(())
}

fn trim_content_end(
    content: &mut ClipContent,
    retained: i64,
    total: i64,
) -> Result<(), CommandError> {
    match content {
        ClipContent::Audio(audio) => {
            audio.source_len = proportional_length(audio.source_len, retained, total);
        }
        ClipContent::Midi(midi) => trim_midi_end(midi, retained)?,
    }
    Ok(())
}

fn proportional_length(source: i64, part: i64, total: i64) -> i64 {
    if source == 0 || part == 0 || total == 0 {
        return 0;
    }
    ((i128::from(source) * i128::from(part)) / i128::from(total)) as i64
}

fn split_midi(
    left: &mut MidiClipContent,
    right: &mut MidiClipContent,
    split: i64,
) -> Result<(), CommandError> {
    let split_tick = BeatTick::new(split)?;
    let mut left_notes = Vec::new();
    let mut right_notes = Vec::new();
    for note in &left.notes {
        let start = note.start.get();
        let end = start.saturating_add(note.len.get());
        if start < split {
            let len = end.min(split) - start;
            if len > 0 {
                left_notes.push(Note {
                    start: note.start,
                    len: BeatTick::new(len)?,
                    key: note.key,
                    velocity: note.velocity,
                });
            }
        }
        if end > split {
            let right_start = start.max(split) - split;
            let len = end - start.max(split);
            if len > 0 {
                right_notes.push(Note {
                    start: BeatTick::new(right_start)?,
                    len: BeatTick::new(len)?,
                    key: note.key,
                    velocity: note.velocity,
                });
            }
        }
    }
    left.notes = left_notes;
    left.local_len = BeatTick::new(left.local_len.get().min(split))?;
    right.notes = right_notes;
    right.local_start = right.local_start.checked_add(split_tick.get())?;
    right.local_len = BeatTick::new(right.local_len.get().saturating_sub(split))?;
    Ok(())
}

fn trim_midi_start(midi: &mut MidiClipContent, removed: i64) -> Result<(), CommandError> {
    let mut notes = Vec::new();
    for note in &midi.notes {
        let start = note.start.get();
        let end = start.saturating_add(note.len.get());
        if end > removed {
            notes.push(Note {
                start: BeatTick::new(start.saturating_sub(removed))?,
                len: BeatTick::new(end - start.max(removed))?,
                key: note.key,
                velocity: note.velocity,
            });
        }
    }
    midi.notes = notes;
    midi.local_start = midi.local_start.checked_add(removed)?;
    midi.local_len = BeatTick::new(midi.local_len.get().saturating_sub(removed))?;
    Ok(())
}

fn trim_midi_end(midi: &mut MidiClipContent, retained: i64) -> Result<(), CommandError> {
    let mut notes = Vec::new();
    for note in &midi.notes {
        let start = note.start.get();
        let end = start.saturating_add(note.len.get());
        if start < retained {
            notes.push(Note {
                start: note.start,
                len: BeatTick::new(end.min(retained) - start)?,
                key: note.key,
                velocity: note.velocity,
            });
        }
    }
    midi.notes = notes;
    midi.local_len = BeatTick::new(midi.local_len.get().min(retained))?;
    Ok(())
}

fn read_track_param(track: &Track, template: TrackParam) -> TrackParam {
    match template {
        TrackParam::Volume(_) => TrackParam::Volume(track.volume()),
        TrackParam::Pan(_) => TrackParam::Pan(track.pan()),
        TrackParam::Mute(_) => TrackParam::Mute(track.mute()),
        TrackParam::Solo(_) => TrackParam::Solo(track.solo()),
    }
}

fn clip_state(project: &Project, clip: ClipId) -> Option<ClipState> {
    project.clip(clip).map(|(track, clip)| ClipState {
        track,
        clip: clip.clone(),
    })
}

fn fade_at(clip: &Clip, edge: Edge) -> Option<Fade> {
    match edge {
        Edge::Start => clip.fades.fade_in,
        Edge::End => clip.fades.fade_out,
    }
}
