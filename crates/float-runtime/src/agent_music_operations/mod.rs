//! Music intent operations for the shared Agent API (ADR-0110).
//!
//! Four reads (`project_summary`, `inspect_track`, `read_notes`, `list_sounds`)
//! and six edits (`create_midi_part`, `write_notes`, `set_track_mix`,
//! `set_instrument`, `add_effect`, `set_effect_params`). The caller names
//! tracks and effects by name or short ID and writes notes in the
//! `float-notes-v1` notation; this module resolves the targets, checks the
//! values, and compiles one CommandBus `Batch`.
//!
//! [`compile_music_edit`] and [`read_music_state`] take only a `Project`, so the
//! Partner harness can run them against a Draft-applied project without
//! committing. [`call`] is the shared-operation entry point that commits.

mod edit;
mod grid;
mod notation;
mod read;
mod resolve;
#[cfg(test)]
mod tests;

pub(crate) use resolve::{
    SoundCatalog, bar_range_samples, expand_short_ids, qualified_id, resolve_track_uuid,
};

use crate::facade::{DesktopError, DesktopFacade};
use float_core::{ApplyContext, Batch, Project};
use float_tools::{AgentToolDescription, ToolError, ToolErrorCode, ToolResult};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TrackArgs {
    /// Track name (case-insensitive, exact), short ID such as "t:3f2a", or full UUID.
    track: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReadNotesArgs {
    /// Track name or short ID.
    track: String,
    /// Bar range such as "1-8" or "3". At most 64 bars. Omit for the track's whole range.
    #[serde(default)]
    bars: Option<String>,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ListSoundsKind {
    Instrument,
    Effect,
    Preset,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ListSoundsSource {
    Builtin,
    Plugin,
    Preset,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListSoundsArgs {
    /// What to list: playable instruments, effects, or factory sampler presets.
    kind: ListSoundsKind,
    /// Case-insensitive text matched against names and IDs.
    #[serde(default)]
    query: Option<String>,
    /// Restrict to one source; omit to compare all sources.
    #[serde(default)]
    source: Option<ListSoundsSource>,
    /// Number of matching entries to skip (default 0).
    #[serde(default)]
    offset: usize,
    /// Maximum entries (1-100, default 30).
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CreateMidiPartArgs {
    /// Name of the new MIDI track.
    name: String,
    /// Instrument name or ID returned by list_sounds.
    instrument: String,
    /// Bars the part covers, such as "1-4". At most 64 bars.
    bars: String,
    /// Notes in float-notes-v1: one per line, `bar:beat pitch length [velocity] [ch=N]`, e.g. `1:1 C4 1 96`.
    /// Beats count quarter notes from 1 and may be decimals or fractions (`2.5`, `1+1/3`).
    /// Length is in quarter notes (`1/2`). Pitch is a name (C4 = 60, F#3, Bb2) or 0-127.
    /// `ch=N` (1-16) sets the MIDI channel and is printed only when it is not channel 1 (drums use ch=10).
    /// A note belongs to the bars where it starts; it may sustain past the last bar and the clip is extended to hold it.
    notes: String,
    /// Track fader gain in dB (-90 to +6). Omit for 0 dB.
    #[serde(default)]
    gain_db: Option<f64>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum WriteMode {
    /// Add the notes and keep what is already there.
    #[default]
    Append,
    /// Delete the existing notes that start inside `bars`, then add the notes.
    ReplaceRange,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WriteNotesArgs {
    /// MIDI track name or short ID.
    track: String,
    /// Bars to write, such as "5-8". Every note must start inside this range; it may sustain past the last bar.
    bars: String,
    /// Notes in float-notes-v1 (see create_midi_part).
    notes: String,
    /// `append` (default) keeps existing notes; `replace_range` removes notes starting in `bars` first.
    #[serde(default)]
    mode: WriteMode,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetTrackMixArgs {
    /// Track name or short ID.
    track: String,
    /// Absolute post-effect fader gain in dB (-90 to +6). Not with gain_change_db.
    /// On the master this also changes the level after its limiter; remeasure
    /// the complete output instead of treating the limiter ceiling as output peak.
    #[serde(default)]
    gain_db: Option<f64>,
    /// Relative gain change in dB (e.g. -3). Not with gain_db.
    #[serde(default)]
    gain_change_db: Option<f64>,
    /// Pan from -1 (left) to 1 (right).
    #[serde(default)]
    pan: Option<f64>,
    #[serde(default)]
    mute: Option<bool>,
    #[serde(default)]
    solo: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetInstrumentArgs {
    /// MIDI track name or short ID.
    track: String,
    /// Instrument name or ID. See list_sounds.
    instrument: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AddEffectArgs {
    /// Track name or short ID.
    track: String,
    /// Effect name or ID, e.g. "Float Reverb". See list_sounds.
    effect: String,
    /// Place among the track's effects, 0 = first (the instrument is not counted). Default: last.
    #[serde(default)]
    position: Option<usize>,
    /// Parameter name -> value, in each parameter's unit (see inspect_track for names and ranges).
    #[serde(default)]
    params: Option<BTreeMap<String, f64>>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetEffectParamsArgs {
    /// Effect ID such as "fx:91c0", from inspect_track.
    effect: String,
    /// Parameter name -> value, in each parameter's unit.
    #[serde(default)]
    params: Option<BTreeMap<String, f64>>,
    /// false bypasses the effect, true enables it.
    #[serde(default)]
    enabled: Option<bool>,
}

fn decode<T: serde::de::DeserializeOwned>(params: Value) -> ToolResult<T> {
    float_tools::decode_operation_arguments(
        params,
        "Invalid music operation arguments; consult get_agent_tools.",
    )
}

fn description<T: JsonSchema>(method: &str, text: &str) -> AgentToolDescription {
    AgentToolDescription {
        method: method.to_owned(),
        description: text.to_owned(),
        parameters: serde_json::to_value(schemars::schema_for!(T))
            .unwrap_or_else(|_| json!({"type":"object","additionalProperties":false})),
    }
}

/// Describes the music intent operations.
pub(crate) fn descriptions() -> Vec<AgentToolDescription> {
    vec![
        description::<NoArgs>(
            "project_summary",
            "Read tempo, meter, song length in bars, markers, and every track (short ID, name, kind, instrument, gain, pan, mute/solo, effect count, clip bars, note count).",
        ),
        description::<TrackArgs>(
            "inspect_track",
            "Read one track in detail: clips, instrument, effect chain with effect IDs (fx:xxxx), and each built-in parameter's current value, unit, and range.",
        ),
        description::<ReadNotesArgs>(
            "read_notes",
            "Read a track's notes in float-notes-v1 text (one `bar:beat pitch length velocity` per line). The output can be passed back to write_notes unchanged.",
        ),
        description::<ListSoundsArgs>(
            "list_sounds",
            "List sounds by kind (instrument, effect, or preset), preferring external plug-ins over built-ins: registered external sounds come first, then unregistered installed plug-ins (with registration_hint), then built-ins. Filter by source or query. Returns source counts, scan status, and next_offset for paging.",
        ),
        description::<CreateMidiPartArgs>(
            "create_midi_part",
            "Create a MIDI track with an instrument and a clip of notes in one undoable step. Returns short IDs for display and full instance_id/instrument_instance_id UUIDs for follow-up plug-in sound operations.",
        ),
        description::<WriteNotesArgs>(
            "write_notes",
            "Write notes into bars of an existing MIDI track, appending or replacing the notes that start in the range. Notes starting outside the range are untouched. Text from read_notes can be written back with the same bars.",
        ),
        description::<SetTrackMixArgs>(
            "set_track_mix",
            "Set a track's gain (absolute or relative dB), pan, mute, or solo.",
        ),
        description::<SetInstrumentArgs>(
            "set_instrument",
            "Change the instrument of a MIDI track. Returns full instance_id/instrument_instance_id UUIDs for follow-up plug-in sound operations. Replacing an existing instrument rebuilds the effect chain and is undoable.",
        ),
        description::<AddEffectArgs>(
            "add_effect",
            "Insert an effect on a track, optionally at a position and with initial parameter values. Returns full instance_id/effect_instance_id UUIDs for follow-up plug-in sound operations.",
        ),
        description::<SetEffectParamsArgs>(
            "set_effect_params",
            "Set built-in effect parameters by name (by effect ID) or bypass/enable it. For external AU/VST3 numeric parameters, call get_parameter_metadata and set_plugin_parameter with an exact returned ID and value within its reported range.",
        ),
    ]
}

/// Whether `method` is a music operation, and if so whether it edits the project.
pub(crate) fn requires_execution(method: &str) -> Option<bool> {
    Some(match method {
        "project_summary" | "inspect_track" | "read_notes" | "list_sounds" => false,
        "create_midi_part" | "write_notes" | "set_track_mix" | "set_instrument" | "add_effect"
        | "set_effect_params" => true,
        _ => return None,
    })
}

/// One compiled edit, ready to dry-run or commit.
#[derive(Debug)]
pub(crate) struct CompiledEdit {
    pub batch: Batch,
    /// One-line description of what will change.
    pub summary: String,
    /// Musical warnings that do not block the edit.
    pub warnings: Vec<String>,
    /// Positions or lengths that were rounded to the tick grid.
    pub rounding: Vec<String>,
    /// Short IDs of what the edit creates (`track`, `effect`, ...).
    pub created: Map<String, Value>,
    /// Whether the batch contains a destructive command (needs approval to commit).
    #[allow(dead_code)] // read by the Partner harness to ask for approval first
    pub destructive: bool,
    /// What the edit cannot preserve (empty for edits that lose nothing). Also in `warnings`.
    pub losses: Vec<String>,
}

/// Compiles one edit operation against `project` without committing.
pub(crate) fn compile_music_edit(
    method: &str,
    params: Value,
    project: &Project,
    catalog: &SoundCatalog,
) -> ToolResult<CompiledEdit> {
    edit::compile(method, params, project, catalog)
}

/// Whether this operation resolves a plug-in or reports catalog names/availability.
pub(crate) fn uses_sound_catalog(method: &str) -> bool {
    matches!(
        method,
        "create_midi_part"
            | "set_instrument"
            | "add_effect"
            | "project_summary"
            | "inspect_track"
            | "list_sounds"
    )
}

/// Answers one read operation from `project`.
pub(crate) fn read_music_state(
    method: &str,
    params: Value,
    project: &Project,
    catalog: &SoundCatalog,
) -> ToolResult<Value> {
    read::read(method, params, project, catalog)
}

pub(crate) fn commit_error(error: DesktopError) -> ToolError {
    if let Some(refusal) = error.graph_activation_refusal() {
        return refusal;
    }
    match error {
        DesktopError::Tool(error) => error,
        DesktopError::Service(float_engine::EngineServiceThreadError::Service(
            float_engine::EngineServiceError::Command(command),
        )) => match command {
            float_core::CommandError::StaleDraft { base, current } => ToolError::new(
                ToolErrorCode::StaleDraft,
                "The project changed while the edit was being prepared. Nothing was changed.",
            )
            .with_detail("expected_revision", json!(base))
            .with_detail("current_revision", json!(current))
            .with_hint("Read the project again and repeat the edit."),
            float_core::CommandError::ConfirmationRequired { .. } => ToolError::new(
                ToolErrorCode::ConfirmationRequired,
                "This irreversible edit needs explicit approval. Nothing was changed.",
            ),
            float_core::CommandError::DestructiveNotAllowed => ToolError::new(
                ToolErrorCode::PermissionDenied,
                "This connection cannot execute irreversible edits. Nothing was changed.",
            ),
            float_core::CommandError::ExecuteNotAllowed | float_core::CommandError::ReadOnly => {
                ToolError::new(
                    ToolErrorCode::PermissionDenied,
                    "The connection's permission does not allow this edit. Nothing was changed.",
                )
            }
            other => ToolError::new(
                ToolErrorCode::Validation,
                format!("The edit was rejected: {other}"),
            ),
        },
        _ => ToolError::new(
            ToolErrorCode::Internal,
            "The edit could not be committed. Nothing was changed.",
        ),
    }
}

fn commit(
    facade: &DesktopFacade,
    sounds: &SoundCatalog,
    method: &str,
    params: Value,
    context: ApplyContext,
) -> ToolResult<Value> {
    let (project, base_revision) = facade.project_snapshot().map_err(commit_error)?;
    let edit = compile_music_edit(method, params, &project, sounds)?;
    let commit = facade
        .apply_batch_with_context(edit.batch, base_revision, context)
        .map_err(commit_error)?;
    let save_result = facade.save_project_result();
    let saved = save_result.as_ref().is_ok_and(|result| {
        !result.plugin_state_capture_incomplete && !result.plugin_state_capture_deferred
    });
    let capture_incomplete = save_result
        .as_ref()
        .is_ok_and(|result| result.plugin_state_capture_incomplete);
    let capture_deferred = save_result
        .as_ref()
        .is_ok_and(|result| result.plugin_state_capture_deferred);
    let failed_instances = save_result
        .as_ref()
        .map(|result| result.plugin_state_capture_failed_instances.clone())
        .unwrap_or_default();
    let track_id = edit.created.get("track_id").cloned();
    let mut result = json!({
        "outcome": if saved { "committed" } else { "committed_save_failed" },
        "summary": edit.summary,
        "warnings": edit.warnings,
        "losses": edit.losses,
        "rounding": edit.rounding,
        "history_entry_id": serde_json::to_value(commit.history_entry_id).unwrap_or(Value::Null),
        "base_revision": base_revision.get(),
        "revision": commit.revision,
        "created": Value::Object(edit.created),
        "plugin_state_capture_incomplete": capture_incomplete,
        "plugin_state_capture_deferred": capture_deferred,
        "plugin_state_capture_failed_instances": failed_instances,
        "save_error": if saved { Value::Null } else if capture_incomplete || capture_deferred { json!("The edit is committed, but plugin state capture was incomplete or deferred. Stop playback and retry save_project; unavailable plugins retain their previous state.") } else { json!("The edit is committed, but saving the project failed. Retry save_project.") },
    });
    if method == "write_notes" {
        result["track_id"] = track_id.unwrap_or(Value::Null);
    }
    Ok(result)
}

/// Executes a music operation. `None` means another registry owns `method`.
pub(crate) fn call(
    facade: &DesktopFacade,
    sounds: &SoundCatalog,
    method: &str,
    params: Value,
    context: ApplyContext,
) -> Option<ToolResult<Value>> {
    let edits = requires_execution(method)?;
    Some(if edits {
        commit(facade, sounds, method, params, context)
    } else {
        facade
            .project_snapshot()
            .map_err(commit_error)
            .and_then(|(project, _)| read_music_state(method, params, &project, sounds))
    })
}
