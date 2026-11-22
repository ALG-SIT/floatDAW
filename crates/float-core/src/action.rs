//! Shared Action Registry metadata for every human and machine entry point.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{COMMAND_KINDS, CommandAvailability, CommandKind, PermissionClass, command_capability};

/// Stable identifier used by UI, shortcuts, AI tools, MCP, history, and help.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(transparent)]
pub struct ActionId(String);

impl ActionId {
    /// Creates a caller-defined stable identifier.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Creates the canonical action identifier for one command kind.
    pub fn for_command(kind: CommandKind) -> Self {
        Self(format!("command.{}", command_key(kind)))
    }

    /// Returns the wire identifier.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Entry point that requested an action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionSource {
    /// Pointer or touch UI.
    Ui,
    /// Keyboard shortcut or command palette.
    Keyboard,
    /// MIDI controller mapping.
    Midi,
    /// In-process AI planning or adoption.
    Ai,
    /// External Model Context Protocol client.
    Mcp,
    /// User-authored macro.
    Macro,
}

/// User-visible risk classification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionRisk {
    /// Reversible normal edit.
    Safe,
    /// Reversible edit that removes or replaces material.
    Destructive,
    /// Operation that cannot be restored by project Undo.
    Irreversible,
}

/// Primary entity scope used for discovery and target clarification.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionScope {
    /// Project metadata or project-wide state.
    Project,
    /// One track.
    Track,
    /// One clip.
    Clip,
    /// One effect or instrument device.
    Device,
    /// Current heterogeneous selection.
    Selection,
}

/// Where an action should normally be surfaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActionDiscoverability {
    /// Frequent first-level action.
    Primary,
    /// Appears when its target exists or is selected.
    Contextual,
    /// Available through detail views, search, or automation.
    Advanced,
}

/// Non-authoritative prerequisite used to guide action discovery.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ActionPrecondition {
    /// The command implementation must be available for the requested mode.
    CommandAvailable,
    /// At least one target of this kind should exist.
    TargetExists {
        /// Kind of entity expected by the action.
        scope: ActionScope,
    },
}

/// Metadata for one action argument.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ActionParameterDefinition {
    /// Stable parameter name inside the command payload.
    pub id: String,
    /// Short label suitable for generated UI.
    pub label: String,
    /// Whether callers must provide the value.
    pub required: bool,
}

/// Registry item shared by all action entry points.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ActionDefinition {
    /// Stable action identifier.
    pub id: ActionId,
    /// Short result-oriented label.
    pub label: String,
    /// Plain-language description.
    pub description: String,
    /// Published command kind executed by this definition.
    pub command_kind: CommandKind,
    /// Primary target scope.
    pub scope: ActionScope,
    /// Typed parameters; command JSON Schema remains authoritative.
    pub parameters: Vec<ActionParameterDefinition>,
    /// Discovery hints checked before showing an action.
    pub preconditions: Vec<ActionPrecondition>,
    /// User-visible risk.
    pub risk: ActionRisk,
    /// Default Undo/history label.
    pub undo_label: String,
    /// Normal presentation level.
    pub discoverability: ActionDiscoverability,
}

/// Returns the complete registry in the same stable order as `COMMAND_KINDS`.
pub fn action_registry() -> Vec<ActionDefinition> {
    COMMAND_KINDS
        .iter()
        .copied()
        .map(action_definition)
        .collect()
}

/// Returns registry metadata for one command kind.
pub fn action_definition(kind: CommandKind) -> ActionDefinition {
    let capability = command_capability(kind);
    let scope = command_scope(kind);
    let label = command_label(kind);
    let risk = match capability.permission_class() {
        PermissionClass::Safe => ActionRisk::Safe,
        PermissionClass::Destructive => ActionRisk::Destructive,
    };
    let discoverability = match capability.availability() {
        CommandAvailability::Available => match scope {
            ActionScope::Project => ActionDiscoverability::Primary,
            ActionScope::Track | ActionScope::Clip => ActionDiscoverability::Contextual,
            ActionScope::Device | ActionScope::Selection => ActionDiscoverability::Advanced,
        },
        _ => ActionDiscoverability::Advanced,
    };
    let mut preconditions = vec![ActionPrecondition::CommandAvailable];
    if scope != ActionScope::Project {
        preconditions.push(ActionPrecondition::TargetExists { scope });
    }
    ActionDefinition {
        id: ActionId::for_command(kind),
        label: label.to_owned(),
        description: format!(
            "Executes the {label} project edit through the shared transaction pipeline."
        ),
        command_kind: kind,
        scope,
        parameters: Vec::new(),
        preconditions,
        risk,
        undo_label: label.to_owned(),
        discoverability,
    }
}

fn command_key(kind: CommandKind) -> String {
    let debug = format!("{kind:?}");
    let mut output = String::with_capacity(debug.len() + 8);
    for (index, character) in debug.chars().enumerate() {
        if character.is_ascii_uppercase() && index > 0 {
            output.push('_');
        }
        output.push(character.to_ascii_lowercase());
    }
    output
}

fn command_label(kind: CommandKind) -> &'static str {
    use CommandKind::*;
    match kind {
        AddMediaAsset => "Add media",
        SetMediaStorage => "Change media storage",
        DuplicateTracks => "Duplicate tracks",
        CreateTrackGroup => "Create track group",
        UngroupTracks => "Ungroup tracks",
        SetTrackGroupCollapsed => "Set group visibility",
        AddTrack => "Add track",
        ReorderTrack => "Reorder track",
        DeleteTrack => "Delete track",
        RenameTrack => "Rename track",
        SetTrackParam => "Adjust track",
        AddClip => "Add clip",
        MoveClip => "Move clip",
        SplitClip => "Split clip",
        TrimClip => "Trim clip",
        SetFade => "Adjust fade",
        SetCrossfade => "Adjust crossfade",
        SetClipGain => "Adjust clip volume",
        SetClipTimebase => "Change clip timebase",
        DeleteClip => "Delete clip",
        SetTempo => "Change tempo",
        SetLoopRegion => "Set loop region",
        AddTempoChange => "Add tempo change",
        MoveTempoChange => "Move tempo change",
        SetTempoChangeBpm => "Adjust tempo change",
        DeleteTempoChange => "Delete tempo change",
        SetTimeSignature => "Change time signature",
        AddMeterChange => "Add meter change",
        MoveMeterChange => "Move meter change",
        SetMeterChangeValue => "Adjust meter change",
        DeleteMeterChange => "Delete meter change",
        SetClipStretch => "Adjust clip timing",
        SetClipPitch => "Adjust clip pitch",
        SetClipLoop => "Set clip loop",
        AddNotes => "Add notes",
        DeleteNotes => "Delete notes",
        MoveNotes => "Move notes",
        ResizeNotes => "Resize notes",
        SetNoteVelocity => "Adjust note velocity",
        AddMidiEvents => "Add MIDI events",
        DeleteMidiEvents => "Delete MIDI events",
        MoveMidiEvents => "Move MIDI events",
        SetMidiEventValue => "Adjust MIDI event",
        InsertEffect => "Add effect",
        RemoveEffect => "Remove effect",
        SetEffectParam => "Adjust effect",
        SetEffectEnabled => "Enable effect",
        SetPluginMedia => "Assign instrument sample",
        LoadPluginPreset => "Load effect preset",
        ReplacePluginChain => "Replace effects",
        ReorderPluginChain => "Reorder effects",
        AddAutomationPoint => "Add automation point",
        UpdateAutomationPoint => "Adjust automation point",
        DeleteAutomationPoint => "Delete automation point",
        SetAutomationCurve => "Adjust automation",
        ClearAutomation => "Clear automation",
        UpsertSend => "Adjust send",
        RemoveSend => "Remove send",
        SetCreativeIntent => "Set creative intent",
        SetCreativeIntentVector => "Update creative intent",
        DuplicateClip => "Duplicate clip",
        SetClipMuted => "Mute clip",
        SetClipColor => "Color clip",
        AddMarker => "Add marker",
        MoveMarker => "Move marker",
        RenameMarker => "Rename marker",
        DeleteMarker => "Delete marker",
        UpsertChord => "Edit chord",
        DeleteChord => "Delete chord",
        ReplaceChords => "Replace chords",
        UpsertKeySignature => "Edit key signature",
        DeleteKeySignature => "Delete key signature",
        ConformNotes => "Conform notes to harmony",
        QuantizeNotes => "Quantize notes",
        TransposeNotes => "Transpose notes",
        HumanizeNotes => "Humanize notes",
        LegatoNotes => "Make notes legato",
        SetClipReversed => "Reverse clip",
    }
}

fn command_scope(kind: CommandKind) -> ActionScope {
    use CommandKind::*;
    match kind {
        AddMediaAsset
        | SetMediaStorage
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
        | AddTrack
        | SetCreativeIntent
        | SetCreativeIntentVector
        | AddMarker
        | MoveMarker
        | RenameMarker
        | DeleteMarker
        | UpsertChord
        | DeleteChord
        | ReplaceChords
        | UpsertKeySignature
        | DeleteKeySignature => ActionScope::Project,
        CreateTrackGroup | UngroupTracks | SetTrackGroupCollapsed | DuplicateTracks => {
            ActionScope::Selection
        }
        ReorderTrack | DeleteTrack | RenameTrack | SetTrackParam | UpsertSend | RemoveSend => {
            ActionScope::Track
        }
        AddClip | MoveClip | SplitClip | TrimClip | SetFade | SetCrossfade | SetClipGain
        | SetClipTimebase | DeleteClip | SetClipStretch | SetClipPitch | SetClipLoop | AddNotes
        | DeleteNotes | MoveNotes | ResizeNotes | SetNoteVelocity | AddMidiEvents
        | DeleteMidiEvents | MoveMidiEvents | SetMidiEventValue | DuplicateClip | SetClipMuted
        | SetClipColor | QuantizeNotes | TransposeNotes | HumanizeNotes | LegatoNotes
        | SetClipReversed | ConformNotes => ActionScope::Clip,
        InsertEffect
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
        | ClearAutomation => ActionScope::Device,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn registry_covers_every_command_once_with_stable_ids() {
        let registry = action_registry();
        assert_eq!(registry.len(), COMMAND_KINDS.len());
        let ids: HashSet<_> = registry.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids.len(), registry.len());
        assert!(ids.contains("command.set_effect_param"));
        assert!(ids.contains("command.update_automation_point"));
        assert!(ids.contains("command.delete_automation_point"));
        assert!(ids.contains("command.reorder_plugin_chain"));
        assert_eq!(
            command_capability(CommandKind::DeleteAutomationPoint).permission_class(),
            PermissionClass::Destructive
        );
        assert_eq!(
            command_capability(CommandKind::ReorderPluginChain).permission_class(),
            PermissionClass::Safe
        );
    }
}
