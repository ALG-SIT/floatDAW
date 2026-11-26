//! v3 §3.2-§3.3 Phase 0 command language and structured diffs.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::{
    AutomationLane, AutomationLaneId, AutomationLaneState, AutomationPoint, AutomationTarget,
    AutomationTimebase, BeatTick, ChordEvent, ChordId, Clip, ClipContent, ClipExtent, ClipFades,
    ClipId, ClipModelError, ClipPlacement, CreativeIntent, CreativeIntentId, CurveShape, Db,
    DurationValue, EffectInstance, Fade, HarmonyFollowMode, InstanceId, IntentScope,
    IntentStatement, KeySignature, KeySignatureId, Marker, MarkerId, MediaAsset, MediaId,
    MeterChangeId, MeterMap, MidiClipContent, MidiEvent, Note, Pan, PluginBackendKind,
    PluginBusPort, PluginId, PreferenceEvent, Project, ProjectError, SendRoute, StateBlobRef,
    StretchMode, TempoChangeId, TempoMap, TimeBase, TimeModelError, TimeSignature, Track, TrackId,
    TrackKind, set_clip_timebase, track_accepts_clip,
};

/// ADR-0090: upper bound on a plug-in's media slots.
///
/// Large enough for a full sampler key map, small enough that a malformed
/// command cannot make the project allocate an unbounded slot list.
pub const MAX_PLUGIN_MEDIA_SLOTS: usize = 128;

/// Lowest track fader gain accepted by editable commands, in dB.
pub const TRACK_GAIN_MIN_DB: f64 = -90.0;
/// Highest track fader gain accepted by editable commands, in dB.
pub const TRACK_GAIN_MAX_DB: f64 = 6.0;

/// Returns whether a new track-fader gain value is inside the editable range.
pub fn is_track_gain_db_valid(value: f64) -> bool {
    value.is_finite() && (TRACK_GAIN_MIN_DB..=TRACK_GAIN_MAX_DB).contains(&value)
}

/// v3 §3.2: command validation, dry-run, and availability failures.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum CommandError {
    /// Invalid quantization parameters.
    #[error("quantize grid must be positive and strength and swing must be within 0..=1")]
    InvalidQuantizeParameters,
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
    /// A group request violates the group invariants.
    #[error("invalid track group request")]
    InvalidTrackGroup,
    /// A track index was out of bounds.
    #[error("track index {index} is out of bounds (track count: {count})")]
    TrackIndexOutOfBounds {
        /// Requested index.
        index: usize,
        /// Track count.
        count: usize,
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
    /// A duplication selection must contain distinct, existing, non-master tracks.
    #[error("duplicate tracks requires a nonempty selection of distinct non-master tracks")]
    InvalidTrackDuplication,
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
    /// A referenced effect instance did not exist.
    #[error("effect instance {0:?} was not found")]
    EffectNotFound(InstanceId),
    /// A parameter identifier is not present in a known built-in effect's catalog.
    #[error("effect plug-in {plugin_id:?} has no parameter {param_id:?}")]
    UnknownEffectParameter {
        /// Built-in plug-in whose catalog was checked.
        plugin_id: PluginId,
        /// Rejected provider-defined parameter identifier.
        param_id: String,
    },
    /// A parameter value is outside a known built-in effect's inclusive display-domain range.
    #[error(
        "effect parameter {param_id:?} for plug-in {plugin_id:?} must be in [{min}, {max}], got {value}"
    )]
    EffectParameterOutOfRange {
        /// Built-in plug-in whose catalog was checked.
        plugin_id: PluginId,
        /// Provider-defined parameter identifier.
        param_id: String,
        /// Rejected display-domain value.
        value: f64,
        /// Inclusive minimum accepted value.
        min: f64,
        /// Inclusive maximum accepted value.
        max: f64,
    },
    /// A track fader gain exceeded the visible mixer fader range.
    #[error("track gain must be in [{min}, {max}] dB, got {value}")]
    TrackGainOutOfRange {
        /// Rejected track gain in dB.
        value: f64,
        /// Inclusive minimum accepted gain.
        min: f64,
        /// Inclusive maximum accepted gain.
        max: f64,
    },
    /// An effect chain index was past the end of the chain.
    #[error("effect index {index} is out of bounds (chain length: {length})")]
    EffectIndexOutOfBounds {
        /// Requested insertion index.
        index: usize,
        /// Current chain length.
        length: usize,
    },
    /// A track cannot contain more than one instrument.
    #[error("track {0:?} cannot contain multiple instruments")]
    MultipleInstruments(TrackId),
    /// An effect reorder must name every current effect exactly once, all on the target track.
    #[error("effect order for track {0:?} must be an exact permutation of its current chain")]
    InvalidPluginChainPermutation(TrackId),
    /// A native plug-in role could not be resolved on a track containing an instrument.
    #[error(
        "plug-in role is unresolved on instrument track {0:?}; scan or retry the plug-in first"
    )]
    PluginRoleUnresolved(TrackId),
    /// An effect instance identifier was already present.
    #[error("effect instance {0:?} already exists")]
    DuplicateEffect(InstanceId),
    /// A referenced creative intent did not exist.
    #[error("creative intent {0:?} was not found")]
    CreativeIntentNotFound(CreativeIntentId),
    /// An effect identifier did not contain a supported backend prefix.
    #[error("plug-in id must use builtin:, clap:, vst3:, or au: prefix")]
    InvalidPluginId,
    /// An automation target was not `instance-uuid:param-id`.
    #[error("automation target must use instance-uuid:param-id")]
    InvalidAutomationTarget,
    /// A single-point automation command no longer matches its expected lane position.
    #[error("automation point at index {point_index} changed; refresh the lane and retry")]
    AutomationPointConflict {
        /// Stale point index supplied by the caller.
        point_index: usize,
    },
    /// ADR-0090: a plug-in media slot index was beyond the supported range.
    #[error("plug-in media slot {0} is out of range (maximum {MAX_PLUGIN_MEDIA_SLOTS})")]
    InvalidPluginMediaSlot(u32),
    /// A storage mode that keeps an original was set without an original reference.
    #[error("storage mode {mode:?} requires an original reference")]
    MissingOriginalRef {
        /// Rejected storage mode.
        mode: crate::MediaStorageMode,
    },
    /// `SetTempo` only targets the origin; positioned edits use tempo-change commands.
    #[error("SetTempo does not accept an anchor; use AddTempoChange for positioned edits")]
    TempoAnchorUnsupported,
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
    /// A crossfade clip is not on the explicitly targeted track.
    #[error("crossfade clip {clip:?} is not on track {track:?}")]
    CrossfadeTrackMismatch {
        /// Explicitly targeted track.
        track: TrackId,
        /// Clip found on another track.
        clip: ClipId,
    },
    /// Crossfades only operate on audio clips.
    #[error("crossfade clip {0:?} is not an audio clip")]
    CrossfadeRequiresAudio(ClipId),
    /// The requested pair is not ordered as one transition.
    #[error("crossfade left clip must start first and end no later than the right clip")]
    CrossfadeInvalidOrder,
    /// Another timeline clip separates the requested pair.
    #[error("crossfade clips must be adjacent in timeline order")]
    CrossfadeNotAdjacent,
    /// The requested pair has no positive overlap.
    #[error("crossfade clips must overlap")]
    CrossfadeNoOverlap,
    /// A crossfade must cover the complete overlap on both clips.
    #[error(
        "crossfade length must resolve to the {expected_samples}-sample overlap (left: {left_samples}, right: {right_samples})"
    )]
    CrossfadeLengthMismatch {
        /// Exact overlap in timeline samples.
        expected_samples: i64,
        /// Requested fade length resolved at the left clip.
        left_samples: i64,
        /// Requested fade length resolved at the right clip.
        right_samples: i64,
    },
    /// A one-sample overlap cannot represent both equal-power endpoints.
    #[error("crossfade overlap must contain at least two samples")]
    CrossfadeTooShort,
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
    /// A referenced marker did not exist.
    #[error("marker {0:?} was not found")]
    MarkerNotFound(MarkerId),
    /// A chord ID was not found on the chord track.
    #[error("chord not found: {0:?}")]
    ChordNotFound(ChordId),
    /// A key signature ID was not found.
    #[error("key signature not found: {0:?}")]
    KeySignatureNotFound(KeySignatureId),
    /// A replacement chord lay outside its ReplaceChords range.
    #[error("chord {0:?} lies outside the replaced range")]
    ChordOutsideRange(ChordId),
    /// A marker identifier was already present.
    #[error("marker {0:?} already exists")]
    DuplicateMarker(MarkerId),
    /// An invalid color code was provided.
    #[error("invalid color: {0}")]
    InvalidColor(String),
    /// A MIDI event index did not identify an event in the target clip.
    #[error("MIDI event index {index} is out of bounds (event count: {count})")]
    MidiEventIndexOutOfBounds {
        /// Rejected event index.
        index: usize,
        /// Current event count.
        count: usize,
    },
    /// The same MIDI event index was supplied more than once.
    #[error("MIDI event index {0} was supplied more than once")]
    DuplicateMidiEventIndex(usize),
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
    /// A history move was approved against a different committed project revision.
    #[error("history move revision {expected} is stale; current revision is {current}")]
    StaleHistoryMove {
        /// Revision observed before the confirmation prompt.
        expected: u64,
        /// Current CommandBus revision when the move was serialized.
        current: u64,
    },
    /// Policy forbids all modifications.
    #[error("permission level is read-only")]
    ReadOnly,
    /// Refinement routing declaration did not match the submitted batch.
    #[error("routing violation: {0}")]
    RoutingViolation(String),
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
        /// Affected plug-ins whose outgoing live state could not be preserved.
        unavailable_plugins: Vec<String>,
    },
    /// The command count exceeded the policy budget.
    #[error("batch size {actual} exceeds maximum {maximum}")]
    BatchTooLarge {
        /// Submitted command count.
        actual: usize,
        /// Policy limit.
        maximum: usize,
    },
    /// The maintenance transaction API accepts only captured plug-in state references.
    #[error("maintenance batches may contain only captured plug-in state references")]
    MaintenanceOnlyPluginState,
    /// Maintenance transactions cannot adopt creative-intent lineage.
    #[error("maintenance transactions cannot carry refinement lineage")]
    MaintenanceLineageNotAllowed,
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

#[cfg(test)]
mod midi_clip_local_origin_tests {
    use super::*;
    use crate::MidiEventKind;

    fn midi() -> MidiClipContent {
        MidiClipContent {
            notes: vec![Note::new(
                BeatTick::new(80).unwrap(),
                BeatTick::new(40).unwrap(),
                60,
                100,
            )],
            events: vec![MidiEvent::new(
                BeatTick::new(120).unwrap(),
                MidiEventKind::ControlChange {
                    controller: 1,
                    value: 64,
                },
            )],
            local_start: BeatTick::new(40).unwrap(),
            local_len: BeatTick::new(240).unwrap(),
        }
    }

    #[test]
    fn split_rebases_right_notes_and_events_once_to_zero_origin() {
        let mut left = midi();
        let mut right = left.clone();
        split_midi(&mut left, &mut right, 60).unwrap();
        assert_eq!(left.notes[0].start, BeatTick::new(40).unwrap());
        assert_eq!(left.notes[0].len, BeatTick::new(20).unwrap());
        assert_eq!(right.notes[0].start, BeatTick::ZERO);
        assert_eq!(right.notes[0].len, BeatTick::new(20).unwrap());
        assert_eq!(right.events[0].at, BeatTick::new(20).unwrap());
        assert_eq!(right.local_start, BeatTick::ZERO);
    }

    #[test]
    fn start_trim_rebases_notes_and_events_once_to_zero_origin() {
        let mut midi = midi();
        trim_midi_start(&mut midi, 60).unwrap();
        assert_eq!(midi.notes[0].start, BeatTick::ZERO);
        assert_eq!(midi.notes[0].len, BeatTick::new(20).unwrap());
        assert_eq!(midi.events[0].at, BeatTick::new(20).unwrap());
        assert_eq!(midi.local_start, BeatTick::ZERO);
    }

    #[test]
    fn split_clamps_crossing_notes_and_drops_content_before_local_origin() {
        let mut content = MidiClipContent {
            notes: vec![
                // This note begins before the visible clip origin and crosses
                // the split. Its visible portion must be retained from zero.
                Note::new(
                    BeatTick::new(20).unwrap(),
                    BeatTick::new(50).unwrap(),
                    60,
                    100,
                ),
                // This note ended before the visible clip origin.
                Note::new(BeatTick::ZERO, BeatTick::new(10).unwrap(), 61, 100),
            ],
            events: vec![
                MidiEvent::new(
                    BeatTick::new(30).unwrap(),
                    MidiEventKind::ControlChange {
                        controller: 1,
                        value: 10,
                    },
                ),
                MidiEvent::new(
                    BeatTick::new(50).unwrap(),
                    MidiEventKind::ControlChange {
                        controller: 1,
                        value: 20,
                    },
                ),
                MidiEvent::new(
                    BeatTick::new(70).unwrap(),
                    MidiEventKind::ControlChange {
                        controller: 1,
                        value: 30,
                    },
                ),
            ],
            local_start: BeatTick::new(40).unwrap(),
            local_len: BeatTick::new(100).unwrap(),
        };
        let mut right = content.clone();

        split_midi(&mut content, &mut right, 15).unwrap();

        assert_eq!(content.local_start, BeatTick::ZERO);
        assert_eq!(right.local_start, BeatTick::ZERO);
        assert_eq!(content.notes.len(), 1);
        assert_eq!(content.notes[0].start, BeatTick::ZERO);
        assert_eq!(content.notes[0].len, BeatTick::new(15).unwrap());
        assert_eq!(right.notes.len(), 1);
        assert_eq!(right.notes[0].start, BeatTick::ZERO);
        assert_eq!(right.notes[0].len, BeatTick::new(15).unwrap());

        assert_eq!(content.events.len(), 1);
        assert_eq!(content.events[0].at, BeatTick::new(10).unwrap());
        assert_eq!(right.events.len(), 1);
        assert_eq!(right.events[0].at, BeatTick::new(15).unwrap());
    }
}

/// v2 §3.2 / v3 §3.3: stable command vocabulary used by policy and capability queries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CommandKind {
    /// Register one imported media asset in the project pool.
    AddMediaAsset,
    /// Update storage ownership of one pool asset after Service-side resolution.
    SetMediaStorage,
    /// Add an empty track.
    AddTrack,
    /// Create a track output group.
    CreateTrackGroup,
    /// Remove a track output group.
    UngroupTracks,
    /// Change whether a group is collapsed.
    SetTrackGroupCollapsed,
    /// Duplicate a selection with independent editable identifiers.
    DuplicateTracks,
    /// Reorder a track to a new index.
    ReorderTrack,
    /// Delete a track and all of its clips.
    DeleteTrack,
    /// Change a track's user-visible name.
    RenameTrack,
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
    /// Set or clear one overlap crossfade pair.
    SetCrossfade,
    /// Change clip gain.
    SetClipGain,
    /// Convert clip placement timebase.
    SetClipTimebase,
    /// Delete one clip.
    DeleteClip,
    /// Change project tempo.
    SetTempo,
    /// Set the persisted project cycle playback range.
    SetLoopRegion,
    /// Add one positioned tempo change.
    AddTempoChange,
    /// Move one positioned tempo change.
    MoveTempoChange,
    /// Change one positioned tempo BPM.
    SetTempoChangeBpm,
    /// Delete one positioned tempo change.
    DeleteTempoChange,
    /// Change the project meter at musical origin.
    SetTimeSignature,
    /// Add one positioned meter change.
    AddMeterChange,
    /// Move one positioned meter change.
    MoveMeterChange,
    /// Change one positioned meter value.
    SetMeterChangeValue,
    /// Delete one positioned meter change.
    DeleteMeterChange,
    /// Change an audio clip's time-stretch behavior.
    SetClipStretch,
    /// Change an audio clip's pitch offset.
    SetClipPitch,
    /// Enable or disable source looping for a clip.
    SetClipLoop,
    /// Add MIDI notes.
    AddNotes,
    /// Delete MIDI notes by exact note value.
    DeleteNotes,
    /// Move MIDI notes by exact note value.
    MoveNotes,
    /// Resize MIDI notes by exact note value.
    ResizeNotes,
    /// Change MIDI note velocity by exact note value.
    SetNoteVelocity,
    /// Add MIDI controller or expression events.
    AddMidiEvents,
    /// Delete MIDI controller or expression events by index.
    DeleteMidiEvents,
    /// Move MIDI controller or expression events by index.
    MoveMidiEvents,
    /// Change one MIDI controller or expression event value.
    SetMidiEventValue,
    /// Insert an effect.
    InsertEffect,
    /// Remove one instance while preserving all other effects.
    RemoveEffect,
    /// Change an effect parameter.
    SetEffectParam,
    /// Enable or disable an effect.
    SetEffectEnabled,
    /// Assign or clear one media slot of a plug-in instance.
    SetPluginMedia,
    /// Load effect state.
    LoadPluginPreset,
    /// Replace an effect chain.
    ReplacePluginChain,
    /// Reorder existing effect instances without replacing their state.
    ReorderPluginChain,
    /// Add one automation point.
    AddAutomationPoint,
    /// Update one existing automation point.
    UpdateAutomationPoint,
    /// Delete one existing automation point.
    DeleteAutomationPoint,
    /// Replace one automation curve.
    SetAutomationCurve,
    /// Clear automation.
    ClearAutomation,
    /// Add or replace a send route.
    UpsertSend,
    /// Remove a send route.
    RemoveSend,
    /// Add or update a creative intent.
    SetCreativeIntent,
    /// Update a creative intent's semantic vector reference.
    SetCreativeIntentVector,
    /// Duplicate a clip.
    DuplicateClip,
    /// Set a clip muted.
    SetClipMuted,
    /// Set a clip color.
    SetClipColor,
    /// Add a marker.
    AddMarker,
    /// Move a marker.
    MoveMarker,
    /// Rename a marker.
    RenameMarker,
    /// Delete a marker.
    DeleteMarker,
    /// Quantize MIDI notes in a clip.
    QuantizeNotes,
    /// Transpose MIDI notes in a clip.
    TransposeNotes,
    /// Humanize MIDI notes in a clip.
    HumanizeNotes,
    /// Legato MIDI notes in a clip.
    LegatoNotes,
    /// Set a clip reversed.
    SetClipReversed,
    /// Add or replace one chord event on the chord track.
    UpsertChord,
    /// Delete one chord event.
    DeleteChord,
    /// Replace every chord overlapping a musical range with a new progression.
    ReplaceChords,
    /// Add or replace one key signature.
    UpsertKeySignature,
    /// Delete one key signature.
    DeleteKeySignature,
    /// Conform MIDI notes to the project key or chord track.
    ConformNotes,
}

/// v3 §3.3: complete command-kind catalog for capability enumeration.
pub const COMMAND_KINDS: &[CommandKind] = &[
    CommandKind::AddMediaAsset,
    CommandKind::SetMediaStorage,
    CommandKind::AddTrack,
    CommandKind::CreateTrackGroup,
    CommandKind::UngroupTracks,
    CommandKind::SetTrackGroupCollapsed,
    CommandKind::DuplicateTracks,
    CommandKind::ReorderTrack,
    CommandKind::DeleteTrack,
    CommandKind::RenameTrack,
    CommandKind::SetTrackParam,
    CommandKind::AddClip,
    CommandKind::MoveClip,
    CommandKind::SplitClip,
    CommandKind::TrimClip,
    CommandKind::SetFade,
    CommandKind::SetCrossfade,
    CommandKind::SetClipGain,
    CommandKind::SetClipTimebase,
    CommandKind::DeleteClip,
    CommandKind::SetTempo,
    CommandKind::SetLoopRegion,
    CommandKind::AddTempoChange,
    CommandKind::MoveTempoChange,
    CommandKind::SetTempoChangeBpm,
    CommandKind::DeleteTempoChange,
    CommandKind::SetTimeSignature,
    CommandKind::AddMeterChange,
    CommandKind::MoveMeterChange,
    CommandKind::SetMeterChangeValue,
    CommandKind::DeleteMeterChange,
    CommandKind::SetClipStretch,
    CommandKind::SetClipPitch,
    CommandKind::SetClipLoop,
    CommandKind::AddNotes,
    CommandKind::DeleteNotes,
    CommandKind::MoveNotes,
    CommandKind::ResizeNotes,
    CommandKind::SetNoteVelocity,
    CommandKind::AddMidiEvents,
    CommandKind::DeleteMidiEvents,
    CommandKind::MoveMidiEvents,
    CommandKind::SetMidiEventValue,
    CommandKind::InsertEffect,
    CommandKind::RemoveEffect,
    CommandKind::SetEffectParam,
    CommandKind::SetEffectEnabled,
    CommandKind::SetPluginMedia,
    CommandKind::LoadPluginPreset,
    CommandKind::ReplacePluginChain,
    CommandKind::ReorderPluginChain,
    CommandKind::AddAutomationPoint,
    CommandKind::UpdateAutomationPoint,
    CommandKind::DeleteAutomationPoint,
    CommandKind::SetAutomationCurve,
    CommandKind::ClearAutomation,
    CommandKind::UpsertSend,
    CommandKind::RemoveSend,
    CommandKind::SetCreativeIntent,
    CommandKind::SetCreativeIntentVector,
    CommandKind::DuplicateClip,
    CommandKind::SetClipMuted,
    CommandKind::SetClipColor,
    CommandKind::AddMarker,
    CommandKind::MoveMarker,
    CommandKind::RenameMarker,
    CommandKind::DeleteMarker,
    CommandKind::QuantizeNotes,
    CommandKind::TransposeNotes,
    CommandKind::HumanizeNotes,
    CommandKind::LegatoNotes,
    CommandKind::SetClipReversed,
    CommandKind::UpsertChord,
    CommandKind::DeleteChord,
    CommandKind::ReplaceChords,
    CommandKind::UpsertKeySignature,
    CommandKind::DeleteKeySignature,
    CommandKind::ConformNotes,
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
    /// Project edit that CommandBus Undo can fully reverse.
    Safe,
    /// Operation that CommandBus Undo cannot fully reverse.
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

/// Returns the current command capability for one command kind.
///
/// Destructive means CommandBus Undo cannot fully restore the prior state.
/// All current commands are reversible project edits, including removals.
pub fn command_capability(kind: CommandKind) -> CommandCapability {
    use CommandKind::*;
    let permission_class = match kind {
        AddMediaAsset
        | SetMediaStorage
        | AddTrack
        | CreateTrackGroup
        | UngroupTracks
        | SetTrackGroupCollapsed
        | DuplicateTracks
        | ReorderTrack
        | DeleteTrack
        | RenameTrack
        | SetTrackParam
        | AddClip
        | MoveClip
        | SplitClip
        | TrimClip
        | SetFade
        | SetCrossfade
        | SetClipGain
        | SetClipTimebase
        | DeleteClip
        | SetTempo
        | SetLoopRegion
        | AddTempoChange
        | MoveTempoChange
        | SetTempoChangeBpm
        | DeleteTempoChange
        | SetTimeSignature
        | AddMeterChange
        | MoveMeterChange
        | SetMeterChangeValue
        | DeleteMeterChange
        | SetClipStretch
        | SetClipPitch
        | SetClipLoop
        | AddNotes
        | DeleteNotes
        | MoveNotes
        | ResizeNotes
        | SetNoteVelocity
        | AddMidiEvents
        | DeleteMidiEvents
        | MoveMidiEvents
        | SetMidiEventValue
        | InsertEffect
        | RemoveEffect
        | SetEffectParam
        | SetEffectEnabled
        | SetPluginMedia
        | LoadPluginPreset
        | ReplacePluginChain
        | ReorderPluginChain
        | AddAutomationPoint
        | UpdateAutomationPoint
        | DeleteAutomationPoint
        | SetAutomationCurve
        | ClearAutomation
        | UpsertSend
        | RemoveSend
        | SetCreativeIntent
        | SetCreativeIntentVector
        | DuplicateClip
        | SetClipMuted
        | SetClipColor
        | AddMarker
        | MoveMarker
        | RenameMarker
        | DeleteMarker
        | QuantizeNotes
        | TransposeNotes
        | HumanizeNotes
        | LegatoNotes
        | SetClipReversed
        | UpsertChord
        | DeleteChord
        | ReplaceChords
        | UpsertKeySignature
        | DeleteKeySignature
        | ConformNotes => PermissionClass::Safe,
    };
    CommandCapability {
        kind,
        availability: CommandAvailability::Available,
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
    /// Pitch bend sensitivity in semitones, from 1 through 24.
    PitchBendRange(#[schemars(range(min = 1, max = 24))] u8),
}

/// Duplicates a track selection in one reversible transaction.
///
/// The server allocates `seed` once; dry-run, commit, and history replay derive
/// the same new IDs from it. Copies contain no clips. Outgoing sends follow
/// copied destinations when both endpoints are selected; immutable media and
/// plug-in state blobs stay shared.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DuplicateTracks {
    /// Distinct non-master sources. Each copy is inserted after its source.
    pub tracks: Vec<TrackId>,
    /// Fresh transaction identity used to derive every copied entity ID.
    pub seed: Uuid,
}

impl DuplicateTracks {
    pub(crate) fn copied_track_id(&self, source: TrackId) -> TrackId {
        TrackId::from_uuid(Uuid::from_u128(
            source.as_uuid().as_u128().rotate_left(17) ^ self.seed.as_u128() ^ 0x747261636b,
        ))
    }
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

/// Create a dedicated bus and assign tracks to it atomically.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CreateTrackGroup {
    /// Caller-allocated bus identifier.
    pub bus: TrackId,
    /// Name of the new bus.
    pub name: String,
    /// Tracks assigned to the bus.
    pub members: Vec<TrackId>,
}

/// Remove a group and its bus, restoring the members to the main output.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UngroupTracks {
    /// Group bus identifier.
    pub bus: TrackId,
}

/// Set a group's persisted track-list visibility.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetTrackGroupCollapsed {
    /// Group bus identifier.
    pub bus: TrackId,
    /// New collapsed state.
    pub collapsed: bool,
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

/// v3 §10.2 / Phase 1: record one Service-resolved storage transition (relink, proxy
/// continuation after original loss, or copy-in) without performing I/O in Core.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetMediaStorage {
    /// Pool asset to update.
    pub media: MediaId,
    /// New ownership mode.
    pub storage_mode: crate::MediaStorageMode,
    /// New original reference; required unless the mode is `ProxyOnlyRecovered`.
    pub original_ref: Option<String>,
}

/// v2 §3.2: removes a track from the project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeleteTrack {
    /// Track to delete.
    pub track: TrackId,
}

/// Change a track's user-visible name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RenameTrack {
    /// Track to rename.
    pub track: TrackId,
    /// New non-empty user-visible name.
    pub name: String,
}

/// Reorder a track to a new index.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReorderTrack {
    /// Track to reorder.
    pub track: TrackId,
    /// Destination 0-based index.
    pub to_index: usize,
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

/// Sets both edges of one adjacent audio-clip overlap as one undoable edit.
///
/// A zero `len` clears the left fade-out and right fade-in. A non-zero length
/// must resolve to the complete overlap for both clips.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetCrossfade {
    /// Track containing both clips.
    pub track: TrackId,
    /// Earlier clip receiving the fade-out.
    pub left_clip: ClipId,
    /// Later clip receiving the fade-in.
    pub right_clip: ClipId,
    /// Complete overlap duration, or zero to clear both crossfade edges.
    pub len: DurationValue,
    /// Shared curve for the paired fades.
    #[serde(default = "equal_power_fade_curve")]
    pub curve: crate::FadeCurve,
}

const fn equal_power_fade_curve() -> crate::FadeCurve {
    crate::FadeCurve::EqualPower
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

/// v2 §3.2: removes a clip from the project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeleteClip {
    /// Clip to delete.
    pub clip: ClipId,
}

/// Backward-compatible edit of the tempo change at musical origin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetTempo {
    /// New tempo at musical origin.
    pub bpm: f64,
    /// Optional musical anchor.
    pub at: Option<BeatTick>,
}

/// Sets the persisted project cycle playback range in absolute samples.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetLoopRegion {
    /// Whether cycle playback is enabled.
    pub enabled: bool,
    /// Inclusive cycle start sample.
    pub start_sample: u64,
    /// Exclusive cycle end sample.
    pub end_sample: u64,
}

/// Adds one step tempo change at a musical position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AddTempoChange {
    /// Caller-allocated stable identifier.
    pub id: TempoChangeId,
    /// Musical position of the step change.
    pub position: BeatTick,
    /// Tempo from this position until the next change.
    pub bpm: f64,
}

/// Moves one existing non-origin tempo change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MoveTempoChange {
    /// Tempo change to move.
    pub id: TempoChangeId,
    /// New musical position.
    pub position: BeatTick,
}

/// Changes one existing tempo value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetTempoChangeBpm {
    /// Tempo change to edit.
    pub id: TempoChangeId,
    /// New tempo.
    pub bpm: f64,
}

/// Deletes one existing non-origin tempo change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeleteTempoChange {
    /// Tempo change to delete.
    pub id: TempoChangeId,
}

/// Backward-compatible edit of the meter change at musical origin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetTimeSignature {
    /// Beats in one measure.
    pub numerator: u8,
    /// Beat-note denominator.
    pub denominator: u8,
}

/// Adds one step meter change at a musical position.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AddMeterChange {
    /// Caller-allocated stable identifier.
    pub id: MeterChangeId,
    /// Musical position of the step change.
    pub position: BeatTick,
    /// Beats in one measure.
    pub numerator: u8,
    /// Beat-note denominator.
    pub denominator: u8,
}

/// Moves one existing non-origin meter change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MoveMeterChange {
    /// Meter change to move.
    pub id: MeterChangeId,
    /// New musical position.
    pub position: BeatTick,
}

/// Changes one existing positioned meter value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetMeterChangeValue {
    /// Meter change to edit.
    pub id: MeterChangeId,
    /// Beats in one measure.
    pub numerator: u8,
    /// Beat-note denominator.
    pub denominator: u8,
}

/// Deletes one existing non-origin meter change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DeleteMeterChange {
    /// Meter change to delete.
    pub id: MeterChangeId,
}

/// Changes one audio clip's non-destructive time-stretch behavior.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetClipStretch {
    /// Audio clip to edit.
    pub clip_id: ClipId,
    /// Stretch algorithm/behavior selection.
    pub mode: StretchMode,
    /// Positive duration factor used when `mode` is `Rate`; 1.0 is unchanged.
    pub factor: f64,
}

/// Changes one audio clip's pitch without changing its duration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetClipPitch {
    /// Audio clip to edit.
    pub clip: ClipId,
    /// Pitch offset in semitones, including fractional cents, in the range -24..=24.
    pub semitones: f64,
}

/// Enables or disables repetition of one clip's source content.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetClipLoop {
    /// Clip to edit.
    pub clip: ClipId,
    /// Whether the source repeats across the timeline extent.
    pub looped: bool,
}

/// v2 §3.2: planned MIDI note insertion.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AddNotes {
    /// MIDI clip to edit.
    pub clip: ClipId,
    /// Notes to add.
    pub notes: Vec<Note>,
}

/// Phase 4: delete MIDI notes by exact value match.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeleteNotes {
    /// MIDI clip to edit.
    pub clip: ClipId,
    /// Notes to remove. Each value removes one matching note.
    pub notes: Vec<Note>,
}

/// Phase 4: move MIDI notes by exact value match.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MoveNotes {
    /// MIDI clip to edit.
    pub clip: ClipId,
    /// Notes to replace.
    pub from: Vec<Note>,
    /// Replacement note-on position.
    pub start: BeatTick,
}

/// Phase 4: resize MIDI notes by exact value match.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ResizeNotes {
    /// MIDI clip to edit.
    pub clip: ClipId,
    /// Notes to replace.
    pub from: Vec<Note>,
    /// Replacement duration.
    pub len: BeatTick,
}

/// Phase 4: change MIDI velocity by exact value match.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetNoteVelocity {
    /// MIDI clip to edit.
    pub clip: ClipId,
    /// Notes to replace.
    pub from: Vec<Note>,
    /// Replacement velocity.
    pub velocity: u8,
}

/// Adds controller and expression events to one MIDI clip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AddMidiEvents {
    /// MIDI clip to edit.
    pub clip: ClipId,
    /// Events to add.
    pub events: Vec<MidiEvent>,
}

/// Deletes controller and expression events by their current indices.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeleteMidiEvents {
    /// MIDI clip to edit.
    pub clip: ClipId,
    /// Unique event indices to delete.
    pub indices: Vec<usize>,
}

/// Moves controller and expression events by a signed musical-tick delta.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MoveMidiEvents {
    /// MIDI clip to edit.
    pub clip: ClipId,
    /// Unique event indices to move.
    pub indices: Vec<usize>,
    /// Signed relative movement in musical ticks.
    pub delta_ticks: i64,
}

/// Changes the editable numeric value of one controller or expression event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetMidiEventValue {
    /// MIDI clip to edit.
    pub clip: ClipId,
    /// Event index to update.
    pub index: usize,
    /// New typed value; pitch bend accepts 0..=16383 and other kinds 0..=127.
    pub value: u16,
}

/// Inserts one plug-in instance at a chain slot.
/// CommandBus rejects a second instrument using built-in and host-resolved roles.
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

/// Removes one instance owned by a track without replacing the surviving chain.
/// Sends referring to this instance must be removed explicitly first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RemoveEffect {
    /// Track that owns the instance.
    pub track: TrackId,
    /// Exact instance to remove.
    pub instance: InstanceId,
}

/// v2 §3.2: planned effect parameter edit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetEffectParam {
    /// Effect instance.
    pub instance: InstanceId,
    /// Provider-defined parameter identifier.
    pub param_id: String,
    /// New provider-defined display-domain value.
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

/// ADR-0090: planned assignment of one media slot of a sample-playing instrument.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetPluginMedia {
    /// Effect instance that plays the media.
    pub instance: InstanceId,
    /// Zero-based slot, meaning one pad for a drum kit or one zone for a sampler.
    pub slot: u32,
    /// Media to play, or `None` to empty the slot.
    pub media: Option<MediaId>,
}

/// v2 §3.2: planned preset load.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LoadPluginPreset {
    /// Effect instance.
    pub instance: InstanceId,
    /// Provider-defined preset reference.
    pub preset_ref: String,
    /// Whether this authoritative captured state supersedes persisted parameter
    /// overrides. This is reserved for the CommandBus maintenance capture path;
    /// ordinary user preset loads retain their existing override semantics.
    #[serde(default, skip_serializing_if = "is_false")]
    pub clear_parameter_overrides: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Replaces a chain, rejecting multiple built-in or host-resolved instruments.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReplacePluginChain {
    /// Track whose chain would be replaced.
    pub track: TrackId,
    /// Provider-defined plugin identifiers in new order.
    pub plugin_ids: Vec<String>,
}

/// Reorders a track's existing plug-in instances without replacing their state.
///
/// `instances` must contain every current effect instance on `track` exactly once.
/// The command moves the persisted instances as a whole, preserving parameters,
/// captured state references, bypass state, automation targets, and bus endpoints.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReorderPluginChain {
    /// Track whose current chain is being reordered.
    pub track: TrackId,
    /// Current effect instance identifiers in the requested order.
    pub instances: Vec<InstanceId>,
}

/// v2 §3.2: planned automation point insertion.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AddAutomationPoint {
    /// Stable provider-defined target reference, including `track:<uuid>:fader` and
    /// `track:<uuid>:pan` for native track parameters.
    pub target: String,
    /// Explicit timeline placement.
    pub at: ClipPlacement,
    /// Parameter value.
    pub value: f64,
    /// Segment shape beginning at the inserted point. Omission means linear.
    #[serde(default)]
    pub curve: Option<CurveShape>,
}

/// Updates one automation point using its expected prior value as a stale-edit fence.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UpdateAutomationPoint {
    /// Stable provider-defined target reference.
    pub target: String,
    /// Point index in the current lane ordering.
    pub point_index: usize,
    /// Exact point value expected at `point_index` before this command.
    pub expected: AutomationPoint,
    /// New timeline placement, in the lane's existing timebase.
    pub at: ClipPlacement,
    /// New display-domain parameter value.
    pub value: f64,
}

/// Deletes one automation point using its expected prior value as a stale-edit fence.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeleteAutomationPoint {
    /// Stable provider-defined target reference.
    pub target: String,
    /// Point index in the current lane ordering.
    pub point_index: usize,
    /// Exact point value expected at `point_index` before this command.
    pub expected: AutomationPoint,
}

/// v2 §3.2: planned automation curve replacement.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetAutomationCurve {
    /// Stable provider-defined target reference, including `track:<uuid>:fader` and
    /// `track:<uuid>:pan` for native track parameters.
    pub target: String,
    /// Point whose outgoing segment receives the shape.
    pub point_index: usize,
    /// Optional exact point snapshot required before changing its outgoing curve.
    #[serde(default)]
    pub expected: Option<AutomationPoint>,
    /// New outgoing segment shape.
    pub curve: CurveShape,
}

/// v2 §3.2: planned destructive automation clear.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ClearAutomation {
    /// Stable provider-defined target reference, including `track:<uuid>:fader` and
    /// `track:<uuid>:pan` for native track parameters.
    pub target: String,
    /// Optional explicit range duration.
    pub range: Option<DurationValue>,
}

/// Adds or replaces one source-to-bus send.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UpsertSend {
    /// Source audio, MIDI, or bus track.
    pub source: TrackId,
    /// Destination bus track.
    pub destination: TrackId,
    /// Send gain.
    pub gain: Db,
    /// Whether the route is active.
    pub enabled: bool,
    /// Whether the signal is tapped before source fader and mute.
    #[serde(default)]
    pub pre_fader: bool,
    /// Optional source plugin output bus.
    #[serde(default)]
    pub source_output: Option<PluginBusPort>,
    /// Optional destination plugin input bus.
    #[serde(default)]
    pub destination_input: Option<PluginBusPort>,
}

/// Removes one source-to-bus send.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RemoveSend {
    /// Source audio track.
    pub source: TrackId,
    /// Destination bus track.
    pub destination: TrackId,
}

/// Phase 3.5: add or update one first-class creative intent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetCreativeIntent {
    /// Stable intent identifier.
    pub intent: CreativeIntentId,
    /// Project, track, or section scope.
    pub scope: IntentScope,
    /// Untrusted intent statement stored as data.
    pub statement: IntentStatement,
    /// Derived preference-log cache. Rebuildable from History; never policy input.
    #[serde(default)]
    pub preference_log: Vec<PreferenceEvent>,
}

/// Phase 4: update the internal semantic vector reference for one creative intent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetCreativeIntentVector {
    /// Existing creative intent identifier.
    pub intent: CreativeIntentId,
    /// Internal vector blob reference, or `None` to clear it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vector: Option<StateBlobRef>,
}

/// Duplicate a clip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DuplicateClip {
    /// ID of the clip to duplicate.
    pub source_clip_id: ClipId,
    /// ID of the new duplicated clip.
    pub new_clip_id: ClipId,
    /// Track to place the new clip on.
    pub target_track_id: TrackId,
    /// Position to place the new clip.
    pub at: ClipPlacement,
}

/// Set clip muted attribute.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetClipMuted {
    /// ID of the clip to mute/unmute.
    pub clip_id: ClipId,
    /// Whether the clip should be muted.
    pub muted: bool,
}

/// Set clip color attribute.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetClipColor {
    /// ID of the clip.
    pub clip_id: ClipId,
    /// Optional color code.
    pub color: Option<String>,
}

/// Add a marker to the project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AddMarker {
    /// Unique ID of the marker.
    pub marker_id: MarkerId,
    /// Display name of the marker.
    pub name: String,
    /// Timeline position of the marker.
    pub position: ClipPlacement,
}

/// Move an existing marker.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MoveMarker {
    /// ID of the marker to move.
    pub marker_id: MarkerId,
    /// New timeline position of the marker.
    pub position: ClipPlacement,
}

/// Rename an existing marker.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RenameMarker {
    /// ID of the marker to rename.
    pub marker_id: MarkerId,
    /// New display name of the marker.
    pub name: String,
}

/// Delete a marker from the project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeleteMarker {
    /// ID of the marker to delete.
    pub marker_id: MarkerId,
}

/// Quantize MIDI notes in a clip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct QuantizeNotes {
    /// Clip ID containing the notes.
    pub clip_id: ClipId,
    /// List of notes to quantize.
    pub note_ids: Vec<Note>,
    /// Grid tick resolution.
    #[schemars(with = "i64", range(min = 1))]
    pub grid: BeatTick,
    /// Strength of quantization between 0.0 and 1.0.
    #[schemars(range(min = 0.0, max = 1.0))]
    pub strength: f32,
    /// Delay of odd grid points as a fraction of half a grid interval (0 to 1).
    #[serde(default)]
    #[schemars(range(min = 0.0, max = 1.0))]
    pub swing: f32,
    /// Quantize note ends as well as starts.
    #[serde(default)]
    pub quantize_end: bool,
}

/// Transpose MIDI notes in a clip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TransposeNotes {
    /// Clip ID containing the notes.
    pub clip_id: ClipId,
    /// List of notes to transpose.
    pub note_ids: Vec<Note>,
    /// Number of semitones to shift.
    pub semitones: i32,
}

/// Humanize MIDI notes in a clip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HumanizeNotes {
    /// Clip ID containing the notes.
    pub clip_id: ClipId,
    /// List of notes to humanize.
    pub note_ids: Vec<Note>,
    /// Timing deviation range.
    pub timing_range: f32,
    /// Velocity deviation range.
    pub velocity_range: f32,
    /// Random seed.
    pub seed: u64,
}

/// Apply legato to MIDI notes in a clip.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct LegatoNotes {
    /// Clip ID containing the notes.
    pub clip_id: ClipId,
    /// List of notes to legato.
    pub note_ids: Vec<Note>,
}

/// Set clip reversed attribute.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SetClipReversed {
    /// ID of the clip to reverse.
    pub clip_id: ClipId,
    /// Whether the clip should be reversed.
    pub reversed: bool,
}

/// Add a chord event, or replace the event with the same ID (move, resize or re-spell).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UpsertChord {
    /// Complete chord event. Must not overlap another chord on the chord track.
    pub chord: ChordEvent,
}

/// Delete one chord event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeleteChord {
    /// ID of the chord to delete.
    pub chord_id: ChordId,
}

/// Replace a musical range of the chord track with a new progression.
///
/// Every existing chord that overlaps `[start, end)` is removed, then `chords` are
/// inserted. Each new chord must lie within the range. Existing chords that only partly
/// overlap the range are removed whole, so callers that want to keep their outer parts
/// should re-insert them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ReplaceChords {
    /// Inclusive musical range start.
    #[schemars(with = "i64", range(min = 0))]
    pub start: BeatTick,
    /// Exclusive musical range end.
    #[schemars(with = "i64", range(min = 1))]
    pub end: BeatTick,
    /// New chord events, each inside the range and non-overlapping.
    pub chords: Vec<ChordEvent>,
}

/// Add a key signature, or replace the one with the same ID.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UpsertKeySignature {
    /// Complete key signature. Its position must be unique.
    pub key: KeySignature,
}

/// Delete one key signature.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct DeleteKeySignature {
    /// ID of the key signature to delete.
    pub key_id: KeySignatureId,
}

/// Conform MIDI notes to the project harmony (key signatures and chord track).
///
/// Each note is evaluated at its absolute timeline position. Notes with no applicable
/// harmony are left unchanged. Timing, length and velocity never change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ConformNotes {
    /// Clip ID containing the notes.
    pub clip_id: ClipId,
    /// Notes to conform, by exact value.
    pub note_ids: Vec<Note>,
    /// Conforming rule.
    pub mode: HarmonyFollowMode,
    /// Root the material was written over, used by `parallel`. Defaults to the key tonic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 11))]
    pub reference_root: Option<u8>,
}

/// v3 §3.2: the shared human/AI editing language.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub enum Command {
    /// Register an imported media asset.
    AddMediaAsset(AddMediaAsset),
    /// Record a Service-resolved media storage transition.
    SetMediaStorage(SetMediaStorage),
    /// Add an empty track.
    AddTrack(AddTrack),
    /// Create a group and its bus.
    CreateTrackGroup(CreateTrackGroup),
    /// Remove a group.
    UngroupTracks(UngroupTracks),
    /// Set group visibility.
    SetTrackGroupCollapsed(SetTrackGroupCollapsed),
    /// Duplicate a selection atomically.
    DuplicateTracks(DuplicateTracks),
    /// Reorder a track.
    ReorderTrack(ReorderTrack),
    /// Delete a track.
    DeleteTrack(DeleteTrack),
    /// Rename a track.
    RenameTrack(RenameTrack),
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
    /// Set or clear a paired overlap crossfade.
    SetCrossfade(SetCrossfade),
    /// Set clip gain.
    SetClipGain(SetClipGain),
    /// Change clip placement timebase.
    SetClipTimebase(SetClipTimebase),
    /// Delete a clip.
    DeleteClip(DeleteClip),
    /// Planned tempo edit.
    SetTempo(SetTempo),
    /// Set the project cycle playback range.
    SetLoopRegion(SetLoopRegion),
    /// Add a positioned tempo change.
    AddTempoChange(AddTempoChange),
    /// Move a positioned tempo change.
    MoveTempoChange(MoveTempoChange),
    /// Set one positioned tempo BPM.
    SetTempoChangeBpm(SetTempoChangeBpm),
    /// Delete a positioned tempo change.
    DeleteTempoChange(DeleteTempoChange),
    /// Set the meter at musical origin.
    SetTimeSignature(SetTimeSignature),
    /// Add a positioned meter change.
    AddMeterChange(AddMeterChange),
    /// Move a positioned meter change.
    MoveMeterChange(MoveMeterChange),
    /// Set one positioned meter value.
    SetMeterChangeValue(SetMeterChangeValue),
    /// Delete a positioned meter change.
    DeleteMeterChange(DeleteMeterChange),
    /// Set an audio clip stretch mode and factor.
    SetClipStretch(SetClipStretch),
    /// Set an audio clip pitch offset.
    SetClipPitch(SetClipPitch),
    /// Set clip source looping.
    SetClipLoop(SetClipLoop),
    /// Planned MIDI note edit.
    AddNotes(AddNotes),
    /// Delete MIDI notes.
    DeleteNotes(DeleteNotes),
    /// Move MIDI notes.
    MoveNotes(MoveNotes),
    /// Resize MIDI notes.
    ResizeNotes(ResizeNotes),
    /// Set MIDI note velocity.
    SetNoteVelocity(SetNoteVelocity),
    /// Add MIDI controller or expression events.
    AddMidiEvents(AddMidiEvents),
    /// Delete MIDI controller or expression events.
    DeleteMidiEvents(DeleteMidiEvents),
    /// Move MIDI controller or expression events.
    MoveMidiEvents(MoveMidiEvents),
    /// Set one MIDI controller or expression event value.
    SetMidiEventValue(SetMidiEventValue),
    /// Planned effect insertion.
    InsertEffect(InsertEffect),
    /// Remove one instance and orphan only its automation.
    RemoveEffect(RemoveEffect),
    /// Planned effect parameter edit.
    SetEffectParam(SetEffectParam),
    /// Planned effect enable edit.
    SetEffectEnabled(SetEffectEnabled),
    /// Planned plug-in media slot assignment.
    SetPluginMedia(SetPluginMedia),
    /// Planned preset load.
    LoadPluginPreset(LoadPluginPreset),
    /// Planned chain replacement.
    ReplacePluginChain(ReplacePluginChain),
    /// Reorder existing chain instances without replacing them.
    ReorderPluginChain(ReorderPluginChain),
    /// Planned automation point edit.
    AddAutomationPoint(AddAutomationPoint),
    /// Update one existing automation point.
    UpdateAutomationPoint(UpdateAutomationPoint),
    /// Delete one existing automation point.
    DeleteAutomationPoint(DeleteAutomationPoint),
    /// Planned automation curve replacement.
    SetAutomationCurve(SetAutomationCurve),
    /// Planned automation clear.
    ClearAutomation(ClearAutomation),
    /// Add or replace a mixer send.
    UpsertSend(UpsertSend),
    /// Remove a mixer send.
    RemoveSend(RemoveSend),
    /// Add or update a creative intent.
    SetCreativeIntent(SetCreativeIntent),
    /// Update a creative intent's semantic vector reference.
    SetCreativeIntentVector(SetCreativeIntentVector),
    /// Duplicate a clip.
    DuplicateClip(DuplicateClip),
    /// Set a clip muted.
    SetClipMuted(SetClipMuted),
    /// Set a clip color.
    SetClipColor(SetClipColor),
    /// Add a marker.
    AddMarker(AddMarker),
    /// Move a marker.
    MoveMarker(MoveMarker),
    /// Rename a marker.
    RenameMarker(RenameMarker),
    /// Delete a marker.
    DeleteMarker(DeleteMarker),
    /// Quantize MIDI notes in a clip.
    QuantizeNotes(QuantizeNotes),
    /// Transpose MIDI notes in a clip.
    TransposeNotes(TransposeNotes),
    /// Humanize MIDI notes in a clip.
    HumanizeNotes(HumanizeNotes),
    /// Legato MIDI notes in a clip.
    LegatoNotes(LegatoNotes),
    /// Set a clip reversed.
    SetClipReversed(SetClipReversed),
    /// Add or replace one chord event.
    UpsertChord(UpsertChord),
    /// Delete one chord event.
    DeleteChord(DeleteChord),
    /// Replace a range of the chord track.
    ReplaceChords(ReplaceChords),
    /// Add or replace one key signature.
    UpsertKeySignature(UpsertKeySignature),
    /// Delete one key signature.
    DeleteKeySignature(DeleteKeySignature),
    /// Conform MIDI notes to the project harmony.
    ConformNotes(ConformNotes),
}

#[allow(dead_code)]
#[derive(JsonSchema)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
enum PublishedCommandSchema {
    AddMediaAsset(AddMediaAsset),
    SetMediaStorage(SetMediaStorage),
    AddTrack(AddTrack),
    CreateTrackGroup(CreateTrackGroup),
    UngroupTracks(UngroupTracks),
    SetTrackGroupCollapsed(SetTrackGroupCollapsed),
    /// Duplicate a selection atomically.
    DuplicateTracks(DuplicateTracks),
    ReorderTrack(ReorderTrack),
    DeleteTrack(DeleteTrack),
    RenameTrack(RenameTrack),
    SetTrackParam(SetTrackParam),
    AddClip(AddClip),
    MoveClip(MoveClip),
    SplitClip(SplitClip),
    TrimClip(TrimClip),
    SetFade(SetFade),
    SetCrossfade(SetCrossfade),
    SetClipGain(SetClipGain),
    SetClipTimebase(SetClipTimebase),
    DeleteClip(DeleteClip),
    SetTempo(SetTempo),
    SetLoopRegion(SetLoopRegion),
    AddTempoChange(AddTempoChange),
    MoveTempoChange(MoveTempoChange),
    SetTempoChangeBpm(SetTempoChangeBpm),
    DeleteTempoChange(DeleteTempoChange),
    SetTimeSignature(SetTimeSignature),
    AddMeterChange(AddMeterChange),
    MoveMeterChange(MoveMeterChange),
    SetMeterChangeValue(SetMeterChangeValue),
    DeleteMeterChange(DeleteMeterChange),
    SetClipStretch(SetClipStretch),
    SetClipPitch(SetClipPitch),
    SetClipLoop(SetClipLoop),
    AddNotes(AddNotes),
    DeleteNotes(DeleteNotes),
    MoveNotes(MoveNotes),
    ResizeNotes(ResizeNotes),
    SetNoteVelocity(SetNoteVelocity),
    AddMidiEvents(AddMidiEvents),
    DeleteMidiEvents(DeleteMidiEvents),
    MoveMidiEvents(MoveMidiEvents),
    SetMidiEventValue(SetMidiEventValue),
    InsertEffect(InsertEffect),
    /// Remove one instance and orphan only its automation.
    RemoveEffect(RemoveEffect),
    SetEffectParam(SetEffectParam),
    SetEffectEnabled(SetEffectEnabled),
    SetPluginMedia(SetPluginMedia),
    LoadPluginPreset(LoadPluginPreset),
    ReplacePluginChain(ReplacePluginChain),
    ReorderPluginChain(ReorderPluginChain),
    AddAutomationPoint(AddAutomationPoint),
    UpdateAutomationPoint(UpdateAutomationPoint),
    DeleteAutomationPoint(DeleteAutomationPoint),
    SetAutomationCurve(SetAutomationCurve),
    ClearAutomation(ClearAutomation),
    UpsertSend(UpsertSend),
    RemoveSend(RemoveSend),
    SetCreativeIntent(SetCreativeIntent),
    SetCreativeIntentVector(SetCreativeIntentVector),
    DuplicateClip(DuplicateClip),
    SetClipMuted(SetClipMuted),
    SetClipColor(SetClipColor),
    AddMarker(AddMarker),
    MoveMarker(MoveMarker),
    RenameMarker(RenameMarker),
    DeleteMarker(DeleteMarker),
    QuantizeNotes(QuantizeNotes),
    TransposeNotes(TransposeNotes),
    HumanizeNotes(HumanizeNotes),
    LegatoNotes(LegatoNotes),
    SetClipReversed(SetClipReversed),
    UpsertChord(UpsertChord),
    DeleteChord(DeleteChord),
    ReplaceChords(ReplaceChords),
    UpsertKeySignature(UpsertKeySignature),
    DeleteKeySignature(DeleteKeySignature),
    ConformNotes(ConformNotes),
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
    /// One effect instance.
    Effect(InstanceId),
    /// One point in an automation lane, addressed by its pre-edit index.
    AutomationPoint {
        /// Stable lane identifier.
        lane: AutomationLaneId,
        /// Point's index before the command is applied.
        index: usize,
    },
    /// One creative intent.
    CreativeIntent(CreativeIntentId),
    /// One marker.
    Marker(MarkerId),
    /// One positioned tempo change.
    TempoChange(TempoChangeId),
    /// One positioned meter change.
    MeterChange(MeterChangeId),
    /// One chord event on the chord track.
    Chord(ChordId),
    /// One key signature.
    KeySignature(KeySignatureId),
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
    /// All persisted output groups.
    TrackGroups(Vec<crate::TrackOutputGroup>),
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
    /// Constant project tempo in beats per minute.
    Tempo(f64),
    /// Complete project tempo map.
    TempoMap(TempoMap),
    /// Complete project meter map.
    MeterMap(MeterMap),
    /// Project cycle playback range.
    LoopRegion(crate::LoopRegion),
    /// Clip placement.
    Placement(ClipPlacement),
    /// Complete MIDI note list for one clip.
    Notes(Vec<Note>),
    /// Complete MIDI controller and expression event list for one clip.
    MidiEvents(Vec<MidiEvent>),
    /// Full effect instance state.
    Effect(EffectInstance),
    /// Full ordered plug-in chain for one track.
    EffectChain(Vec<EffectInstance>),
    /// One mixer send route, including optional plugin bus endpoints.
    SendRoute(SendRoute),
    /// One effect parameter value.
    EffectParam(f64),
    /// One automation point including its outgoing curve shape.
    AutomationPoint(AutomationPoint),
    /// Full creative-intent state.
    CreativeIntent(CreativeIntent),
    /// One marker.
    Marker(Marker),
    /// One chord event.
    Chord(ChordEvent),
    /// One key signature.
    KeySignature(KeySignature),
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

/// v3 §4: policy-visible size and informational removal summary.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiffImpact {
    affected_entities: usize,
    /// Removed entities (including trims to zero length); not an approval input.
    destructive_effects: usize,
}

impl DiffImpact {
    /// Returns the number of entities materially affected by the result.
    pub const fn affected_entities(self) -> usize {
        self.affected_entities
    }

    /// Returns the number of removed entities, including trims to zero length.
    /// This informational count does not determine permissions or confirmation.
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

    /// Concatenates diffs in order: changes are chained and impacts are summed.
    pub fn concat(diffs: impl IntoIterator<Item = Self>) -> Self {
        let mut combined = Self::empty();
        for diff in diffs {
            combined.append(diff);
        }
        combined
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
        // Permission checks must describe the operation being applied by this
        // history move, not the original command. In particular, undoing a
        // deletion restores state while undoing an addition removes it.
        reversed.impact.destructive_effects = reversed
            .changes
            .iter()
            .filter(|change| is_destructive_history_change(change))
            .count();
        reversed
    }
}

fn is_destructive_history_change(change: &DiffChange) -> bool {
    match (change.target, change.operation) {
        (
            DiffTarget::Track(_)
            | DiffTarget::Clip(_)
            | DiffTarget::AutomationPoint { .. }
            | DiffTarget::Marker(_),
            DiffOperation::Delete,
        ) => true,
        (DiffTarget::Clip(_), DiffOperation::Trim) => match change.after.as_ref() {
            Some(DiffValue::Clip(state)) => match state.clip.extent {
                ClipExtent::Musical { len } => len == BeatTick::ZERO,
                ClipExtent::Samples { len } => len == 0,
            },
            _ => false,
        },
        _ => false,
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
impl_command!(CreateTrackGroup, CreateTrackGroup, CreateTrackGroup);
impl_command!(UngroupTracks, UngroupTracks, UngroupTracks);
impl_command!(
    SetTrackGroupCollapsed,
    SetTrackGroupCollapsed,
    SetTrackGroupCollapsed
);
impl_command!(DuplicateTracks, DuplicateTracks, DuplicateTracks);
impl_command!(AddMediaAsset, AddMediaAsset, AddMediaAsset);
impl_command!(SetMediaStorage, SetMediaStorage, SetMediaStorage);
impl_command!(DeleteTrack, DeleteTrack, DeleteTrack);
impl_command!(RenameTrack, RenameTrack, RenameTrack);
impl_command!(SetTrackParam, SetTrackParam, SetTrackParam);
impl_command!(AddClip, AddClip, AddClip);
impl_command!(MoveClip, MoveClip, MoveClip);
impl_command!(SplitClip, SplitClip, SplitClip);
impl_command!(TrimClip, TrimClip, TrimClip);
impl_command!(SetFade, SetFade, SetFade);
impl_command!(SetCrossfade, SetCrossfade, SetCrossfade);
impl_command!(SetClipGain, SetClipGain, SetClipGain);
impl_command!(SetClipTimebase, SetClipTimebase, SetClipTimebase);
impl_command!(DeleteClip, DeleteClip, DeleteClip);
impl_command!(SetTempo, SetTempo, SetTempo);
impl_command!(SetLoopRegion, SetLoopRegion, SetLoopRegion);
impl_command!(AddTempoChange, AddTempoChange, AddTempoChange);
impl_command!(MoveTempoChange, MoveTempoChange, MoveTempoChange);
impl_command!(SetTempoChangeBpm, SetTempoChangeBpm, SetTempoChangeBpm);
impl_command!(DeleteTempoChange, DeleteTempoChange, DeleteTempoChange);
impl_command!(SetTimeSignature, SetTimeSignature, SetTimeSignature);
impl_command!(AddMeterChange, AddMeterChange, AddMeterChange);
impl_command!(MoveMeterChange, MoveMeterChange, MoveMeterChange);
impl_command!(
    SetMeterChangeValue,
    SetMeterChangeValue,
    SetMeterChangeValue
);
impl_command!(DeleteMeterChange, DeleteMeterChange, DeleteMeterChange);
impl_command!(SetClipStretch, SetClipStretch, SetClipStretch);
impl_command!(SetClipPitch, SetClipPitch, SetClipPitch);
impl_command!(SetClipLoop, SetClipLoop, SetClipLoop);
impl_command!(AddNotes, AddNotes, AddNotes);
impl_command!(DeleteNotes, DeleteNotes, DeleteNotes);
impl_command!(MoveNotes, MoveNotes, MoveNotes);
impl_command!(ResizeNotes, ResizeNotes, ResizeNotes);
impl_command!(SetNoteVelocity, SetNoteVelocity, SetNoteVelocity);
impl_command!(AddMidiEvents, AddMidiEvents, AddMidiEvents);
impl_command!(DeleteMidiEvents, DeleteMidiEvents, DeleteMidiEvents);
impl_command!(MoveMidiEvents, MoveMidiEvents, MoveMidiEvents);
impl_command!(SetMidiEventValue, SetMidiEventValue, SetMidiEventValue);
impl_command!(InsertEffect, InsertEffect, InsertEffect);
impl_command!(RemoveEffect, RemoveEffect, RemoveEffect);
impl_command!(SetEffectParam, SetEffectParam, SetEffectParam);
impl_command!(SetEffectEnabled, SetEffectEnabled, SetEffectEnabled);
impl_command!(SetPluginMedia, SetPluginMedia, SetPluginMedia);
impl_command!(LoadPluginPreset, LoadPluginPreset, LoadPluginPreset);
impl_command!(ReplacePluginChain, ReplacePluginChain, ReplacePluginChain);
impl_command!(ReorderPluginChain, ReorderPluginChain, ReorderPluginChain);
impl_command!(AddAutomationPoint, AddAutomationPoint, AddAutomationPoint);
impl_command!(
    UpdateAutomationPoint,
    UpdateAutomationPoint,
    UpdateAutomationPoint
);
impl_command!(
    DeleteAutomationPoint,
    DeleteAutomationPoint,
    DeleteAutomationPoint
);
impl_command!(SetAutomationCurve, SetAutomationCurve, SetAutomationCurve);
impl_command!(ClearAutomation, ClearAutomation, ClearAutomation);
impl_command!(UpsertSend, UpsertSend, UpsertSend);
impl_command!(RemoveSend, RemoveSend, RemoveSend);
impl_command!(SetCreativeIntent, SetCreativeIntent, SetCreativeIntent);
impl_command!(
    SetCreativeIntentVector,
    SetCreativeIntentVector,
    SetCreativeIntentVector
);
impl_command!(DuplicateClip, DuplicateClip, DuplicateClip);
impl_command!(SetClipMuted, SetClipMuted, SetClipMuted);
impl_command!(SetClipColor, SetClipColor, SetClipColor);
impl_command!(AddMarker, AddMarker, AddMarker);
impl_command!(MoveMarker, MoveMarker, MoveMarker);
impl_command!(RenameMarker, RenameMarker, RenameMarker);
impl_command!(DeleteMarker, DeleteMarker, DeleteMarker);
impl_command!(QuantizeNotes, QuantizeNotes, QuantizeNotes);
impl_command!(TransposeNotes, TransposeNotes, TransposeNotes);
impl_command!(HumanizeNotes, HumanizeNotes, HumanizeNotes);
impl_command!(LegatoNotes, LegatoNotes, LegatoNotes);
impl_command!(SetClipReversed, SetClipReversed, SetClipReversed);
impl_command!(UpsertChord, UpsertChord, UpsertChord);
impl_command!(DeleteChord, DeleteChord, DeleteChord);
impl_command!(ReplaceChords, ReplaceChords, ReplaceChords);
impl_command!(UpsertKeySignature, UpsertKeySignature, UpsertKeySignature);
impl_command!(DeleteKeySignature, DeleteKeySignature, DeleteKeySignature);
impl_command!(ConformNotes, ConformNotes, ConformNotes);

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

struct SimpleRng {
    state: u64,
}

impl SimpleRng {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_f64(&mut self) -> f64 {
        self.state = self.state.wrapping_mul(1664525).wrapping_add(1013904223);
        (self.state as f64) / (u64::MAX as f64)
    }

    fn next_bilateral(&mut self) -> f64 {
        self.next_f64() * 2.0 - 1.0
    }
}

pub(crate) fn apply_command(command: &Command, project: &mut Project) -> Result<(), CommandError> {
    validate_command(command, project)?;
    match command {
        Command::AddMediaAsset(command) => {
            project.pool_mut().push(command.asset.clone());
        }
        Command::SetMediaStorage(command) => {
            let asset = project
                .media_asset_mut(command.media)
                .ok_or(CommandError::MediaNotFound(command.media))?;
            asset.set_storage_mode(command.storage_mode);
            asset.set_original_ref(command.original_ref.clone());
        }
        Command::SetTempo(command) => {
            if command.at.is_some() {
                return Err(CommandError::TempoAnchorUnsupported);
            }
            let tempo_map = project.meta().tempo_map().set_initial_bpm(command.bpm)?;
            project.meta_mut().set_tempo_map(tempo_map)?;
        }
        Command::SetLoopRegion(command) => {
            project.set_loop_region(crate::LoopRegion::new(
                command.enabled,
                command.start_sample,
                command.end_sample,
            )?);
        }
        Command::AddTempoChange(command) => {
            let tempo_map =
                project
                    .meta()
                    .tempo_map()
                    .add_change(command.id, command.position, command.bpm)?;
            project.meta_mut().set_tempo_map(tempo_map)?;
        }
        Command::MoveTempoChange(command) => {
            let tempo_map = project
                .meta()
                .tempo_map()
                .move_change(command.id, command.position)?;
            project.meta_mut().set_tempo_map(tempo_map)?;
        }
        Command::SetTempoChangeBpm(command) => {
            let tempo_map = project
                .meta()
                .tempo_map()
                .set_change_bpm(command.id, command.bpm)?;
            project.meta_mut().set_tempo_map(tempo_map)?;
        }
        Command::DeleteTempoChange(command) => {
            let tempo_map = project.meta().tempo_map().delete_change(command.id)?;
            project.meta_mut().set_tempo_map(tempo_map)?;
        }
        Command::SetTimeSignature(command) => {
            let signature = TimeSignature::new(command.numerator, command.denominator)?;
            let meter_map = project.meta().meter_map().set_initial(signature)?;
            project.meta_mut().set_meter_map(meter_map)?;
        }
        Command::AddMeterChange(command) => {
            let signature = TimeSignature::new(command.numerator, command.denominator)?;
            let meter_map =
                project
                    .meta()
                    .meter_map()
                    .add_change(command.id, command.position, signature)?;
            project.meta_mut().set_meter_map(meter_map)?;
        }
        Command::MoveMeterChange(command) => {
            let meter_map = project
                .meta()
                .meter_map()
                .move_change(command.id, command.position)?;
            project.meta_mut().set_meter_map(meter_map)?;
        }
        Command::SetMeterChangeValue(command) => {
            let signature = TimeSignature::new(command.numerator, command.denominator)?;
            let meter_map = project
                .meta()
                .meter_map()
                .set_change_value(command.id, signature)?;
            project.meta_mut().set_meter_map(meter_map)?;
        }
        Command::DeleteMeterChange(command) => {
            let meter_map = project.meta().meter_map().delete_change(command.id)?;
            project.meta_mut().set_meter_map(meter_map)?;
        }
        Command::CreateTrackGroup(command) => {
            project
                .tracks_mut()
                .push(Track::new(command.bus, TrackKind::Bus, &command.name));
            project.track_groups_mut().push(crate::TrackOutputGroup {
                bus: command.bus,
                members: command.members.clone(),
                collapsed: false,
            });
        }
        Command::UngroupTracks(command) => {
            project
                .track_groups_mut()
                .retain(|group| group.bus != command.bus);
            project
                .tracks_mut()
                .retain(|track| track.id() != command.bus);
            project
                .mixer_mut()
                .sends_mut()
                .retain(|route| route.source != command.bus && route.destination != command.bus);
        }
        Command::SetTrackGroupCollapsed(command) => {
            let group = project
                .track_groups_mut()
                .iter_mut()
                .find(|group| group.bus == command.bus)
                .ok_or(CommandError::InvalidTrackGroup)?;
            group.collapsed = command.collapsed;
        }
        Command::DuplicateTracks(command) => project.duplicate_tracks(command)?,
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
            project.mixer_mut().sends_mut().retain(|route| {
                route.source != command.track && route.destination != command.track
            });
            if project.mixer().master_track() == Some(command.track) {
                project.mixer_mut().set_master_track(None);
            }
        }
        Command::ReorderTrack(command) => {
            let index = project
                .tracks()
                .iter()
                .position(|track| track.id() == command.track)
                .ok_or(CommandError::TrackNotFound(command.track))?;
            if command.to_index >= project.tracks().len() {
                return Err(CommandError::TrackIndexOutOfBounds {
                    index: command.to_index,
                    count: project.tracks().len(),
                });
            }
            let track = project.tracks_mut().remove(index);
            project.tracks_mut().insert(command.to_index, track);
        }
        Command::RenameTrack(command) => {
            project
                .track_mut(command.track)
                .ok_or(CommandError::TrackNotFound(command.track))?
                .set_name(command.name.clone());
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
                TrackParam::PitchBendRange(value) => track.set_pitch_bend_range(value),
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
        Command::SetCrossfade(command) => {
            let fade = if duration_is_zero(command.len) {
                None
            } else {
                Some(Fade::new(command.len, command.curve)?)
            };
            let track = project
                .track_mut(command.track)
                .ok_or(CommandError::TrackNotFound(command.track))?;
            for clip in track.clips_mut() {
                if clip.id == command.left_clip {
                    clip.fades.fade_out = fade;
                } else if clip.id == command.right_clip {
                    clip.fades.fade_in = fade;
                }
            }
        }
        Command::SetClipGain(command) => {
            let (_, clip) = project
                .clip_mut(command.clip)
                .ok_or(CommandError::ClipNotFound(command.clip))?;
            clip.gain = command.gain;
        }
        Command::SetClipStretch(command) => {
            let track_id = project
                .clip(command.clip_id)
                .map_or(TrackId::from_uuid(Uuid::nil()), |(track, _)| track);
            let (_, clip) = project
                .clip_mut(command.clip_id)
                .ok_or(CommandError::ClipNotFound(command.clip_id))?;
            let ClipContent::Audio(audio) = &mut clip.content else {
                return Err(CommandError::IncompatibleTrack {
                    track: track_id,
                    kind: TrackKind::Midi,
                });
            };
            audio.stretch = match command.mode {
                StretchMode::Rate(_) => StretchMode::rate(command.factor)?,
                mode => mode,
            };
            match audio.stretch {
                StretchMode::None => clip.extent = ClipExtent::samples(audio.source_len)?,
                StretchMode::Rate(factor) => {
                    let length = (audio.source_len as f64 * factor).round();
                    if !length.is_finite() || length < 1.0 || length > i64::MAX as f64 {
                        return Err(TimeModelError::ArithmeticOverflow {
                            kind: "stretched clip extent",
                        }
                        .into());
                    }
                    clip.extent = ClipExtent::samples(length as i64)?;
                }
                StretchMode::FitMusicalLength => {}
            }
        }
        Command::SetClipPitch(command) => {
            let (_, clip) = project
                .clip_mut(command.clip)
                .ok_or(CommandError::ClipNotFound(command.clip))?;
            let ClipContent::Audio(audio) = &mut clip.content else {
                unreachable!("validated audio clip");
            };
            audio.pitch_semitones = command.semitones;
        }
        Command::SetClipLoop(command) => {
            let (_, clip) = project
                .clip_mut(command.clip)
                .ok_or(CommandError::ClipNotFound(command.clip))?;
            let ClipContent::Audio(audio) = &mut clip.content else {
                unreachable!("validated audio clip");
            };
            audio.looped = command.looped;
        }
        Command::SetClipTimebase(command) => {
            let tempo_map = project.meta().tempo_map().clone();
            let (_, clip) = project
                .clip_mut(command.clip)
                .ok_or(CommandError::ClipNotFound(command.clip))?;
            set_clip_timebase(clip, command.timebase, &tempo_map);
        }
        Command::AddNotes(command) => {
            midi_content_mut(project, command.clip)?
                .notes
                .extend(command.notes.iter().copied());
            sort_notes(midi_content_mut(project, command.clip)?);
        }
        Command::DeleteNotes(command) => {
            replace_notes(project, command.clip, &command.notes, |_| None)?;
        }
        Command::MoveNotes(command) => {
            replace_notes(project, command.clip, &command.from, |mut note| {
                note.start = command.start;
                Some(note)
            })?;
        }
        Command::ResizeNotes(command) => {
            replace_notes(project, command.clip, &command.from, |mut note| {
                note.len = command.len;
                Some(note)
            })?;
        }
        Command::SetNoteVelocity(command) => {
            replace_notes(project, command.clip, &command.from, |mut note| {
                note.velocity = command.velocity;
                Some(note)
            })?;
        }
        Command::AddMidiEvents(command) => {
            midi_content_mut(project, command.clip)?
                .events
                .extend(command.events.iter().copied());
            sort_midi_events(midi_content_mut(project, command.clip)?);
        }
        Command::DeleteMidiEvents(command) => {
            let midi = midi_content_mut(project, command.clip)?;
            let mut indices = command.indices.clone();
            indices.sort_unstable_by(|left, right| right.cmp(left));
            for index in indices {
                midi.events.remove(index);
            }
        }
        Command::MoveMidiEvents(command) => {
            let midi = midi_content_mut(project, command.clip)?;
            for &index in &command.indices {
                midi.events[index].at = midi.events[index].at.checked_add(command.delta_ticks)?;
            }
            sort_midi_events(midi);
        }
        Command::SetMidiEventValue(command) => {
            let midi = midi_content_mut(project, command.clip)?;
            midi.events[command.index].kind =
                midi.events[command.index].kind.with_value(command.value)?;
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
        Command::InsertEffect(command) => {
            let plugin_id = parse_plugin_id(&command.plugin_id)?;
            let track = project
                .track_mut(command.track)
                .ok_or(CommandError::TrackNotFound(command.track))?;
            if plugin_id.is_instrument()
                && track
                    .chain()
                    .iter()
                    .any(|effect| effect.plugin_id().is_instrument())
            {
                return Err(CommandError::MultipleInstruments(command.track));
            }
            let slot = next_effect_slot(command.track, track.chain());
            track.chain_mut().insert(
                command.at,
                EffectInstance::new(command.instance, plugin_id, slot, 0),
            );
        }
        Command::RemoveEffect(command) => {
            let track = project
                .track_mut(command.track)
                .ok_or(CommandError::TrackNotFound(command.track))?;
            track
                .chain_mut()
                .retain(|effect| effect.id() != command.instance);
            for track in project.tracks_mut() {
                for lane in track.automation_mut() {
                    if matches!(lane.target(), AutomationTarget::Plugin { instance_id, .. }
                        if *instance_id == command.instance)
                    {
                        lane.set_state(AutomationLaneState::OrphanedMissingTarget);
                    }
                }
            }
        }
        Command::SetEffectParam(command) => {
            find_effect_mut(project, command.instance)?
                .set_param(command.param_id.clone(), command.value);
        }
        Command::SetEffectEnabled(command) => {
            find_effect_mut(project, command.instance)?.set_enabled(command.enabled);
        }
        Command::SetPluginMedia(command) => {
            find_effect_mut(project, command.instance)?
                .set_media_slot(command.slot as usize, command.media);
        }
        Command::LoadPluginPreset(command) => {
            let effect = find_effect_mut(project, command.instance)?;
            effect.set_state_ref(StateBlobRef {
                hash: command.preset_ref.clone(),
            });
            if command.clear_parameter_overrides {
                effect.clear_params();
            }
        }
        Command::ReplacePluginChain(command) => {
            let track = project
                .track_mut(command.track)
                .ok_or(CommandError::TrackNotFound(command.track))?;
            let mut instrument_count = 0;
            for plugin_id in &command.plugin_ids {
                let parsed = parse_plugin_id(plugin_id)?;
                if parsed.is_instrument() {
                    instrument_count += 1;
                    if instrument_count > 1 {
                        return Err(CommandError::MultipleInstruments(command.track));
                    }
                }
            }
            for lane in track
                .automation_mut()
                .iter_mut()
                .filter(|lane| matches!(lane.target(), AutomationTarget::Plugin { .. }))
            {
                lane.set_state(AutomationLaneState::OrphanedMissingTarget);
            }
            let mut replacement = Vec::with_capacity(command.plugin_ids.len());
            for (index, plugin_id) in command.plugin_ids.iter().enumerate() {
                replacement.push(EffectInstance::new(
                    derived_instance_id(command.track, index),
                    parse_plugin_id(plugin_id)?,
                    format!("{}:{index}", command.track.as_uuid()),
                    0,
                ));
            }
            *track.chain_mut() = replacement;
        }
        Command::ReorderPluginChain(command) => {
            let track = project
                .track_mut(command.track)
                .ok_or(CommandError::TrackNotFound(command.track))?;
            validate_plugin_chain_permutation(track.chain(), command.track, &command.instances)?;

            let positions = command
                .instances
                .iter()
                .map(|instance| {
                    track
                        .chain()
                        .iter()
                        .position(|effect| effect.id() == *instance)
                        .expect("validated effect-chain permutation contains every instance")
                })
                .collect::<Vec<_>>();
            let mut slots = std::mem::take(track.chain_mut())
                .into_iter()
                .map(Some)
                .collect::<Vec<_>>();
            *track.chain_mut() = positions
                .into_iter()
                .map(|position| {
                    slots[position]
                        .take()
                        .expect("validated effect-chain permutation uses each instance once")
                })
                .collect();
        }
        Command::AddAutomationPoint(command) => {
            let (track_id, target, lane_id) = resolve_automation_target(project, &command.target)?;
            let timebase = match (&target, command.at) {
                (AutomationTarget::Plugin { .. }, ClipPlacement::Absolute { .. }) => {
                    AutomationTimebase::AbsoluteSample
                }
                _ => AutomationTimebase::Musical,
            };
            let track = project
                .track_mut(track_id)
                .ok_or(CommandError::TrackNotFound(track_id))?;
            let lane_index = track
                .automation()
                .iter()
                .position(|lane| lane.target() == &target);
            let lane = if let Some(index) = lane_index {
                &mut track.automation_mut()[index]
            } else {
                track
                    .automation_mut()
                    .push(AutomationLane::new(lane_id, target, timebase));
                track
                    .automation_mut()
                    .last_mut()
                    .expect("automation lane was just inserted")
            };
            lane.points_mut().push(AutomationPoint {
                at: command.at,
                value: command.value,
                curve: command.curve.unwrap_or_default(),
            });
            lane.points_mut().sort_by_key(|point| match point.at {
                ClipPlacement::Musical { start } => start.get(),
                ClipPlacement::Absolute { start } => start.get(),
            });
        }
        Command::UpdateAutomationPoint(command) => {
            let lane = find_lane_mut(project, &command.target)?;
            let point = lane.points_mut().get_mut(command.point_index).ok_or(
                CommandError::AutomationPointConflict {
                    point_index: command.point_index,
                },
            )?;
            if *point != command.expected {
                return Err(CommandError::AutomationPointConflict {
                    point_index: command.point_index,
                });
            }
            point.at = command.at;
            point.value = command.value;
            lane.points_mut().sort_by_key(|point| match point.at {
                ClipPlacement::Musical { start } => start.get(),
                ClipPlacement::Absolute { start } => start.get(),
            });
        }
        Command::DeleteAutomationPoint(command) => {
            let lane = find_lane_mut(project, &command.target)?;
            let point = lane.points().get(command.point_index).ok_or(
                CommandError::AutomationPointConflict {
                    point_index: command.point_index,
                },
            )?;
            if *point != command.expected {
                return Err(CommandError::AutomationPointConflict {
                    point_index: command.point_index,
                });
            }
            lane.points_mut().remove(command.point_index);
        }
        Command::SetAutomationCurve(command) => {
            let point = find_lane_mut(project, &command.target)?
                .points_mut()
                .get_mut(command.point_index)
                .ok_or(CommandError::InvalidAutomationTarget)?;
            if command
                .expected
                .as_ref()
                .is_some_and(|expected| expected != point)
            {
                return Err(CommandError::AutomationPointConflict {
                    point_index: command.point_index,
                });
            }
            point.curve = command.curve;
        }
        Command::ClearAutomation(command) => {
            if command.range.is_some() {
                return Err(CommandError::DurationDomainMismatch);
            }
            find_lane_mut(project, &command.target)?
                .points_mut()
                .clear();
        }
        Command::UpsertSend(command) => {
            let sends = project.mixer_mut().sends_mut();
            if let Some(route) = sends.iter_mut().find(|route| {
                route.source == command.source && route.destination == command.destination
            }) {
                route.gain = command.gain;
                route.enabled = command.enabled;
                route.pre_fader = command.pre_fader;
                route.source_output = command.source_output.clone();
                route.destination_input = command.destination_input.clone();
            } else {
                sends.push(SendRoute {
                    source: command.source,
                    destination: command.destination,
                    gain: command.gain,
                    enabled: command.enabled,
                    pre_fader: command.pre_fader,
                    source_output: command.source_output.clone(),
                    destination_input: command.destination_input.clone(),
                });
            }
        }
        Command::RemoveSend(command) => {
            let sends = project.mixer_mut().sends_mut();
            let index = sends
                .iter()
                .position(|route| {
                    route.source == command.source && route.destination == command.destination
                })
                .ok_or(CommandError::InvalidAutomationTarget)?;
            sends.remove(index);
        }
        Command::SetCreativeIntent(command) => {
            if let Some(intent) = project.creative_intent_mut(command.intent) {
                intent.set_scope(command.scope.clone());
                intent.set_statement(command.statement.clone());
                intent.set_preference_log(command.preference_log.clone());
            } else {
                project
                    .creative_intents_mut()
                    .push(CreativeIntent::from_parts(
                        command.intent,
                        command.scope.clone(),
                        command.statement.clone(),
                        None,
                        command.preference_log.clone(),
                    ));
            }
        }
        Command::SetCreativeIntentVector(command) => {
            project
                .creative_intent_mut(command.intent)
                .ok_or(CommandError::CreativeIntentNotFound(command.intent))?
                .set_vector(command.vector.clone());
        }
        Command::DuplicateClip(command) => {
            let (_, source_clip) = project
                .clip(command.source_clip_id)
                .ok_or(CommandError::ClipNotFound(command.source_clip_id))?;
            let mut new_clip = source_clip.clone();
            new_clip.id = command.new_clip_id;
            new_clip.placement = command.at;
            project
                .track_mut(command.target_track_id)
                .ok_or(CommandError::TrackNotFound(command.target_track_id))?
                .clips_mut()
                .push(new_clip);
        }
        Command::SetClipMuted(command) => {
            let (_, clip) = project
                .clip_mut(command.clip_id)
                .ok_or(CommandError::ClipNotFound(command.clip_id))?;
            clip.muted = command.muted;
        }
        Command::SetClipColor(command) => {
            let (_, clip) = project
                .clip_mut(command.clip_id)
                .ok_or(CommandError::ClipNotFound(command.clip_id))?;
            clip.color = command.color.clone();
        }
        Command::AddMarker(command) => {
            let marker = Marker {
                id: command.marker_id,
                name: command.name.clone(),
                position: command.position,
            };
            project.markers_mut().push(marker);
        }
        Command::MoveMarker(command) => {
            let marker = project
                .markers_mut()
                .iter_mut()
                .find(|m| m.id == command.marker_id)
                .ok_or(CommandError::MarkerNotFound(command.marker_id))?;
            marker.position = command.position;
        }
        Command::RenameMarker(command) => {
            let marker = project
                .markers_mut()
                .iter_mut()
                .find(|m| m.id == command.marker_id)
                .ok_or(CommandError::MarkerNotFound(command.marker_id))?;
            marker.name = command.name.clone();
        }
        Command::DeleteMarker(command) => {
            let index = project
                .markers()
                .iter()
                .position(|m| m.id == command.marker_id)
                .ok_or(CommandError::MarkerNotFound(command.marker_id))?;
            project.markers_mut().remove(index);
        }
        Command::QuantizeNotes(command) => {
            let grid = command.grid.get() as f64;
            let strength = command.strength as f64;
            let swing = command.swing as f64;
            let quantize = |tick: i64| {
                let value = tick as f64;
                let index = (value / grid).floor() as i64;
                let target = ((index - 1).max(0)..=index.saturating_add(1))
                    .map(|i| (i as f64 + if i % 2 == 1 { swing * 0.5 } else { 0.0 }) * grid)
                    .min_by(|a, b| {
                        (a - value)
                            .abs()
                            .total_cmp(&(b - value).abs())
                            .then_with(|| b.total_cmp(a))
                    })
                    .unwrap_or(value);
                (value + (target - value) * strength).round().max(0.0) as i64
            };
            replace_notes(project, command.clip_id, &command.note_ids, |mut note| {
                let old_end = note.start.get().saturating_add(note.len.get());
                let new_start = quantize(note.start.get());
                if command.quantize_end {
                    let new_end = quantize(old_end).max(new_start.saturating_add(1));
                    note.len = BeatTick::new(new_end.saturating_sub(new_start)).ok()?;
                }
                note.start = BeatTick::new(new_start).ok()?;
                Some(note)
            })?;
        }
        Command::TransposeNotes(command) => {
            let semitones = command.semitones;
            replace_notes(project, command.clip_id, &command.note_ids, |mut note| {
                note.key = (note.key as i32 + semitones).clamp(0, 127) as u8;
                Some(note)
            })?;
        }
        Command::HumanizeNotes(command) => {
            let mut rng = SimpleRng::new(command.seed);
            let timing_range = command.timing_range as f64;
            let velocity_range = command.velocity_range as f64;
            replace_notes(project, command.clip_id, &command.note_ids, |mut note| {
                let timing_offset = (rng.next_bilateral() * timing_range).round() as i64;
                let new_start = (note.start.get() + timing_offset).max(0);
                note.start = BeatTick::new(new_start).ok()?;

                let velocity_offset = (rng.next_bilateral() * velocity_range).round() as i32;
                note.velocity = (note.velocity as i32 + velocity_offset).clamp(1, 127) as u8;
                Some(note)
            })?;
        }
        Command::LegatoNotes(command) => {
            let midi = midi_content(project, command.clip_id)?.clone();
            replace_notes(project, command.clip_id, &command.note_ids, |mut note| {
                let mut next_start = None;
                for other in &midi.notes {
                    if other.key == note.key
                        && other.start > note.start
                        && (next_start.is_none() || other.start < next_start.unwrap())
                    {
                        next_start = Some(other.start);
                    }
                }
                if let Some(next) = next_start {
                    let new_len = next.get() - note.start.get();
                    if new_len > 0 {
                        note.len = BeatTick::new(new_len).ok()?;
                    }
                }
                Some(note)
            })?;
        }
        Command::SetClipReversed(command) => {
            let (_, clip) = project
                .clip_mut(command.clip_id)
                .ok_or(CommandError::ClipNotFound(command.clip_id))?;
            clip.reversed = command.reversed;
        }
        Command::UpsertChord(command) => {
            let harmony = project.harmony_mut();
            harmony.chords.retain(|chord| chord.id != command.chord.id);
            harmony.chords.push(command.chord.clone());
            harmony.sort();
        }
        Command::DeleteChord(command) => {
            let harmony = project.harmony_mut();
            let before = harmony.chords.len();
            harmony.chords.retain(|chord| chord.id != command.chord_id);
            if harmony.chords.len() == before {
                return Err(CommandError::ChordNotFound(command.chord_id));
            }
        }
        Command::ReplaceChords(command) => {
            let (start, end) = (command.start.get(), command.end.get());
            let harmony = project.harmony_mut();
            harmony
                .chords
                .retain(|chord| !(chord.start.get() < end && start < chord.end()));
            harmony.chords.extend(command.chords.iter().cloned());
            harmony.sort();
        }
        Command::UpsertKeySignature(command) => {
            let harmony = project.harmony_mut();
            harmony
                .key_signatures
                .retain(|key| key.id != command.key.id);
            harmony.key_signatures.push(command.key);
            harmony.sort();
        }
        Command::DeleteKeySignature(command) => {
            let harmony = project.harmony_mut();
            let before = harmony.key_signatures.len();
            harmony
                .key_signatures
                .retain(|key| key.id != command.key_id);
            if harmony.key_signatures.len() == before {
                return Err(CommandError::KeySignatureNotFound(command.key_id));
            }
        }
        Command::ConformNotes(command) => {
            let (clip_start, local_start) = midi_clip_origin(project, command.clip_id)?;
            let harmony = project.harmony().clone();
            replace_notes(project, command.clip_id, &command.note_ids, |mut note| {
                let tick = clip_start
                    .saturating_add(note.start.get())
                    .saturating_sub(local_start);
                note.key = crate::conform_key(
                    &harmony,
                    note.key,
                    tick,
                    command.mode,
                    command.reference_root,
                );
                Some(note)
            })?;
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
        Command::SetMediaStorage(command) => {
            validate_media_storage(command)?;
        }
        Command::CreateTrackGroup(command) => {
            require_non_empty("track name", &command.name)?;
        }
        Command::UngroupTracks(_) | Command::SetTrackGroupCollapsed(_) => {}
        Command::DuplicateTracks(_) => {}
        Command::AddTrack(command) => {
            require_non_empty("track name", &command.name)?;
        }
        Command::RenameTrack(command) => {
            require_non_empty("track name", &command.name)?;
        }
        Command::ReorderTrack(_) => {}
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
        Command::SetCrossfade(command) => command.len.validate()?,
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
        Command::SetLoopRegion(command) => {
            crate::LoopRegion::new(command.enabled, command.start_sample, command.end_sample)?;
        }
        Command::AddTempoChange(command) => {
            command.position.validate()?;
            validate_tempo(command.bpm)?;
        }
        Command::MoveTempoChange(command) => command.position.validate()?,
        Command::SetTempoChangeBpm(command) => validate_tempo(command.bpm)?,
        Command::DeleteTempoChange(_) => {}
        Command::SetTimeSignature(command) => {
            TimeSignature::new(command.numerator, command.denominator)?;
        }
        Command::AddMeterChange(command) => {
            command.position.validate()?;
            TimeSignature::new(command.numerator, command.denominator)?;
        }
        Command::MoveMeterChange(command) => command.position.validate()?,
        Command::SetMeterChangeValue(command) => {
            TimeSignature::new(command.numerator, command.denominator)?;
        }
        Command::DeleteMeterChange(_) => {}
        Command::SetClipStretch(command) => {
            command.mode.validate()?;
            if !command.factor.is_finite() || command.factor <= 0.0 {
                return Err(ClipModelError::InvalidStretchRate(command.factor).into());
            }
        }
        Command::SetClipPitch(command) => {
            if !command.semitones.is_finite() {
                return Err(ClipModelError::NonFiniteValue {
                    field: "clip pitch",
                    value: command.semitones,
                }
                .into());
            }
            if !(-24.0..=24.0).contains(&command.semitones) {
                return Err(ClipModelError::InvalidPitch(command.semitones).into());
            }
        }
        Command::SetClipLoop(_) => {}
        Command::AddNotes(command) => {
            validate_notes(&command.notes)?;
        }
        Command::DeleteNotes(command) => {
            validate_notes(&command.notes)?;
        }
        Command::MoveNotes(command) => {
            validate_notes(&command.from)?;
            command.start.validate()?;
        }
        Command::ResizeNotes(command) => {
            validate_notes(&command.from)?;
            command.len.validate()?;
        }
        Command::SetNoteVelocity(command) => {
            validate_notes(&command.from)?;
            validate_velocity(command.velocity)?;
        }
        Command::AddMidiEvents(command) => validate_midi_events(&command.events)?,
        Command::DeleteMidiEvents(_) => {}
        Command::MoveMidiEvents(command) => {
            let _ = command.delta_ticks;
        }
        Command::SetMidiEventValue(_) => {}
        Command::InsertEffect(command) => {
            require_non_empty("plugin id", &command.plugin_id)?;
            parse_plugin_id(&command.plugin_id)?;
        }
        Command::RemoveEffect(_) => {}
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
            let mut instrument_count = 0;
            for plugin_id in &command.plugin_ids {
                require_non_empty("plugin id", plugin_id)?;
                let parsed = parse_plugin_id(plugin_id)?;
                if parsed.is_instrument() {
                    instrument_count += 1;
                    if instrument_count > 1 {
                        return Err(CommandError::MultipleInstruments(command.track));
                    }
                }
            }
        }
        Command::ReorderPluginChain(_) => {}
        Command::AddAutomationPoint(command) => {
            require_non_empty("automation target", &command.target)?;
            let target = parse_automation_target(&command.target)?;
            validate_automation_value(&target, command.value)?;
            if let Some(curve) = command.curve {
                validate_curve_shape(curve)?;
            }
        }
        Command::UpdateAutomationPoint(command) => {
            require_non_empty("automation target", &command.target)?;
            let target = parse_automation_target(&command.target)?;
            validate_automation_value(&target, command.value)?;
            validate_automation_finite(command.expected.value)?;
            validate_curve_shape(command.expected.curve)?;
            if command.at.timebase() != command.expected.at.timebase() {
                return Err(CommandError::DurationDomainMismatch);
            }
        }
        Command::DeleteAutomationPoint(command) => {
            require_non_empty("automation target", &command.target)?;
            parse_automation_target(&command.target)?;
            validate_automation_finite(command.expected.value)?;
            validate_curve_shape(command.expected.curve)?;
        }
        Command::SetAutomationCurve(command) => {
            require_non_empty("automation target", &command.target)?;
            parse_automation_target(&command.target)?;
            validate_curve_shape(command.curve)?;
        }
        Command::ClearAutomation(command) => {
            require_non_empty("automation target", &command.target)?;
            parse_automation_target(&command.target)?;
            if let Some(range) = command.range {
                range.validate()?;
            }
        }
        Command::DeleteTrack(_)
        | Command::MoveClip(_)
        | Command::SetClipTimebase(_)
        | Command::DeleteClip(_)
        | Command::SetEffectEnabled(_)
        | Command::SetPluginMedia(_)
        | Command::RemoveSend(_) => {}
        Command::UpsertSend(command) => {
            Db::new(command.gain.get())?;
        }
        Command::SetCreativeIntent(command) => {
            require_non_empty("creative intent text", &command.statement.text)?;
            validate_intent_scope_structure(&command.scope)?;
        }
        Command::SetCreativeIntentVector(_) => {}
        Command::DuplicateClip(_) => {}
        Command::SetClipMuted(_) => {}
        Command::SetClipColor(command) => {
            if let Some(color) = &command.color
                && (color.len() != 7
                    || !color.starts_with('#')
                    || !color[1..].chars().all(|c| c.is_ascii_hexdigit()))
            {
                return Err(CommandError::InvalidColor(color.clone()));
            }
        }
        Command::AddMarker(command) => {
            require_non_empty("marker name", &command.name)?;
        }
        Command::MoveMarker(_) => {}
        Command::RenameMarker(command) => {
            require_non_empty("marker name", &command.name)?;
        }
        Command::DeleteMarker(_) => {}
        Command::QuantizeNotes(command) => {
            validate_notes(&command.note_ids)?;
            command.grid.validate()?;
            if command.grid == BeatTick::ZERO
                || !command.swing.is_finite()
                || !(0.0..=1.0).contains(&command.swing)
                || !command.strength.is_finite()
                || !(0.0..=1.0).contains(&command.strength)
            {
                return Err(CommandError::InvalidQuantizeParameters);
            }
        }
        Command::TransposeNotes(command) => {
            validate_notes(&command.note_ids)?;
        }
        Command::HumanizeNotes(command) => {
            validate_notes(&command.note_ids)?;
            if !command.timing_range.is_finite() || command.timing_range < 0.0 {
                return Err(ClipModelError::NonFiniteValue {
                    field: "timing range",
                    value: command.timing_range as f64,
                }
                .into());
            }
            if !command.velocity_range.is_finite() || command.velocity_range < 0.0 {
                return Err(ClipModelError::NonFiniteValue {
                    field: "velocity range",
                    value: command.velocity_range as f64,
                }
                .into());
            }
        }
        Command::LegatoNotes(command) => {
            validate_notes(&command.note_ids)?;
        }
        Command::SetClipReversed(_) => {}
        Command::UpsertChord(command) => {
            command.chord.validate().map_err(ProjectError::from)?;
        }
        Command::DeleteChord(_) | Command::DeleteKeySignature(_) => {}
        Command::ReplaceChords(command) => {
            if command.start >= command.end {
                return Err(ProjectError::from(crate::HarmonyError::InvalidRange).into());
            }
            for chord in &command.chords {
                chord.validate().map_err(ProjectError::from)?;
                if chord.start < command.start || chord.end() > command.end.get() {
                    return Err(CommandError::ChordOutsideRange(chord.id));
                }
            }
            crate::Harmony {
                key_signatures: Vec::new(),
                chords: command.chords.clone(),
            }
            .validate()
            .map_err(ProjectError::from)?;
        }
        Command::UpsertKeySignature(command) => {
            crate::Harmony {
                key_signatures: vec![command.key],
                chords: Vec::new(),
            }
            .validate()
            .map_err(ProjectError::from)?;
        }
        Command::ConformNotes(command) => {
            validate_notes(&command.note_ids)?;
            if command.reference_root.is_some_and(|root| root > 11) {
                return Err(ProjectError::from(crate::HarmonyError::InvalidPitchClass(
                    command.reference_root.unwrap_or_default(),
                ))
                .into());
            }
        }
    }
    Ok(())
}

fn validate_media_storage(command: &SetMediaStorage) -> Result<(), CommandError> {
    match command.storage_mode {
        crate::MediaStorageMode::ProxyOnlyRecovered => {}
        mode => {
            let has_ref = command
                .original_ref
                .as_deref()
                .is_some_and(|value| !value.trim().is_empty());
            if !has_ref {
                return Err(CommandError::MissingOriginalRef { mode });
            }
        }
    }
    Ok(())
}

fn validate_tempo(bpm: f64) -> Result<(), CommandError> {
    if !bpm.is_finite() || bpm <= 0.0 {
        return Err(TimeModelError::InvalidTempo(bpm).into());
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
        Command::SetMediaStorage(command) => {
            if project.media_asset(command.media).is_none() {
                return Err(CommandError::MediaNotFound(command.media));
            }
            validate_media_storage(command)?;
        }
        Command::SetTempo(command) => {
            if command.at.is_some() {
                return Err(CommandError::TempoAnchorUnsupported);
            }
        }
        Command::SetLoopRegion(command) => {
            crate::LoopRegion::new(command.enabled, command.start_sample, command.end_sample)?;
        }
        Command::AddTempoChange(command) => {
            project
                .meta()
                .tempo_map()
                .add_change(command.id, command.position, command.bpm)?;
        }
        Command::MoveTempoChange(command) => {
            project
                .meta()
                .tempo_map()
                .move_change(command.id, command.position)?;
        }
        Command::SetTempoChangeBpm(command) => {
            project
                .meta()
                .tempo_map()
                .set_change_bpm(command.id, command.bpm)?;
        }
        Command::DeleteTempoChange(command) => {
            project.meta().tempo_map().delete_change(command.id)?;
        }
        Command::SetTimeSignature(command) => {
            let signature = TimeSignature::new(command.numerator, command.denominator)?;
            project.meta().meter_map().set_initial(signature)?;
        }
        Command::AddMeterChange(command) => {
            let signature = TimeSignature::new(command.numerator, command.denominator)?;
            project
                .meta()
                .meter_map()
                .add_change(command.id, command.position, signature)?;
        }
        Command::MoveMeterChange(command) => {
            project
                .meta()
                .meter_map()
                .move_change(command.id, command.position)?;
        }
        Command::SetMeterChangeValue(command) => {
            let signature = TimeSignature::new(command.numerator, command.denominator)?;
            project
                .meta()
                .meter_map()
                .set_change_value(command.id, signature)?;
        }
        Command::DeleteMeterChange(command) => {
            project.meta().meter_map().delete_change(command.id)?;
        }
        Command::CreateTrackGroup(command) => {
            require_non_empty("track name", &command.name)?;
            if project.track(command.bus).is_some()
                || project
                    .validate_track_group_selection(&command.members)
                    .is_err()
                || project
                    .track_groups()
                    .iter()
                    .any(|group| group.members.iter().any(|id| command.members.contains(id)))
            {
                return Err(CommandError::InvalidTrackGroup);
            }
        }
        Command::UngroupTracks(command) => {
            if !project
                .track_groups()
                .iter()
                .any(|group| group.bus == command.bus)
            {
                return Err(CommandError::InvalidTrackGroup);
            }
        }
        Command::SetTrackGroupCollapsed(command) => {
            if !project
                .track_groups()
                .iter()
                .any(|group| group.bus == command.bus)
            {
                return Err(CommandError::InvalidTrackGroup);
            }
        }
        Command::DuplicateTracks(command) => {
            let mut copy = project.clone();
            copy.duplicate_tracks(command)?;
            copy.validate()?;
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
            if project
                .track_groups()
                .iter()
                .any(|group| group.bus == command.track || group.members.contains(&command.track))
            {
                return Err(CommandError::InvalidTrackGroup);
            }
        }
        Command::ReorderTrack(command) => {
            let count = project.tracks().len();
            require_track(project, command.track)?;
            if command.to_index >= count {
                return Err(CommandError::TrackIndexOutOfBounds {
                    index: command.to_index,
                    count,
                });
            }
        }
        Command::RenameTrack(command) => {
            require_track(project, command.track)?;
            require_non_empty("track name", &command.name)?;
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
            let looped_audio = matches!(
                &clip.content,
                ClipContent::Audio(audio) if audio.looped && command.edge == Edge::End
            );
            if looped_audio {
                let (_, requested) = matching_lengths(clip.extent, command.new_length)?;
                if requested == 0 {
                    return Err(CommandError::TrimOutOfBounds);
                }
            } else {
                validate_trim(clip.extent, command.new_length)?;
            }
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
        Command::SetCrossfade(command) => validate_crossfade(command, project)?,
        Command::SetClipGain(command) => {
            require_clip(project, command.clip)?;
            Db::new(command.gain.get())?;
        }
        Command::SetClipStretch(command) => {
            let (_, clip) = require_clip(project, command.clip_id)?;
            if !matches!(clip.content, ClipContent::Audio(_)) {
                return Err(CommandError::IncompatibleTrack {
                    track: project
                        .clip(command.clip_id)
                        .map_or(TrackId::from_uuid(Uuid::nil()), |(track, _)| track),
                    kind: TrackKind::Midi,
                });
            }
        }
        Command::SetClipPitch(command) => {
            let (_, clip) = require_clip(project, command.clip)?;
            if !matches!(clip.content, ClipContent::Audio(_)) {
                return Err(CommandError::IncompatibleTrack {
                    track: project
                        .clip(command.clip)
                        .map_or(TrackId::from_uuid(Uuid::nil()), |(track, _)| track),
                    kind: TrackKind::Midi,
                });
            }
        }
        Command::SetClipLoop(command) => {
            let (_, clip) = require_clip(project, command.clip)?;
            if !matches!(clip.content, ClipContent::Audio(_)) {
                return Err(CommandError::IncompatibleTrack {
                    track: project
                        .clip(command.clip)
                        .map_or(TrackId::from_uuid(Uuid::nil()), |(track, _)| track),
                    kind: TrackKind::Midi,
                });
            }
        }
        Command::SetClipTimebase(command) => {
            require_clip(project, command.clip)?;
        }
        Command::DeleteClip(command) => {
            require_clip(project, command.clip)?;
        }
        Command::AddNotes(command) => {
            midi_content(project, command.clip)?;
            validate_notes(&command.notes)?;
        }
        Command::DeleteNotes(command) => {
            ensure_notes_exist(project, command.clip, &command.notes)?;
        }
        Command::MoveNotes(command) => {
            ensure_notes_exist(project, command.clip, &command.from)?;
            command.start.validate()?;
        }
        Command::ResizeNotes(command) => {
            ensure_notes_exist(project, command.clip, &command.from)?;
            command.len.validate()?;
        }
        Command::SetNoteVelocity(command) => {
            ensure_notes_exist(project, command.clip, &command.from)?;
            validate_velocity(command.velocity)?;
        }
        Command::AddMidiEvents(command) => {
            midi_content(project, command.clip)?;
            validate_midi_events(&command.events)?;
        }
        Command::DeleteMidiEvents(command) => {
            validate_midi_event_indices(project, command.clip, &command.indices)?;
        }
        Command::MoveMidiEvents(command) => {
            validate_midi_event_indices(project, command.clip, &command.indices)?;
            let midi = midi_content(project, command.clip)?;
            for &index in &command.indices {
                midi.events[index].at.checked_add(command.delta_ticks)?;
            }
        }
        Command::SetMidiEventValue(command) => {
            validate_midi_event_indices(project, command.clip, &[command.index])?;
            midi_content(project, command.clip)?.events[command.index]
                .kind
                .with_value(command.value)?;
        }
        Command::InsertEffect(command) => {
            let track = require_track(project, command.track)?;
            if command.at > track.chain().len() {
                return Err(CommandError::EffectIndexOutOfBounds {
                    index: command.at,
                    length: track.chain().len(),
                });
            }
            if find_effect(project, command.instance).is_ok() {
                return Err(CommandError::DuplicateEffect(command.instance));
            }
        }
        Command::RemoveEffect(command) => {
            let track = require_track(project, command.track)?;
            if !track
                .chain()
                .iter()
                .any(|effect| effect.id() == command.instance)
            {
                return Err(CommandError::EffectNotFound(command.instance));
            }
            for route in project.mixer().sends() {
                if route
                    .source_output
                    .as_ref()
                    .is_some_and(|port| port.instance == command.instance)
                    || route
                        .destination_input
                        .as_ref()
                        .is_some_and(|port| port.instance == command.instance)
                {
                    return Err(CommandError::RoutingViolation(
                        "plugin bus send references an instance removed by effect removal"
                            .to_owned(),
                    ));
                }
            }
        }
        Command::SetEffectParam(command) => {
            let effect = find_effect(project, command.instance)?;
            let plugin_id = effect.plugin_id();
            if plugin_id.backend == PluginBackendKind::BuiltIn
                && let Some(parameters) = crate::builtin_effect_parameters(&plugin_id.id)
            {
                let parameter = parameters
                    .iter()
                    .find(|parameter| parameter.id == command.param_id)
                    .ok_or_else(|| CommandError::UnknownEffectParameter {
                        plugin_id: plugin_id.clone(),
                        param_id: command.param_id.clone(),
                    })?;
                if !(parameter.min..=parameter.max).contains(&command.value) {
                    return Err(CommandError::EffectParameterOutOfRange {
                        plugin_id: plugin_id.clone(),
                        param_id: command.param_id.clone(),
                        value: command.value,
                        min: parameter.min,
                        max: parameter.max,
                    });
                }
            }
        }
        Command::SetEffectEnabled(command) => {
            find_effect(project, command.instance)?;
        }
        Command::SetPluginMedia(command) => {
            find_effect(project, command.instance)?;
            if command.slot as usize >= MAX_PLUGIN_MEDIA_SLOTS {
                return Err(CommandError::InvalidPluginMediaSlot(command.slot));
            }
            // A dangling reference is rejected here so the batch fails before it
            // applies, rather than at the project invariant after a partial edit.
            if let Some(media) = command.media {
                require_media(project, media)?;
            }
        }
        Command::LoadPluginPreset(command) => {
            find_effect(project, command.instance)?;
        }
        Command::ReplacePluginChain(command) => {
            require_track(project, command.track)?;
            ensure_replaced_chain_ports_are_valid(project, command)?;
        }
        Command::ReorderPluginChain(command) => {
            let track = require_track(project, command.track)?;
            validate_plugin_chain_permutation(track.chain(), command.track, &command.instances)?;
        }
        Command::AddAutomationPoint(command) => match parse_automation_target(&command.target)? {
            ParsedAutomationTarget::Plugin { instance, .. } => {
                find_effect(project, instance)?;
            }
            ParsedAutomationTarget::TrackFader(track) | ParsedAutomationTarget::TrackPan(track) => {
                require_track(project, track)?;
            }
        },
        Command::UpdateAutomationPoint(command) => {
            ensure_automation_target_exists(project, &command.target)?;
            let lane = find_lane(project, &command.target)?;
            if lane.points().get(command.point_index) != Some(&command.expected)
                || command.at.timebase()
                    != match lane.timebase() {
                        AutomationTimebase::Musical => crate::TimeBase::Musical,
                        AutomationTimebase::AbsoluteSample => crate::TimeBase::AbsoluteSample,
                    }
            {
                return Err(CommandError::AutomationPointConflict {
                    point_index: command.point_index,
                });
            }
        }
        Command::DeleteAutomationPoint(command) => {
            ensure_automation_target_exists(project, &command.target)?;
            let lane = find_lane(project, &command.target)?;
            if lane.points().get(command.point_index) != Some(&command.expected)
                || command.expected.at.timebase()
                    != match lane.timebase() {
                        AutomationTimebase::Musical => crate::TimeBase::Musical,
                        AutomationTimebase::AbsoluteSample => crate::TimeBase::AbsoluteSample,
                    }
            {
                return Err(CommandError::AutomationPointConflict {
                    point_index: command.point_index,
                });
            }
        }
        Command::SetAutomationCurve(command) => {
            let lane = find_lane(project, &command.target)?;
            let point = lane.points().get(command.point_index);
            if point.is_none() {
                return Err(CommandError::InvalidAutomationTarget);
            }
            if command
                .expected
                .as_ref()
                .is_some_and(|expected| Some(expected) != point)
            {
                return Err(CommandError::AutomationPointConflict {
                    point_index: command.point_index,
                });
            }
        }
        Command::ClearAutomation(command) => {
            find_lane(project, &command.target)?;
        }
        Command::UpsertSend(command) => {
            let source = require_track(project, command.source)?;
            let destination = require_track(project, command.destination)?;
            if !matches!(
                source.kind(),
                TrackKind::Audio | TrackKind::Midi | TrackKind::Bus
            ) || !(destination.kind() == TrackKind::Bus
                || (command.destination_input.is_some()
                    && matches!(destination.kind(), TrackKind::Audio | TrackKind::Midi)))
            {
                return Err(CommandError::IncompatibleTrack {
                    track: command.destination,
                    kind: destination.kind(),
                });
            }
            if let Some(port) = &command.source_output {
                ensure_track_plugin_port(project, command.source, port)?;
            }
            if let Some(port) = &command.destination_input {
                ensure_track_plugin_port(project, command.destination, port)?;
            }
            if send_update_creates_cycle(project, command) {
                return Err(CommandError::RoutingViolation(
                    "send routing must be acyclic".to_owned(),
                ));
            }
        }
        Command::RemoveSend(command) => {
            if !project.mixer().sends().iter().any(|route| {
                route.source == command.source && route.destination == command.destination
            }) {
                return Err(CommandError::InvalidAutomationTarget);
            }
        }
        Command::SetCreativeIntent(command) => {
            validate_intent_scope(project, &command.scope)?;
        }
        Command::SetCreativeIntentVector(command) => {
            project
                .creative_intent(command.intent)
                .ok_or(CommandError::CreativeIntentNotFound(command.intent))?;
        }
        Command::DuplicateClip(command) => {
            let (_, source_clip) = require_clip(project, command.source_clip_id)?;
            if project.clip(command.new_clip_id).is_some() {
                return Err(CommandError::DuplicateClip(command.new_clip_id));
            }
            let track = require_track(project, command.target_track_id)?;
            if !track_accepts_clip(track.kind(), &source_clip.content) {
                return Err(CommandError::IncompatibleTrack {
                    track: command.target_track_id,
                    kind: track.kind(),
                });
            }
        }
        Command::SetClipMuted(command) => {
            require_clip(project, command.clip_id)?;
        }
        Command::SetClipColor(command) => {
            require_clip(project, command.clip_id)?;
        }
        Command::AddMarker(command) => {
            if project.markers().iter().any(|m| m.id == command.marker_id) {
                return Err(CommandError::DuplicateMarker(command.marker_id));
            }
        }
        Command::MoveMarker(command) => {
            if !project.markers().iter().any(|m| m.id == command.marker_id) {
                return Err(CommandError::MarkerNotFound(command.marker_id));
            }
        }
        Command::RenameMarker(command) => {
            if !project.markers().iter().any(|m| m.id == command.marker_id) {
                return Err(CommandError::MarkerNotFound(command.marker_id));
            }
        }
        Command::DeleteMarker(command) => {
            if !project.markers().iter().any(|m| m.id == command.marker_id) {
                return Err(CommandError::MarkerNotFound(command.marker_id));
            }
        }
        Command::QuantizeNotes(command) => {
            midi_content(project, command.clip_id)?;
            ensure_notes_exist(project, command.clip_id, &command.note_ids)?;
        }
        Command::TransposeNotes(command) => {
            midi_content(project, command.clip_id)?;
            ensure_notes_exist(project, command.clip_id, &command.note_ids)?;
        }
        Command::HumanizeNotes(command) => {
            midi_content(project, command.clip_id)?;
            ensure_notes_exist(project, command.clip_id, &command.note_ids)?;
        }
        Command::LegatoNotes(command) => {
            midi_content(project, command.clip_id)?;
            ensure_notes_exist(project, command.clip_id, &command.note_ids)?;
        }
        Command::SetClipReversed(command) => {
            let (_, clip) = require_clip(project, command.clip_id)?;
            if !matches!(clip.content, ClipContent::Audio(_)) {
                let track = project
                    .clip(command.clip_id)
                    .map(|(t, _)| t)
                    .unwrap_or(TrackId::from_uuid(uuid::Uuid::nil()));
                return Err(CommandError::IncompatibleTrack {
                    track,
                    kind: TrackKind::Midi,
                });
            }
        }
        Command::UpsertChord(_) | Command::ReplaceChords(_) | Command::UpsertKeySignature(_) => {}
        Command::DeleteChord(command) => {
            if !project
                .harmony()
                .chords
                .iter()
                .any(|chord| chord.id == command.chord_id)
            {
                return Err(CommandError::ChordNotFound(command.chord_id));
            }
        }
        Command::DeleteKeySignature(command) => {
            if !project
                .harmony()
                .key_signatures
                .iter()
                .any(|key| key.id == command.key_id)
            {
                return Err(CommandError::KeySignatureNotFound(command.key_id));
            }
        }
        Command::ConformNotes(command) => {
            midi_clip_origin(project, command.clip_id)?;
            ensure_notes_exist(project, command.clip_id, &command.note_ids)?;
        }
    }
    Ok(())
}

fn chord_value(project: &Project, id: ChordId) -> Option<DiffValue> {
    project
        .harmony()
        .chords
        .iter()
        .find(|chord| chord.id == id)
        .cloned()
        .map(DiffValue::Chord)
}

fn key_signature_value(project: &Project, id: KeySignatureId) -> Option<DiffValue> {
    project
        .harmony()
        .key_signatures
        .iter()
        .find(|key| key.id == id)
        .copied()
        .map(DiffValue::KeySignature)
}

/// Returns a MIDI clip's musical timeline start and its content's local start offset.
fn midi_clip_origin(project: &Project, id: ClipId) -> Result<(i64, i64), CommandError> {
    let midi = midi_content(project, id)?;
    let (_, clip) = require_clip(project, id)?;
    match clip.placement {
        ClipPlacement::Musical { start } => Ok((start.get(), midi.local_start.get())),
        // MIDI clips are always musical; this is enforced by project validation.
        ClipPlacement::Absolute { .. } => Err(CommandError::ClipNotFound(id)),
    }
}

fn ensure_track_plugin_port(
    project: &Project,
    track_id: TrackId,
    port: &PluginBusPort,
) -> Result<(), CommandError> {
    let track = require_track(project, track_id)?;
    if track
        .chain()
        .iter()
        .any(|effect| effect.id() == port.instance)
    {
        Ok(())
    } else {
        Err(CommandError::EffectNotFound(port.instance))
    }
}

fn ensure_replaced_chain_ports_are_valid(
    project: &Project,
    command: &ReplacePluginChain,
) -> Result<(), CommandError> {
    let retained_instances: Vec<_> = command
        .plugin_ids
        .iter()
        .enumerate()
        .map(|(index, _)| derived_instance_id(command.track, index))
        .collect();
    for route in project.mixer().sends() {
        let port = if route.source == command.track {
            route.source_output.as_ref()
        } else if route.destination == command.track {
            route.destination_input.as_ref()
        } else {
            None
        };
        if let Some(port) = port
            && !retained_instances.contains(&port.instance)
        {
            return Err(CommandError::RoutingViolation(
                "plugin bus send references an instance removed by chain replacement".to_owned(),
            ));
        }
    }
    Ok(())
}

fn validate_plugin_chain_permutation(
    chain: &[EffectInstance],
    track: TrackId,
    instances: &[InstanceId],
) -> Result<(), CommandError> {
    if chain.len() != instances.len() {
        return Err(CommandError::InvalidPluginChainPermutation(track));
    }
    for (index, instance) in instances.iter().enumerate() {
        if instances[..index].contains(instance)
            || !chain.iter().any(|effect| effect.id() == *instance)
        {
            return Err(CommandError::InvalidPluginChainPermutation(track));
        }
    }
    if chain.iter().any(|effect| !instances.contains(&effect.id())) {
        return Err(CommandError::InvalidPluginChainPermutation(track));
    }
    Ok(())
}

fn send_update_creates_cycle(project: &Project, update: &UpsertSend) -> bool {
    fn reaches(
        project: &Project,
        update: &UpsertSend,
        current: TrackId,
        target: TrackId,
        visited: &mut Vec<TrackId>,
    ) -> bool {
        if current == target {
            return true;
        }
        if visited.contains(&current) {
            return false;
        }
        visited.push(current);
        let group_reaches_target = project.track_groups().iter().any(|group| {
            group.members.contains(&current) && reaches(project, update, group.bus, target, visited)
        });
        group_reaches_target
            || project
                .mixer()
                .sends()
                .iter()
                .filter(|route| {
                    route.source == current
                        && !(route.source == update.source
                            && route.destination == update.destination)
                })
                .any(|route| reaches(project, update, route.destination, target, visited))
    }

    reaches(
        project,
        update,
        update.destination,
        update.source,
        &mut Vec::new(),
    )
}

fn command_kind(command: &Command) -> CommandKind {
    match command {
        Command::AddMediaAsset(_) => CommandKind::AddMediaAsset,
        Command::SetMediaStorage(_) => CommandKind::SetMediaStorage,
        Command::CreateTrackGroup(_) => CommandKind::CreateTrackGroup,
        Command::UngroupTracks(_) => CommandKind::UngroupTracks,
        Command::SetTrackGroupCollapsed(_) => CommandKind::SetTrackGroupCollapsed,
        Command::AddTrack(_) => CommandKind::AddTrack,
        Command::DuplicateTracks(_) => CommandKind::DuplicateTracks,
        Command::ReorderTrack(_) => CommandKind::ReorderTrack,
        Command::DeleteTrack(_) => CommandKind::DeleteTrack,
        Command::RenameTrack(_) => CommandKind::RenameTrack,
        Command::SetTrackParam(_) => CommandKind::SetTrackParam,
        Command::AddClip(_) => CommandKind::AddClip,
        Command::MoveClip(_) => CommandKind::MoveClip,
        Command::SplitClip(_) => CommandKind::SplitClip,
        Command::TrimClip(_) => CommandKind::TrimClip,
        Command::SetFade(_) => CommandKind::SetFade,
        Command::SetCrossfade(_) => CommandKind::SetCrossfade,
        Command::SetClipGain(_) => CommandKind::SetClipGain,
        Command::SetClipTimebase(_) => CommandKind::SetClipTimebase,
        Command::DeleteClip(_) => CommandKind::DeleteClip,
        Command::SetTempo(_) => CommandKind::SetTempo,
        Command::SetLoopRegion(_) => CommandKind::SetLoopRegion,
        Command::AddTempoChange(_) => CommandKind::AddTempoChange,
        Command::MoveTempoChange(_) => CommandKind::MoveTempoChange,
        Command::SetTempoChangeBpm(_) => CommandKind::SetTempoChangeBpm,
        Command::DeleteTempoChange(_) => CommandKind::DeleteTempoChange,
        Command::SetTimeSignature(_) => CommandKind::SetTimeSignature,
        Command::AddMeterChange(_) => CommandKind::AddMeterChange,
        Command::MoveMeterChange(_) => CommandKind::MoveMeterChange,
        Command::SetMeterChangeValue(_) => CommandKind::SetMeterChangeValue,
        Command::DeleteMeterChange(_) => CommandKind::DeleteMeterChange,
        Command::SetClipStretch(_) => CommandKind::SetClipStretch,
        Command::SetClipPitch(_) => CommandKind::SetClipPitch,
        Command::SetClipLoop(_) => CommandKind::SetClipLoop,
        Command::AddNotes(_) => CommandKind::AddNotes,
        Command::DeleteNotes(_) => CommandKind::DeleteNotes,
        Command::MoveNotes(_) => CommandKind::MoveNotes,
        Command::ResizeNotes(_) => CommandKind::ResizeNotes,
        Command::SetNoteVelocity(_) => CommandKind::SetNoteVelocity,
        Command::AddMidiEvents(_) => CommandKind::AddMidiEvents,
        Command::DeleteMidiEvents(_) => CommandKind::DeleteMidiEvents,
        Command::MoveMidiEvents(_) => CommandKind::MoveMidiEvents,
        Command::SetMidiEventValue(_) => CommandKind::SetMidiEventValue,
        Command::InsertEffect(_) => CommandKind::InsertEffect,
        Command::RemoveEffect(_) => CommandKind::RemoveEffect,
        Command::SetEffectParam(_) => CommandKind::SetEffectParam,
        Command::SetEffectEnabled(_) => CommandKind::SetEffectEnabled,
        Command::SetPluginMedia(_) => CommandKind::SetPluginMedia,
        Command::LoadPluginPreset(_) => CommandKind::LoadPluginPreset,
        Command::ReplacePluginChain(_) => CommandKind::ReplacePluginChain,
        Command::ReorderPluginChain(_) => CommandKind::ReorderPluginChain,
        Command::AddAutomationPoint(_) => CommandKind::AddAutomationPoint,
        Command::UpdateAutomationPoint(_) => CommandKind::UpdateAutomationPoint,
        Command::DeleteAutomationPoint(_) => CommandKind::DeleteAutomationPoint,
        Command::SetAutomationCurve(_) => CommandKind::SetAutomationCurve,
        Command::ClearAutomation(_) => CommandKind::ClearAutomation,
        Command::UpsertSend(_) => CommandKind::UpsertSend,
        Command::RemoveSend(_) => CommandKind::RemoveSend,
        Command::SetCreativeIntent(_) => CommandKind::SetCreativeIntent,
        Command::SetCreativeIntentVector(_) => CommandKind::SetCreativeIntentVector,
        Command::DuplicateClip(_) => CommandKind::DuplicateClip,
        Command::SetClipMuted(_) => CommandKind::SetClipMuted,
        Command::SetClipColor(_) => CommandKind::SetClipColor,
        Command::AddMarker(_) => CommandKind::AddMarker,
        Command::MoveMarker(_) => CommandKind::MoveMarker,
        Command::RenameMarker(_) => CommandKind::RenameMarker,
        Command::DeleteMarker(_) => CommandKind::DeleteMarker,
        Command::QuantizeNotes(_) => CommandKind::QuantizeNotes,
        Command::TransposeNotes(_) => CommandKind::TransposeNotes,
        Command::HumanizeNotes(_) => CommandKind::HumanizeNotes,
        Command::LegatoNotes(_) => CommandKind::LegatoNotes,
        Command::SetClipReversed(_) => CommandKind::SetClipReversed,
        Command::UpsertChord(_) => CommandKind::UpsertChord,
        Command::DeleteChord(_) => CommandKind::DeleteChord,
        Command::ReplaceChords(_) => CommandKind::ReplaceChords,
        Command::UpsertKeySignature(_) => CommandKind::UpsertKeySignature,
        Command::DeleteKeySignature(_) => CommandKind::DeleteKeySignature,
        Command::ConformNotes(_) => CommandKind::ConformNotes,
    }
}

fn describe_command(command: &Command, project: &Project) -> StructuredDiff {
    let mut after = project.clone();
    if apply_command(command, &mut after).is_err() {
        return StructuredDiff::empty();
    }

    if matches!(
        command,
        Command::CreateTrackGroup(_)
            | Command::UngroupTracks(_)
            | Command::SetTrackGroupCollapsed(_)
    ) {
        let mut changes = vec![DiffChange {
            target: DiffTarget::Project,
            operation: DiffOperation::Set,
            before: Some(DiffValue::TrackGroups(project.track_groups().to_vec())),
            after: Some(DiffValue::TrackGroups(after.track_groups().to_vec())),
            quantize_error_samples: None,
        }];
        if let Command::UngroupTracks(ungroup) = command {
            for route in project
                .mixer()
                .sends()
                .iter()
                .filter(|route| route.source == ungroup.bus || route.destination == ungroup.bus)
            {
                changes.push(DiffChange {
                    target: DiffTarget::Project,
                    operation: DiffOperation::Delete,
                    before: Some(DiffValue::SendRoute(route.clone())),
                    after: None,
                    quantize_error_samples: None,
                });
            }
            changes.push(DiffChange {
                target: DiffTarget::Track(ungroup.bus),
                operation: DiffOperation::Delete,
                before: project.track(ungroup.bus).cloned().map(DiffValue::Track),
                after: None,
                quantize_error_samples: None,
            });
        }
        if let Command::CreateTrackGroup(create) = command {
            changes.push(DiffChange {
                target: DiffTarget::Track(create.bus),
                operation: DiffOperation::Add,
                before: None,
                after: after.track(create.bus).cloned().map(DiffValue::Track),
                quantize_error_samples: None,
            });
        }
        return StructuredDiff {
            impact: DiffImpact {
                affected_entities: changes.len(),
                destructive_effects: usize::from(matches!(command, Command::UngroupTracks(_))),
            },
            changes,
        };
    }

    if let Command::ReplaceChords(_) = command {
        let before_chords = &project.harmony().chords;
        let after_chords = &after.harmony().chords;
        let mut changes: Vec<DiffChange> = before_chords
            .iter()
            .filter(|chord| !after_chords.contains(chord))
            .map(|chord| DiffChange {
                target: DiffTarget::Chord(chord.id),
                operation: DiffOperation::Delete,
                before: Some(DiffValue::Chord(chord.clone())),
                after: None,
                quantize_error_samples: None,
            })
            .collect();
        let destructive_effects = changes.len();
        changes.extend(
            after_chords
                .iter()
                .filter(|chord| !before_chords.contains(chord))
                .map(|chord| DiffChange {
                    target: DiffTarget::Chord(chord.id),
                    operation: DiffOperation::Add,
                    before: None,
                    after: Some(DiffValue::Chord(chord.clone())),
                    quantize_error_samples: None,
                }),
        );
        return StructuredDiff {
            impact: DiffImpact {
                affected_entities: changes.len(),
                destructive_effects,
            },
            changes,
        };
    }

    if let Command::DuplicateTracks(_) = command {
        let mut changes = after
            .tracks()
            .iter()
            .filter(|track| project.track(track.id()).is_none())
            .map(|track| DiffChange {
                target: DiffTarget::Track(track.id()),
                operation: DiffOperation::Add,
                before: None,
                after: Some(DiffValue::Track(track.clone())),
                quantize_error_samples: None,
            })
            .collect::<Vec<_>>();
        changes.extend(
            after
                .mixer()
                .sends()
                .iter()
                .filter(|send| !project.mixer().sends().contains(send))
                .map(|send| DiffChange {
                    target: DiffTarget::Project,
                    operation: DiffOperation::Add,
                    before: None,
                    after: Some(DiffValue::SendRoute(send.clone())),
                    quantize_error_samples: None,
                }),
        );
        let affected_entities = after
            .tracks()
            .iter()
            .filter(|track| project.track(track.id()).is_none())
            .map(|track| 1 + track.clips().len() + track.chain().len() + track.automation().len())
            .sum::<usize>()
            + after
                .mixer()
                .sends()
                .len()
                .saturating_sub(project.mixer().sends().len());
        return StructuredDiff {
            changes,
            impact: DiffImpact {
                affected_entities,
                destructive_effects: 0,
            },
        };
    }

    if let Command::SetCrossfade(command) = command {
        let changes = [command.left_clip, command.right_clip]
            .into_iter()
            .map(|clip| DiffChange {
                target: DiffTarget::Clip(clip),
                operation: DiffOperation::Set,
                before: clip_state(project, clip).map(DiffValue::Clip),
                after: clip_state(&after, clip).map(DiffValue::Clip),
                quantize_error_samples: None,
            })
            .collect();
        return StructuredDiff {
            changes,
            impact: DiffImpact {
                affected_entities: 2,
                destructive_effects: 0,
            },
        };
    }

    if let Command::ClearAutomation(command) = command {
        let Some(lane) = find_lane(project, &command.target).ok() else {
            return StructuredDiff::empty();
        };
        let lane_id = lane.id();
        let changes = lane
            .points()
            .iter()
            .copied()
            .enumerate()
            .map(|(index, point)| DiffChange {
                target: DiffTarget::AutomationPoint {
                    lane: lane_id,
                    index,
                },
                operation: DiffOperation::Delete,
                before: Some(DiffValue::AutomationPoint(point)),
                after: None,
                quantize_error_samples: None,
            })
            .collect::<Vec<_>>();
        let affected_entities = changes.len();
        return StructuredDiff {
            changes,
            impact: DiffImpact {
                affected_entities,
                destructive_effects: affected_entities,
            },
        };
    }

    let change = match command {
        Command::ReorderTrack(command) => DiffChange {
            target: DiffTarget::Track(command.track),
            operation: DiffOperation::Set,
            before: project.track(command.track).cloned().map(DiffValue::Track),
            after: after.track(command.track).cloned().map(DiffValue::Track),
            quantize_error_samples: None,
        },
        Command::ReorderPluginChain(command) => DiffChange {
            target: DiffTarget::Track(command.track),
            operation: DiffOperation::Move,
            before: project
                .track(command.track)
                .map(|track| DiffValue::EffectChain(track.chain().to_vec())),
            after: after
                .track(command.track)
                .map(|track| DiffValue::EffectChain(track.chain().to_vec())),
            quantize_error_samples: None,
        },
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
        Command::SetMediaStorage(command) => DiffChange {
            target: DiffTarget::Media(command.media),
            operation: DiffOperation::Set,
            before: project
                .media_asset(command.media)
                .cloned()
                .map(DiffValue::MediaAsset),
            after: after
                .media_asset(command.media)
                .cloned()
                .map(DiffValue::MediaAsset),
            quantize_error_samples: None,
        },
        Command::SetTempo(_) => {
            tempo_map_change(DiffTarget::Project, DiffOperation::Set, project, &after)
        }
        Command::SetLoopRegion(_) => DiffChange {
            target: DiffTarget::Project,
            operation: DiffOperation::Set,
            before: Some(DiffValue::LoopRegion(project.loop_region())),
            after: Some(DiffValue::LoopRegion(after.loop_region())),
            quantize_error_samples: None,
        },
        Command::AddTempoChange(command) => tempo_map_change(
            DiffTarget::TempoChange(command.id),
            DiffOperation::Add,
            project,
            &after,
        ),
        Command::MoveTempoChange(command) => tempo_map_change(
            DiffTarget::TempoChange(command.id),
            DiffOperation::Move,
            project,
            &after,
        ),
        Command::SetTempoChangeBpm(command) => tempo_map_change(
            DiffTarget::TempoChange(command.id),
            DiffOperation::Set,
            project,
            &after,
        ),
        Command::DeleteTempoChange(command) => tempo_map_change(
            DiffTarget::TempoChange(command.id),
            DiffOperation::Delete,
            project,
            &after,
        ),
        Command::SetTimeSignature(_) => {
            meter_map_change(DiffTarget::Project, DiffOperation::Set, project, &after)
        }
        Command::AddMeterChange(command) => meter_map_change(
            DiffTarget::MeterChange(command.id),
            DiffOperation::Add,
            project,
            &after,
        ),
        Command::MoveMeterChange(command) => meter_map_change(
            DiffTarget::MeterChange(command.id),
            DiffOperation::Move,
            project,
            &after,
        ),
        Command::SetMeterChangeValue(command) => meter_map_change(
            DiffTarget::MeterChange(command.id),
            DiffOperation::Set,
            project,
            &after,
        ),
        Command::DeleteMeterChange(command) => meter_map_change(
            DiffTarget::MeterChange(command.id),
            DiffOperation::Delete,
            project,
            &after,
        ),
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
        Command::RenameTrack(command) => DiffChange {
            target: DiffTarget::Track(command.track),
            operation: DiffOperation::Set,
            before: project.track(command.track).cloned().map(DiffValue::Track),
            after: after.track(command.track).cloned().map(DiffValue::Track),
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
        Command::SetClipStretch(command) => DiffChange {
            target: DiffTarget::Clip(command.clip_id),
            operation: DiffOperation::Set,
            before: clip_state(project, command.clip_id).map(DiffValue::Clip),
            after: clip_state(&after, command.clip_id).map(DiffValue::Clip),
            quantize_error_samples: None,
        },
        Command::SetClipPitch(command) => DiffChange {
            target: DiffTarget::Clip(command.clip),
            operation: DiffOperation::Set,
            before: clip_state(project, command.clip).map(DiffValue::Clip),
            after: clip_state(&after, command.clip).map(DiffValue::Clip),
            quantize_error_samples: None,
        },
        Command::SetClipLoop(command) => DiffChange {
            target: DiffTarget::Clip(command.clip),
            operation: DiffOperation::Set,
            before: clip_state(project, command.clip).map(DiffValue::Clip),
            after: clip_state(&after, command.clip).map(DiffValue::Clip),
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
        Command::AddNotes(command) => midi_note_change(project, &after, command.clip),
        Command::DeleteNotes(command) => midi_note_change(project, &after, command.clip),
        Command::MoveNotes(command) => midi_note_change(project, &after, command.clip),
        Command::ResizeNotes(command) => midi_note_change(project, &after, command.clip),
        Command::SetNoteVelocity(command) => midi_note_change(project, &after, command.clip),
        Command::AddMidiEvents(command) => midi_event_change(project, &after, command.clip),
        Command::DeleteMidiEvents(command) => midi_event_change(project, &after, command.clip),
        Command::MoveMidiEvents(command) => midi_event_change(project, &after, command.clip),
        Command::SetMidiEventValue(command) => midi_event_change(project, &after, command.clip),
        Command::AddAutomationPoint(command) => {
            let before_lane = find_lane(project, &command.target).ok();
            let Some(after_lane) = find_lane(&after, &command.target).ok() else {
                return StructuredDiff::empty();
            };
            let index = before_lane.map_or(0, |lane| {
                lane.points()
                    .iter()
                    .zip(after_lane.points())
                    .position(|(before, after)| before != after)
                    .unwrap_or(lane.points().len())
            });
            let Some(point) = after_lane.points().get(index).copied() else {
                return StructuredDiff::empty();
            };
            DiffChange {
                target: DiffTarget::AutomationPoint {
                    lane: after_lane.id(),
                    index,
                },
                operation: DiffOperation::Add,
                before: None,
                after: Some(DiffValue::AutomationPoint(point)),
                quantize_error_samples: None,
            }
        }
        Command::RemoveEffect(command) => DiffChange {
            target: DiffTarget::Effect(command.instance),
            operation: DiffOperation::Delete,
            before: find_effect(project, command.instance)
                .ok()
                .cloned()
                .map(DiffValue::Effect),
            after: None,
            quantize_error_samples: None,
        },
        Command::InsertEffect(command) => DiffChange {
            target: DiffTarget::Effect(command.instance),
            operation: DiffOperation::Add,
            before: None,
            after: find_effect(&after, command.instance)
                .ok()
                .cloned()
                .map(DiffValue::Effect),
            quantize_error_samples: None,
        },
        Command::SetEffectParam(command) => DiffChange {
            target: DiffTarget::Effect(command.instance),
            operation: DiffOperation::Set,
            before: find_effect(project, command.instance)
                .ok()
                .and_then(|effect| effect.params().get(&command.param_id).copied())
                .map(DiffValue::EffectParam),
            after: find_effect(&after, command.instance)
                .ok()
                .and_then(|effect| effect.params().get(&command.param_id).copied())
                .map(DiffValue::EffectParam),
            quantize_error_samples: None,
        },
        Command::SetPluginMedia(command) => DiffChange {
            target: DiffTarget::Effect(command.instance),
            operation: DiffOperation::Set,
            before: find_effect(project, command.instance)
                .ok()
                .cloned()
                .map(DiffValue::Effect),
            after: find_effect(&after, command.instance)
                .ok()
                .cloned()
                .map(DiffValue::Effect),
            quantize_error_samples: None,
        },
        Command::SetEffectEnabled(command) => DiffChange {
            target: DiffTarget::Effect(command.instance),
            operation: DiffOperation::Set,
            before: find_effect(project, command.instance)
                .ok()
                .cloned()
                .map(DiffValue::Effect),
            after: find_effect(&after, command.instance)
                .ok()
                .cloned()
                .map(DiffValue::Effect),
            quantize_error_samples: None,
        },
        Command::UpdateAutomationPoint(command) => {
            let lane = find_lane(project, &command.target).ok();
            let lane_id = lane.map(AutomationLane::id);
            DiffChange {
                target: lane_id.map_or(DiffTarget::Project, |lane| DiffTarget::AutomationPoint {
                    lane,
                    index: command.point_index,
                }),
                operation: DiffOperation::Set,
                before: Some(DiffValue::AutomationPoint(command.expected)),
                after: Some(DiffValue::AutomationPoint(AutomationPoint {
                    at: command.at,
                    value: command.value,
                    curve: command.expected.curve,
                })),
                quantize_error_samples: None,
            }
        }
        Command::DeleteAutomationPoint(command) => {
            let lane = find_lane(project, &command.target).ok();
            let lane_id = lane.map(AutomationLane::id);
            DiffChange {
                target: lane_id.map_or(DiffTarget::Project, |lane| DiffTarget::AutomationPoint {
                    lane,
                    index: command.point_index,
                }),
                operation: DiffOperation::Delete,
                before: Some(DiffValue::AutomationPoint(command.expected)),
                after: None,
                quantize_error_samples: None,
            }
        }
        Command::UpsertSend(command) => {
            let route = |state: &Project| {
                state
                    .mixer()
                    .sends()
                    .iter()
                    .find(|route| {
                        route.source == command.source && route.destination == command.destination
                    })
                    .cloned()
            };
            DiffChange {
                target: DiffTarget::Project,
                operation: DiffOperation::Set,
                before: route(project).map(DiffValue::SendRoute),
                after: route(&after).map(DiffValue::SendRoute),
                quantize_error_samples: None,
            }
        }
        Command::RemoveSend(command) => DiffChange {
            target: DiffTarget::Project,
            operation: DiffOperation::Delete,
            before: project
                .mixer()
                .sends()
                .iter()
                .find(|route| {
                    route.source == command.source && route.destination == command.destination
                })
                .cloned()
                .map(DiffValue::SendRoute),
            after: None,
            quantize_error_samples: None,
        },
        Command::SetCreativeIntent(command) => DiffChange {
            target: DiffTarget::CreativeIntent(command.intent),
            operation: DiffOperation::Set,
            before: project
                .creative_intent(command.intent)
                .cloned()
                .map(DiffValue::CreativeIntent),
            after: after
                .creative_intent(command.intent)
                .cloned()
                .map(DiffValue::CreativeIntent),
            quantize_error_samples: None,
        },
        Command::SetCreativeIntentVector(command) => DiffChange {
            target: DiffTarget::CreativeIntent(command.intent),
            operation: DiffOperation::Set,
            before: project
                .creative_intent(command.intent)
                .cloned()
                .map(DiffValue::CreativeIntent),
            after: after
                .creative_intent(command.intent)
                .cloned()
                .map(DiffValue::CreativeIntent),
            quantize_error_samples: None,
        },
        Command::DuplicateClip(command) => DiffChange {
            target: DiffTarget::Clip(command.new_clip_id),
            operation: DiffOperation::Add,
            before: None,
            after: clip_state(&after, command.new_clip_id).map(DiffValue::Clip),
            quantize_error_samples: None,
        },
        Command::SetClipMuted(command) => DiffChange {
            target: DiffTarget::Clip(command.clip_id),
            operation: DiffOperation::Set,
            before: clip_state(project, command.clip_id).map(DiffValue::Clip),
            after: clip_state(&after, command.clip_id).map(DiffValue::Clip),
            quantize_error_samples: None,
        },
        Command::SetClipColor(command) => DiffChange {
            target: DiffTarget::Clip(command.clip_id),
            operation: DiffOperation::Set,
            before: clip_state(project, command.clip_id).map(DiffValue::Clip),
            after: clip_state(&after, command.clip_id).map(DiffValue::Clip),
            quantize_error_samples: None,
        },
        Command::AddMarker(command) => DiffChange {
            target: DiffTarget::Marker(command.marker_id),
            operation: DiffOperation::Add,
            before: None,
            after: after
                .markers()
                .iter()
                .find(|m| m.id == command.marker_id)
                .cloned()
                .map(DiffValue::Marker),
            quantize_error_samples: None,
        },
        Command::MoveMarker(command) => DiffChange {
            target: DiffTarget::Marker(command.marker_id),
            operation: DiffOperation::Move,
            before: project
                .markers()
                .iter()
                .find(|m| m.id == command.marker_id)
                .cloned()
                .map(DiffValue::Marker),
            after: after
                .markers()
                .iter()
                .find(|m| m.id == command.marker_id)
                .cloned()
                .map(DiffValue::Marker),
            quantize_error_samples: None,
        },
        Command::RenameMarker(command) => DiffChange {
            target: DiffTarget::Marker(command.marker_id),
            operation: DiffOperation::Set,
            before: project
                .markers()
                .iter()
                .find(|m| m.id == command.marker_id)
                .cloned()
                .map(DiffValue::Marker),
            after: after
                .markers()
                .iter()
                .find(|m| m.id == command.marker_id)
                .cloned()
                .map(DiffValue::Marker),
            quantize_error_samples: None,
        },
        Command::DeleteMarker(command) => DiffChange {
            target: DiffTarget::Marker(command.marker_id),
            operation: DiffOperation::Delete,
            before: project
                .markers()
                .iter()
                .find(|m| m.id == command.marker_id)
                .cloned()
                .map(DiffValue::Marker),
            after: None,
            quantize_error_samples: None,
        },
        Command::UpsertChord(command) => {
            let before = chord_value(project, command.chord.id);
            DiffChange {
                target: DiffTarget::Chord(command.chord.id),
                operation: if before.is_some() {
                    DiffOperation::Set
                } else {
                    DiffOperation::Add
                },
                before,
                after: chord_value(&after, command.chord.id),
                quantize_error_samples: None,
            }
        }
        Command::DeleteChord(command) => DiffChange {
            target: DiffTarget::Chord(command.chord_id),
            operation: DiffOperation::Delete,
            before: chord_value(project, command.chord_id),
            after: None,
            quantize_error_samples: None,
        },
        // Handled by the multi-change branch above; kept total for exhaustiveness.
        Command::ReplaceChords(_) => DiffChange {
            target: DiffTarget::Project,
            operation: DiffOperation::Set,
            before: None,
            after: None,
            quantize_error_samples: None,
        },
        Command::UpsertKeySignature(command) => {
            let before = key_signature_value(project, command.key.id);
            DiffChange {
                target: DiffTarget::KeySignature(command.key.id),
                operation: if before.is_some() {
                    DiffOperation::Set
                } else {
                    DiffOperation::Add
                },
                before,
                after: key_signature_value(&after, command.key.id),
                quantize_error_samples: None,
            }
        }
        Command::DeleteKeySignature(command) => DiffChange {
            target: DiffTarget::KeySignature(command.key_id),
            operation: DiffOperation::Delete,
            before: key_signature_value(project, command.key_id),
            after: None,
            quantize_error_samples: None,
        },
        Command::ConformNotes(command) => midi_note_change(project, &after, command.clip_id),
        Command::QuantizeNotes(command) => DiffChange {
            target: DiffTarget::Clip(command.clip_id),
            operation: DiffOperation::Set,
            before: midi_content(project, command.clip_id)
                .ok()
                .map(|m| DiffValue::Notes(m.notes.clone())),
            after: midi_content(&after, command.clip_id)
                .ok()
                .map(|m| DiffValue::Notes(m.notes.clone())),
            quantize_error_samples: None,
        },
        Command::TransposeNotes(command) => DiffChange {
            target: DiffTarget::Clip(command.clip_id),
            operation: DiffOperation::Set,
            before: midi_content(project, command.clip_id)
                .ok()
                .map(|m| DiffValue::Notes(m.notes.clone())),
            after: midi_content(&after, command.clip_id)
                .ok()
                .map(|m| DiffValue::Notes(m.notes.clone())),
            quantize_error_samples: None,
        },
        Command::HumanizeNotes(command) => DiffChange {
            target: DiffTarget::Clip(command.clip_id),
            operation: DiffOperation::Set,
            before: midi_content(project, command.clip_id)
                .ok()
                .map(|m| DiffValue::Notes(m.notes.clone())),
            after: midi_content(&after, command.clip_id)
                .ok()
                .map(|m| DiffValue::Notes(m.notes.clone())),
            quantize_error_samples: None,
        },
        Command::LegatoNotes(command) => DiffChange {
            target: DiffTarget::Clip(command.clip_id),
            operation: DiffOperation::Set,
            before: midi_content(project, command.clip_id)
                .ok()
                .map(|m| DiffValue::Notes(m.notes.clone())),
            after: midi_content(&after, command.clip_id)
                .ok()
                .map(|m| DiffValue::Notes(m.notes.clone())),
            quantize_error_samples: None,
        },
        Command::SetClipReversed(command) => DiffChange {
            target: DiffTarget::Clip(command.clip_id),
            operation: DiffOperation::Set,
            before: clip_state(project, command.clip_id).map(DiffValue::Clip),
            after: clip_state(&after, command.clip_id).map(DiffValue::Clip),
            quantize_error_samples: None,
        },
        _ => return StructuredDiff::empty(),
    };

    let affected_entities = match command {
        Command::AddMediaAsset(_)
        | Command::AddTrack(_)
        | Command::SetTrackParam(_)
        | Command::RenameTrack(_)
        | Command::InsertEffect(_)
        | Command::SetEffectParam(_)
        | Command::SetEffectEnabled(_)
        | Command::SetPluginMedia(_)
        | Command::SetCreativeIntent(_)
        | Command::SetCreativeIntentVector(_) => 1,
        Command::ReorderPluginChain(command) => project
            .track(command.track)
            .map_or(0, |track| track.chain().len()),
        Command::DeleteTrack(command) => project
            .track(command.track)
            .map_or(1, |track| 1usize.saturating_add(track.clips().len())),
        Command::SplitClip(_) => 2,
        _ => 1,
    };
    let destructive_effects = match command {
        Command::DeleteTrack(_)
        | Command::RemoveEffect(_)
        | Command::DeleteClip(_)
        | Command::DeleteAutomationPoint(_)
        | Command::DeleteMarker(_)
        | Command::DeleteChord(_)
        | Command::DeleteKeySignature(_) => 1,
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

fn validate_intent_scope_structure(scope: &IntentScope) -> Result<(), CommandError> {
    if let IntentScope::Section {
        start_sample,
        end_sample,
        ..
    } = scope
        && start_sample >= end_sample
    {
        return Err(ProjectError::InvalidIntentSection.into());
    }
    Ok(())
}

fn validate_intent_scope(project: &Project, scope: &IntentScope) -> Result<(), CommandError> {
    validate_intent_scope_structure(scope)?;
    match scope {
        IntentScope::Project => Ok(()),
        IntentScope::Track { track }
        | IntentScope::Section {
            track: Some(track), ..
        } => {
            require_track(project, *track)?;
            Ok(())
        }
        IntentScope::Section { track: None, .. } => Ok(()),
    }
}

fn require_track(project: &Project, id: TrackId) -> Result<&Track, CommandError> {
    project.track(id).ok_or(CommandError::TrackNotFound(id))
}

fn require_clip(project: &Project, id: ClipId) -> Result<(TrackId, &Clip), CommandError> {
    project.clip(id).ok_or(CommandError::ClipNotFound(id))
}

fn validate_crossfade(command: &SetCrossfade, project: &Project) -> Result<(), CommandError> {
    command.len.validate()?;
    let track = require_track(project, command.track)?;
    let left = require_crossfade_clip(project, track, command.track, command.left_clip)?;
    let right = require_crossfade_clip(project, track, command.track, command.right_clip)?;
    if !matches!(left.content, ClipContent::Audio(_)) {
        return Err(CommandError::CrossfadeRequiresAudio(left.id));
    }
    if !matches!(right.content, ClipContent::Audio(_)) {
        return Err(CommandError::CrossfadeRequiresAudio(right.id));
    }

    let tempo_map = project.meta().tempo_map();
    let (left_start, left_end) = clip_sample_range(left, tempo_map)?;
    let (right_start, right_end) = clip_sample_range(right, tempo_map)?;
    if left_start >= right_start || left_end > right_end {
        return Err(CommandError::CrossfadeInvalidOrder);
    }

    let mut timeline_order = track
        .clips()
        .iter()
        .map(|clip| {
            (
                clip.placement.resolve_to_sample(tempo_map).get(),
                clip.id.as_uuid(),
                clip.id,
            )
        })
        .collect::<Vec<_>>();
    timeline_order.sort_unstable_by_key(|(start, id, _)| (*start, *id));
    let left_index = timeline_order
        .iter()
        .position(|(_, _, id)| *id == command.left_clip)
        .expect("crossfade left clip was resolved on the track");
    let right_index = timeline_order
        .iter()
        .position(|(_, _, id)| *id == command.right_clip)
        .expect("crossfade right clip was resolved on the track");
    if right_index != left_index + 1 {
        return Err(CommandError::CrossfadeNotAdjacent);
    }

    let overlap_samples = left_end.saturating_sub(right_start);
    if overlap_samples <= 0 {
        return Err(CommandError::CrossfadeNoOverlap);
    }
    if duration_is_zero(command.len) {
        return Ok(());
    }
    if overlap_samples < 2 {
        return Err(CommandError::CrossfadeTooShort);
    }
    let left_samples = resolve_duration_samples(command.len, left.placement, tempo_map)?;
    let right_samples = resolve_duration_samples(command.len, right.placement, tempo_map)?;
    if left_samples != overlap_samples || right_samples != overlap_samples {
        return Err(CommandError::CrossfadeLengthMismatch {
            expected_samples: overlap_samples,
            left_samples,
            right_samples,
        });
    }
    Ok(())
}

fn require_crossfade_clip<'a>(
    project: &Project,
    track: &'a Track,
    track_id: TrackId,
    clip_id: ClipId,
) -> Result<&'a Clip, CommandError> {
    if let Some(clip) = track.clips().iter().find(|clip| clip.id == clip_id) {
        return Ok(clip);
    }
    if project.clip(clip_id).is_some() {
        Err(CommandError::CrossfadeTrackMismatch {
            track: track_id,
            clip: clip_id,
        })
    } else {
        Err(CommandError::ClipNotFound(clip_id))
    }
}

fn clip_sample_range(clip: &Clip, tempo_map: &TempoMap) -> Result<(i64, i64), CommandError> {
    let start = clip.placement.resolve_to_sample(tempo_map).get();
    let end = match clip.extent {
        ClipExtent::Samples { len } => crate::SampleTime::new(start)?.checked_add(len)?.get(),
        ClipExtent::Musical { len } => {
            let start_beat = match clip.placement {
                ClipPlacement::Musical { start } => start,
                ClipPlacement::Absolute { start } => tempo_map.sample_to_beat(start),
            };
            tempo_map
                .beat_to_sample(start_beat.checked_add(len.get())?)
                .get()
        }
    };
    Ok((start, end))
}

fn resolve_duration_samples(
    duration: DurationValue,
    placement: ClipPlacement,
    tempo_map: &TempoMap,
) -> Result<i64, CommandError> {
    match duration {
        DurationValue::Samples(samples) => Ok(samples),
        DurationValue::Musical(len) => {
            let start_beat = match placement {
                ClipPlacement::Musical { start } => start,
                ClipPlacement::Absolute { start } => tempo_map.sample_to_beat(start),
            };
            let start = placement.resolve_to_sample(tempo_map).get();
            let end = tempo_map
                .beat_to_sample(start_beat.checked_add(len.get())?)
                .get();
            Ok(end.saturating_sub(start))
        }
    }
}

fn require_media(project: &Project, id: MediaId) -> Result<(), CommandError> {
    if project.pool().iter().any(|asset| asset.id() == id) {
        Ok(())
    } else {
        Err(CommandError::MediaNotFound(id))
    }
}

fn midi_content(project: &Project, id: ClipId) -> Result<&MidiClipContent, CommandError> {
    let (track, clip) = require_clip(project, id)?;
    match &clip.content {
        ClipContent::Midi(midi) => Ok(midi),
        _ => Err(CommandError::IncompatibleTrack {
            track,
            kind: TrackKind::Audio,
        }),
    }
}

fn midi_content_mut(
    project: &mut Project,
    id: ClipId,
) -> Result<&mut MidiClipContent, CommandError> {
    let (track, clip) = project.clip_mut(id).ok_or(CommandError::ClipNotFound(id))?;
    match &mut clip.content {
        ClipContent::Midi(midi) => Ok(midi),
        _ => Err(CommandError::IncompatibleTrack {
            track,
            kind: TrackKind::Audio,
        }),
    }
}

fn validate_notes(notes: &[Note]) -> Result<(), CommandError> {
    for note in notes {
        note.start.validate()?;
        note.len.validate()?;
        validate_velocity(note.velocity)?;
    }
    Ok(())
}

fn validate_velocity(velocity: u8) -> Result<(), CommandError> {
    if velocity == 0 {
        return Err(ClipModelError::NegativeDuration {
            field: "midi velocity",
            value: 0,
        }
        .into());
    }
    Ok(())
}

fn ensure_notes_exist(
    project: &Project,
    clip: ClipId,
    requested: &[Note],
) -> Result<(), CommandError> {
    validate_notes(requested)?;
    let mut remaining = midi_content(project, clip)?.notes.clone();
    for note in requested {
        let Some(index) = remaining.iter().position(|candidate| candidate == note) else {
            return Err(CommandError::ClipNotFound(clip));
        };
        remaining.remove(index);
    }
    Ok(())
}

fn replace_notes(
    project: &mut Project,
    clip: ClipId,
    requested: &[Note],
    mut replacement: impl FnMut(Note) -> Option<Note>,
) -> Result<(), CommandError> {
    ensure_notes_exist(project, clip, requested)?;
    let midi = midi_content_mut(project, clip)?;
    for note in requested {
        let index = midi
            .notes
            .iter()
            .position(|candidate| candidate == note)
            .ok_or(CommandError::ClipNotFound(clip))?;
        let original = midi.notes.remove(index);
        if let Some(note) = replacement(original) {
            midi.notes.push(note);
        }
    }
    sort_notes(midi);
    Ok(())
}

fn sort_notes(midi: &mut MidiClipContent) {
    midi.notes
        .sort_by_key(|note| (note.start.get(), note.key, note.len.get(), note.velocity));
}

fn validate_midi_events(events: &[MidiEvent]) -> Result<(), CommandError> {
    for event in events {
        event.validate()?;
    }
    Ok(())
}

fn validate_midi_event_indices(
    project: &Project,
    clip: ClipId,
    indices: &[usize],
) -> Result<(), CommandError> {
    let count = midi_content(project, clip)?.events.len();
    let mut sorted = indices.to_vec();
    sorted.sort_unstable();
    for (position, &index) in sorted.iter().enumerate() {
        if index >= count {
            return Err(CommandError::MidiEventIndexOutOfBounds { index, count });
        }
        if position > 0 && sorted[position - 1] == index {
            return Err(CommandError::DuplicateMidiEventIndex(index));
        }
    }
    Ok(())
}

fn sort_midi_events(midi: &mut MidiClipContent) {
    midi.events.sort_by_key(|event| event.at.get());
}

fn midi_note_change(project: &Project, after: &Project, clip: ClipId) -> DiffChange {
    DiffChange {
        target: DiffTarget::Clip(clip),
        operation: DiffOperation::Set,
        before: midi_content(project, clip)
            .ok()
            .map(|midi| DiffValue::Notes(midi.notes.clone())),
        after: midi_content(after, clip)
            .ok()
            .map(|midi| DiffValue::Notes(midi.notes.clone())),
        quantize_error_samples: None,
    }
}

fn midi_event_change(project: &Project, after: &Project, clip: ClipId) -> DiffChange {
    DiffChange {
        target: DiffTarget::Clip(clip),
        operation: DiffOperation::Set,
        before: midi_content(project, clip)
            .ok()
            .map(|midi| DiffValue::MidiEvents(midi.events.clone())),
        after: midi_content(after, clip)
            .ok()
            .map(|midi| DiffValue::MidiEvents(midi.events.clone())),
        quantize_error_samples: None,
    }
}

/// Allocates the next never-used `track_uuid:ordinal` slot for one effect chain.
///
/// v3.2 §: `stable_slot_id` is the chain's *semantic* slot, tracked across replace and
/// reorder, and is the second key `reconnect_automation_lane` falls back to. Deriving it
/// from the insert position instead made a mid-chain insert reuse the slot of the effect
/// it displaced, so an automation lane whose exact instance was gone could reconnect to
/// the wrong plug-in. Ordinals therefore only ever grow: the slot is assigned once and
/// travels with the instance.
fn next_effect_slot(track: TrackId, chain: &[EffectInstance]) -> String {
    let prefix = format!("{}:", track.as_uuid());
    let highest = chain
        .iter()
        .filter_map(|effect| effect.stable_slot_id().strip_prefix(&prefix))
        .filter_map(|ordinal| ordinal.parse::<u64>().ok())
        .max();
    let next = highest.map_or(0, |ordinal| ordinal.saturating_add(1));
    format!("{prefix}{next}")
}

fn parse_plugin_id(value: &str) -> Result<PluginId, CommandError> {
    let (backend, id) = value.split_once(':').ok_or(CommandError::InvalidPluginId)?;
    if id.trim().is_empty() {
        return Err(CommandError::InvalidPluginId);
    }
    let backend = match backend {
        "builtin" => PluginBackendKind::BuiltIn,
        "clap" => PluginBackendKind::Clap,
        "vst3" => PluginBackendKind::Vst3,
        "au" => PluginBackendKind::Au,
        _ => return Err(CommandError::InvalidPluginId),
    };
    Ok(PluginId {
        backend,
        id: id.to_owned(),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ParsedAutomationTarget {
    Plugin {
        instance: InstanceId,
        param_id: String,
    },
    TrackFader(TrackId),
    TrackPan(TrackId),
}

fn parse_automation_target(value: &str) -> Result<ParsedAutomationTarget, CommandError> {
    if let Some(track_target) = value.strip_prefix("track:") {
        let (track, parameter) = track_target
            .rsplit_once(':')
            .ok_or(CommandError::InvalidAutomationTarget)?;
        let track = Uuid::parse_str(track).map_err(|_| CommandError::InvalidAutomationTarget)?;
        return match parameter {
            "fader" => Ok(ParsedAutomationTarget::TrackFader(TrackId::from_uuid(
                track,
            ))),
            "pan" => Ok(ParsedAutomationTarget::TrackPan(TrackId::from_uuid(track))),
            _ => Err(CommandError::InvalidAutomationTarget),
        };
    }
    let (instance, param_id) = value
        .split_once(':')
        .ok_or(CommandError::InvalidAutomationTarget)?;
    if param_id.trim().is_empty() {
        return Err(CommandError::InvalidAutomationTarget);
    }
    let instance = Uuid::parse_str(instance).map_err(|_| CommandError::InvalidAutomationTarget)?;
    Ok(ParsedAutomationTarget::Plugin {
        instance: InstanceId::from_uuid(instance),
        param_id: param_id.to_owned(),
    })
}

fn ensure_automation_target_exists(project: &Project, target: &str) -> Result<(), CommandError> {
    match parse_automation_target(target)? {
        ParsedAutomationTarget::Plugin { instance, .. } => {
            find_effect(project, instance)?;
        }
        ParsedAutomationTarget::TrackFader(track) | ParsedAutomationTarget::TrackPan(track) => {
            require_track(project, track)?;
        }
    }
    Ok(())
}

fn resolve_automation_target(
    project: &Project,
    value: &str,
) -> Result<(TrackId, AutomationTarget, AutomationLaneId), CommandError> {
    match parse_automation_target(value)? {
        ParsedAutomationTarget::Plugin { instance, param_id } => {
            let (track, effect) = find_effect_with_track(project, instance)?;
            let lane_id = derived_lane_id(instance.as_uuid(), param_id.as_bytes());
            Ok((
                track,
                AutomationTarget::Plugin {
                    instance_id: instance,
                    stable_slot_id: effect.stable_slot_id().to_owned(),
                    plugin_id: effect.plugin_id().clone(),
                    param_id,
                },
                lane_id,
            ))
        }
        ParsedAutomationTarget::TrackFader(track) => {
            require_track(project, track)?;
            Ok((
                track,
                AutomationTarget::TrackFader { track },
                derived_lane_id(track.as_uuid(), b"fader"),
            ))
        }
        ParsedAutomationTarget::TrackPan(track) => {
            require_track(project, track)?;
            Ok((
                track,
                AutomationTarget::TrackPan { track },
                derived_lane_id(track.as_uuid(), b"pan"),
            ))
        }
    }
}

fn automation_target_matches(parsed: &ParsedAutomationTarget, target: &AutomationTarget) -> bool {
    match (parsed, target) {
        (
            ParsedAutomationTarget::Plugin { instance, param_id },
            AutomationTarget::Plugin {
                instance_id,
                param_id: target_param,
                ..
            },
        ) => instance == instance_id && param_id == target_param,
        (
            ParsedAutomationTarget::TrackFader(parsed_track),
            AutomationTarget::TrackFader { track },
        )
        | (ParsedAutomationTarget::TrackPan(parsed_track), AutomationTarget::TrackPan { track }) => {
            parsed_track == track
        }
        _ => false,
    }
}

fn find_effect(project: &Project, id: InstanceId) -> Result<&EffectInstance, CommandError> {
    project
        .tracks()
        .iter()
        .flat_map(Track::chain)
        .find(|effect| effect.id() == id)
        .ok_or(CommandError::EffectNotFound(id))
}

fn find_effect_with_track(
    project: &Project,
    id: InstanceId,
) -> Result<(TrackId, &EffectInstance), CommandError> {
    project
        .tracks()
        .iter()
        .find_map(|track| {
            track
                .chain()
                .iter()
                .find(|effect| effect.id() == id)
                .map(|effect| (track.id(), effect))
        })
        .ok_or(CommandError::EffectNotFound(id))
}

fn find_effect_mut(
    project: &mut Project,
    id: InstanceId,
) -> Result<&mut EffectInstance, CommandError> {
    for track in project.tracks_mut() {
        if let Some(index) = track.chain().iter().position(|effect| effect.id() == id) {
            return Ok(&mut track.chain_mut()[index]);
        }
    }
    Err(CommandError::EffectNotFound(id))
}

fn find_lane<'a>(project: &'a Project, target: &str) -> Result<&'a AutomationLane, CommandError> {
    let parsed = parse_automation_target(target)?;
    project
        .tracks()
        .iter()
        .flat_map(Track::automation)
        .find(|lane| automation_target_matches(&parsed, lane.target()))
        .ok_or(CommandError::InvalidAutomationTarget)
}

fn find_lane_mut<'a>(
    project: &'a mut Project,
    target: &str,
) -> Result<&'a mut AutomationLane, CommandError> {
    let parsed = parse_automation_target(target)?;
    for track in project.tracks_mut() {
        if let Some(index) = track
            .automation()
            .iter()
            .position(|lane| automation_target_matches(&parsed, lane.target()))
        {
            return Ok(&mut track.automation_mut()[index]);
        }
    }
    Err(CommandError::InvalidAutomationTarget)
}

fn derived_instance_id(track: TrackId, index: usize) -> InstanceId {
    InstanceId::from_uuid(Uuid::from_u128(
        track.as_uuid().as_u128() ^ (index as u128).wrapping_add(1),
    ))
}

fn derived_lane_id(target: Uuid, parameter: &[u8]) -> AutomationLaneId {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in parameter {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    AutomationLaneId::from_uuid(Uuid::from_u128(target.as_u128() ^ u128::from(hash)))
}

fn validate_curve_shape(curve: CurveShape) -> Result<(), CommandError> {
    if let CurveShape::Bezier { tension } = curve
        && !tension.is_finite()
    {
        return Err(ClipModelError::NonFiniteValue {
            field: "automation curve tension",
            value: tension,
        }
        .into());
    }
    Ok(())
}

fn validate_automation_value(
    target: &ParsedAutomationTarget,
    value: f64,
) -> Result<(), CommandError> {
    validate_automation_finite(value)?;
    match target {
        ParsedAutomationTarget::TrackFader(_) => validate_track_gain_db(value)?,
        ParsedAutomationTarget::TrackPan(_) => {
            Pan::new(value)?;
        }
        ParsedAutomationTarget::Plugin { .. } => {}
    }
    Ok(())
}

fn validate_automation_finite(value: f64) -> Result<(), CommandError> {
    if !value.is_finite() {
        return Err(ClipModelError::NonFiniteValue {
            field: "automation value",
            value,
        }
        .into());
    }
    Ok(())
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
            validate_track_gain_db(value.get())?;
        }
        TrackParam::Pan(value) => {
            Pan::new(value.get())?;
        }
        TrackParam::Mute(_) | TrackParam::Solo(_) => {}
        TrackParam::PitchBendRange(value) if !(1..=24).contains(&value) => {
            return Err(ProjectError::InvalidPitchBendRange(value).into());
        }
        TrackParam::PitchBendRange(_) => {}
    }
    Ok(())
}

fn validate_track_gain_db(value: f64) -> Result<(), CommandError> {
    Db::new(value)?;
    if !is_track_gain_db_valid(value) {
        return Err(CommandError::TrackGainOutOfRange {
            value,
            min: TRACK_GAIN_MIN_DB,
            max: TRACK_GAIN_MAX_DB,
        });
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
    let looped_end = command.edge == Edge::End
        && matches!(&original.content, ClipContent::Audio(audio) if audio.looped);
    if looped_end {
        let (_, clip) = project
            .clip_mut(command.clip)
            .ok_or(CommandError::ClipNotFound(command.clip))?;
        clip.extent = extent_from_duration(command.new_length);
        return Ok(());
    }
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
    BeatTick::new(split)?;
    let mut left_notes = Vec::new();
    let mut right_notes = Vec::new();
    for note in &left.notes {
        let start = note.start.get().checked_sub(left.local_start.get()).ok_or(
            TimeModelError::ArithmeticOverflow {
                kind: "MIDI local position",
            },
        )?;
        let end = start.saturating_add(note.len.get());
        let visible_start = start.max(0);
        if visible_start < split {
            let len = end.min(split) - visible_start;
            if len > 0 {
                left_notes.push(Note {
                    start: BeatTick::new(visible_start)?,
                    len: BeatTick::new(len)?,
                    key: note.key,
                    velocity: note.velocity,
                    channel: note.channel,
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
                    channel: note.channel,
                });
            }
        }
    }
    left.notes = left_notes;
    let mut left_events = Vec::new();
    let mut right_events = Vec::new();
    for event in &left.events {
        let at = event.at.get().checked_sub(left.local_start.get()).ok_or(
            TimeModelError::ArithmeticOverflow {
                kind: "MIDI local position",
            },
        )?;
        if at < 0 {
            // Events before local_start are outside this clip's visible time.
            continue;
        } else if at < split {
            left_events.push(MidiEvent {
                at: BeatTick::new(at)?,
                kind: event.kind,
                channel: event.channel,
            });
        } else {
            right_events.push(MidiEvent {
                at: BeatTick::new(at - split)?,
                kind: event.kind,
                channel: event.channel,
            });
        }
    }
    left.events = left_events;
    left.local_start = BeatTick::ZERO;
    right.events = right_events;
    left.local_len = BeatTick::new(left.local_len.get().min(split))?;
    right.notes = right_notes;
    // Notes and events above were rebased to the new clip's zero origin. Keep
    // local_start aligned with that coordinate system instead of adding the
    // split a second time.
    right.local_start = BeatTick::ZERO;
    right.local_len = BeatTick::new(right.local_len.get().saturating_sub(split))?;
    Ok(())
}

fn trim_midi_start(midi: &mut MidiClipContent, removed: i64) -> Result<(), CommandError> {
    let mut notes = Vec::new();
    for note in &midi.notes {
        let start = note.start.get().checked_sub(midi.local_start.get()).ok_or(
            TimeModelError::ArithmeticOverflow {
                kind: "MIDI local position",
            },
        )?;
        let end = start.saturating_add(note.len.get());
        if end > removed {
            notes.push(Note {
                start: BeatTick::new(start.max(removed) - removed)?,
                len: BeatTick::new(end - start.max(removed))?,
                key: note.key,
                velocity: note.velocity,
                channel: note.channel,
            });
        }
    }
    midi.notes = notes;
    let mut events = Vec::new();
    for event in &midi.events {
        let at = event.at.get().checked_sub(midi.local_start.get()).ok_or(
            TimeModelError::ArithmeticOverflow {
                kind: "MIDI local position",
            },
        )?;
        if at >= removed {
            events.push(MidiEvent {
                at: BeatTick::new(at - removed)?,
                kind: event.kind,
                channel: event.channel,
            });
        }
    }
    midi.events = events;
    // Notes and events were shifted to the trimmed clip's zero origin.
    midi.local_start = BeatTick::ZERO;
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
                channel: note.channel,
            });
        }
    }
    midi.notes = notes;
    midi.events.retain(|event| event.at.get() < retained);
    midi.local_len = BeatTick::new(midi.local_len.get().min(retained))?;
    Ok(())
}

fn read_track_param(track: &Track, template: TrackParam) -> TrackParam {
    match template {
        TrackParam::Volume(_) => TrackParam::Volume(track.volume()),
        TrackParam::Pan(_) => TrackParam::Pan(track.pan()),
        TrackParam::Mute(_) => TrackParam::Mute(track.mute()),
        TrackParam::Solo(_) => TrackParam::Solo(track.solo()),
        TrackParam::PitchBendRange(_) => TrackParam::PitchBendRange(track.pitch_bend_range()),
    }
}

fn clip_state(project: &Project, clip: ClipId) -> Option<ClipState> {
    project.clip(clip).map(|(track, clip)| ClipState {
        track,
        clip: clip.clone(),
    })
}

fn tempo_map_change(
    target: DiffTarget,
    operation: DiffOperation,
    before: &Project,
    after: &Project,
) -> DiffChange {
    DiffChange {
        target,
        operation,
        before: Some(DiffValue::TempoMap(before.meta().tempo_map().clone())),
        after: Some(DiffValue::TempoMap(after.meta().tempo_map().clone())),
        quantize_error_samples: None,
    }
}

fn meter_map_change(
    target: DiffTarget,
    operation: DiffOperation,
    before: &Project,
    after: &Project,
) -> DiffChange {
    DiffChange {
        target,
        operation,
        before: Some(DiffValue::MeterMap(before.meta().meter_map().clone())),
        after: Some(DiffValue::MeterMap(after.meta().meter_map().clone())),
        quantize_error_samples: None,
    }
}

fn fade_at(clip: &Clip, edge: Edge) -> Option<Fade> {
    match edge {
        Edge::Start => clip.fades.fade_in,
        Edge::End => clip.fades.fade_out,
    }
}

impl CommandKind {
    /// Returns true if this command kind represents a structural change rather than a parameter adjustment.
    pub fn is_structural(self) -> bool {
        !matches!(
            self,
            CommandKind::SetTrackParam
                | CommandKind::RenameTrack
                | CommandKind::SetFade
                | CommandKind::SetCrossfade
                | CommandKind::SetClipGain
                | CommandKind::SetEffectParam
                | CommandKind::SetEffectEnabled
                | CommandKind::SetPluginMedia
                | CommandKind::LoadPluginPreset
                | CommandKind::SetTempo
                | CommandKind::SetTempoChangeBpm
                | CommandKind::SetTimeSignature
                | CommandKind::SetMeterChangeValue
                | CommandKind::SetClipStretch
                | CommandKind::AddAutomationPoint
                | CommandKind::UpdateAutomationPoint
                | CommandKind::DeleteAutomationPoint
                | CommandKind::SetAutomationCurve
                | CommandKind::SetCreativeIntent
                | CommandKind::SetCreativeIntentVector
                | CommandKind::SetClipTimebase
        )
    }
}

/// Phase 3.5: Validate that a new command batch satisfies the refinement routing restrictions
/// against a parent command batch.
pub fn validate_refine_routing(
    parent_batch: &crate::Batch,
    new_batch: &crate::Batch,
    routing: crate::RefineRouting,
) -> Result<(), CommandError> {
    match routing {
        crate::RefineRouting::Replace => {
            // Replace allows any structural or parameter changes.
            Ok(())
        }
        crate::RefineRouting::Extend => {
            // Extend requires that the new batch has at least the same number of commands
            // as the parent batch, and the prefix of the new batch exactly matches the parent.
            if new_batch.commands.len() < parent_batch.commands.len() {
                return Err(CommandError::RoutingViolation(
                    "Extend routing cannot delete commands from the parent batch".to_owned(),
                ));
            }
            for (index, parent_command) in parent_batch.commands.iter().enumerate() {
                if &new_batch.commands[index] != parent_command {
                    return Err(CommandError::RoutingViolation(
                        "Extend routing cannot modify existing commands in the parent batch"
                            .to_owned(),
                    ));
                }
            }
            Ok(())
        }
        crate::RefineRouting::Adjust => {
            // Adjust requires that the new batch has the exact same number of commands as the parent,
            // the command kinds must match in order, and any structural command must be identical.
            if new_batch.commands.len() != parent_batch.commands.len() {
                return Err(CommandError::RoutingViolation(
                    "Adjust routing must preserve the exact command count of the parent batch"
                        .to_owned(),
                ));
            }
            for (index, parent_command) in parent_batch.commands.iter().enumerate() {
                let new_command = &new_batch.commands[index];
                if parent_command.kind() != new_command.kind() {
                    return Err(CommandError::RoutingViolation(format!(
                        "Adjust routing cannot change command kind at index {} (expected {:?}, found {:?})",
                        index,
                        parent_command.kind(),
                        new_command.kind()
                    )));
                }
                if parent_command.kind().is_structural() && parent_command != new_command {
                    return Err(CommandError::RoutingViolation(format!(
                        "Adjust routing cannot modify structural command {:?} at index {}",
                        parent_command.kind(),
                        index
                    )));
                }
            }
            Ok(())
        }
    }
}
