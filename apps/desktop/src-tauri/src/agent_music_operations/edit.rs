//! Edit operations. Each one resolves its targets, checks the values, and
//! compiles to a single CommandBus `Batch`; nothing here commits.

use super::grid::{BarGrid, BarRange, MAX_SPAN_BARS, clip_span, parse_bars};
use super::notation::{ParsedNotes, TimelineNote, format_quarters, parse_notes};
use super::read::track_kind_label;
use super::resolve::{
    SoundCatalog, SoundRole, builtin_params, check_param_value, effect_short_id, find_param,
    new_effect_short_id, new_track_short_id, qualified_id, resolve_effect, resolve_track,
    track_short_id,
};
use super::{
    AddEffectArgs, CompiledEdit, CreateMidiPartArgs, SetEffectParamsArgs, SetInstrumentArgs,
    SetTrackMixArgs, WriteMode, WriteNotesArgs, decode,
};
use float_core::{
    Actor, AddClip, AddNotes, AddTrack, ApplyBatchResult, ApplyContext, Batch, BeatTick,
    ClipContent, ClipExtent, ClipId, ClipPlacement, Command, CommandBus, CommandImpl,
    CommandPolicy, Db, DeleteNotes, InsertEffect, InstanceId, LoadPluginPreset, MidiClipContent,
    Note, Pan, PermissionClass, PermissionLevel, PluginBackendKind, PluginId, Project,
    ProjectRevision, ReplacePluginChain, SetEffectEnabled, SetEffectParam, SetPluginMedia,
    SetTrackParam, TRACK_GAIN_MAX_DB, TRACK_GAIN_MIN_DB, Timestamp, TrackId, TrackKind, TrackParam,
    command_capability,
};
use float_tools::{ToolError, ToolErrorCode, ToolResult};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

const MAX_NAME_CHARS: usize = 80;
const MAX_PARAMS: usize = 32;
const HOT_GAIN_DB: f64 = 6.0;
const QUIET_GAIN_DB: f64 = -40.0;
const DENSE_POLYPHONY: usize = 8;
const MAX_REPORTED_BAD_NOTES: usize = 8;

fn invalid(field: &str, message: impl Into<String>) -> ToolError {
    ToolError::new(ToolErrorCode::Validation, message).with_detail("field", json!(field))
}

fn command_error(error: float_core::CommandError) -> ToolError {
    ToolError::new(
        ToolErrorCode::Validation,
        format!("The edit was rejected: {error}"),
    )
    .with_hint("Nothing was changed. Check the target and values, then retry.")
}

/// Applies `batch` to a copy of `project` through the CommandBus and returns
/// the resulting project. Nothing is committed.
pub(crate) fn simulate(project: &Project, batch: &Batch) -> ToolResult<Project> {
    let mut bus = CommandBus::with_revision(project.clone(), ProjectRevision::ZERO);
    let context = ApplyContext::propose(
        Actor::AI {
            session_id: "dry-run".into(),
        },
        Timestamp::new(0),
        CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 1024),
    );
    match bus.apply_batch(batch.clone(), context) {
        Ok(ApplyBatchResult::Proposed(draft)) => Ok(draft.project().clone()),
        Ok(ApplyBatchResult::Committed(_)) => Err(ToolError::new(
            ToolErrorCode::Internal,
            "A dry run unexpectedly committed.",
        )),
        Err(error) => Err(command_error(error)),
    }
}

fn is_destructive(batch: &Batch) -> bool {
    batch.commands.iter().any(|command| {
        command_capability(command.kind()).permission_class() == PermissionClass::Destructive
    })
}

fn finish(
    project: &Project,
    batch: Batch,
    summary: String,
    warnings: Vec<String>,
    rounding: Vec<String>,
    created: Map<String, Value>,
) -> ToolResult<CompiledEdit> {
    simulate(project, &batch)?;
    Ok(CompiledEdit {
        destructive: is_destructive(&batch),
        batch,
        summary,
        warnings,
        rounding,
        created,
        losses: Vec::new(),
    })
}

fn gain_warning(db: f64, warnings: &mut Vec<String>) {
    if db > HOT_GAIN_DB {
        warnings.push(format!(
            "Gain {db:+.1} dB is above +{HOT_GAIN_DB:.0} dB and can clip the mix."
        ));
    } else if db < QUIET_GAIN_DB {
        warnings.push(format!(
            "Gain {db:+.1} dB is below {QUIET_GAIN_DB:.0} dB and is nearly silent."
        ));
    }
}

fn check_gain(db: f64, field: &str) -> ToolResult<()> {
    if !db.is_finite() || !(TRACK_GAIN_MIN_DB..=TRACK_GAIN_MAX_DB).contains(&db) {
        return Err(invalid(
            field,
            format!(
                "{field} must be a number between {TRACK_GAIN_MIN_DB} and {TRACK_GAIN_MAX_DB} dB."
            ),
        ));
    }
    Ok(())
}

fn check_name(name: &str) -> ToolResult<String> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(invalid(
            "name",
            format!("name must be 1-{MAX_NAME_CHARS} characters without control characters."),
        ));
    }
    Ok(name.to_owned())
}

fn note_position(grid: &BarGrid, tick: i64) -> String {
    let at = grid.locate(tick);
    format!(
        "bar {} beat {}",
        at.bar,
        format_quarters(at.offset + float_core::TICKS_PER_QUARTER)
    )
}

/// Rejects notes that start outside `range`. A note belongs to the bars where it
/// starts and may sustain past the last bar, exactly as `read_notes` reports it.
fn check_in_range(parsed: &ParsedNotes, range: &BarRange, grid: &BarGrid) -> ToolResult<()> {
    let mut errors = Vec::new();
    let mut total = 0;
    for (note, line) in parsed.notes.iter().zip(&parsed.lines) {
        if note.start >= range.start && note.start < range.end {
            continue;
        }
        total += 1;
        if errors.len() < MAX_REPORTED_BAD_NOTES {
            errors.push(json!({
                "line": line,
                "reason": format!(
                    "the note starts at {}, outside bars {}",
                    note_position(grid, note.start),
                    range.label()
                ),
            }));
        }
    }
    if total == 0 {
        return Ok(());
    }
    let first = errors[0].clone();
    Err(ToolError::new(
        ToolErrorCode::Validation,
        format!(
            "Cannot write the notes: line {}: {}{}",
            first["line"],
            first["reason"].as_str().unwrap_or(""),
            if total > 1 {
                format!(" ({total} notes start outside the range)")
            } else {
                String::new()
            }
        ),
    )
    .with_detail("field", json!("notes"))
    .with_detail("errors", Value::Array(errors))
    .with_hint("Every note must start inside `bars`; it may sustain past the last bar. No notes were changed."))
}

/// End tick of the clip that holds `range` and every note's tail.
fn clip_end_for(range: &BarRange, notes: &[TimelineNote]) -> i64 {
    notes
        .iter()
        .map(|n| n.start.saturating_add(n.len))
        .fold(range.end, i64::max)
}

/// Same-pitch overlaps and dense chords; these warn but do not block.
fn note_warnings(grid: &BarGrid, notes: &[TimelineNote], warnings: &mut Vec<String>) {
    if notes.is_empty() {
        return;
    }
    let mut by_pitch: Vec<&TimelineNote> = notes.iter().collect();
    by_pitch.sort_by_key(|n| (n.key, n.start));
    let mut overlaps = 0;
    let mut first = None;
    for pair in by_pitch.windows(2) {
        if pair[0].key == pair[1].key && pair[0].start + pair[0].len > pair[1].start {
            overlaps += 1;
            first.get_or_insert(pair[1].start);
        }
    }
    if let Some(at) = first {
        warnings.push(format!(
            "{overlaps} note(s) overlap another note of the same pitch (first at {}).",
            note_position(grid, at)
        ));
    }
    let mut events: Vec<(i64, i8)> = notes
        .iter()
        .flat_map(|n| [(n.start, 1), (n.start + n.len, -1)])
        .collect();
    events.sort();
    let (mut active, mut peak) = (0_i32, 0_i32);
    for (_, delta) in events {
        active += i32::from(delta);
        peak = peak.max(active);
    }
    if usize::try_from(peak).unwrap_or(0) > DENSE_POLYPHONY {
        warnings.push(format!("{peak} notes sound at once at the densest point."));
    }
}

/// Float Drums plays only its General MIDI pad notes; every other note is
/// silent. Models often write a kick as C1 (24) instead of C2 (36).
fn drum_pad_warnings(notes: &[TimelineNote], warnings: &mut Vec<String>) {
    let pads: Vec<u8> = (0..float_dsp::DRUM_PAD_COUNT)
        .filter_map(float_dsp::drum_pad_note)
        .collect();
    let silent = notes.iter().filter(|n| !pads.contains(&n.key)).count();
    if silent > 0 {
        let names = pads
            .iter()
            .map(|key| format!("{} ({key})", super::notation::format_pitch(*key)))
            .collect::<Vec<_>>()
            .join(", ");
        warnings.push(format!(
            "{silent} note(s) trigger no Float Drums pad and stay silent. Pads: {names}; kick C2 (36), snare D2 (38), closed hi-hat F#2 (42)."
        ));
    }
}

fn is_float_drums(plugin: &str) -> bool {
    plugin == "builtin:float.drums"
}

fn local_notes(notes: &[TimelineNote], clip_start: i64, local_start: i64) -> ToolResult<Vec<Note>> {
    notes
        .iter()
        .map(|n| {
            let start = BeatTick::new(n.start - clip_start + local_start)
                .map_err(|e| invalid("notes", e.to_string()))?;
            let len = BeatTick::new(n.len).map_err(|e| invalid("notes", e.to_string()))?;
            Ok(Note::with_channel(start, len, n.key, n.velocity, n.channel))
        })
        .collect()
}

fn plugin_id_from(qualified: &str) -> PluginId {
    let (backend, id) = qualified.split_once(':').unwrap_or(("builtin", qualified));
    PluginId {
        backend: match backend {
            "clap" => PluginBackendKind::Clap,
            "vst3" => PluginBackendKind::Vst3,
            "au" => PluginBackendKind::Au,
            _ => PluginBackendKind::BuiltIn,
        },
        id: id.to_owned(),
    }
}

fn require_midi<'a>(
    track: &'a float_core::Track,
    field: &str,
) -> ToolResult<&'a float_core::Track> {
    if track.kind() == TrackKind::Midi {
        Ok(track)
    } else {
        Err(invalid(
            field,
            format!(
                "Track \"{}\" is a {} track; notes can only be written to MIDI tracks.",
                track.name(),
                track_kind_label(track.kind())
            ),
        ))
    }
}

fn label_of(project: &Project, track: &float_core::Track) -> String {
    format!("{} \"{}\"", track_short_id(project, track), track.name())
}

// ---------------------------------------------------------------------------

fn create_midi_part(
    project: &Project,
    sounds: &SoundCatalog,
    args: CreateMidiPartArgs,
) -> ToolResult<CompiledEdit> {
    let name = check_name(&args.name)?;
    let grid = BarGrid::new(project.meta().meter_map());
    let range = parse_bars(&args.bars, &grid, MAX_SPAN_BARS)?;
    let instrument = sounds.find(&args.instrument, SoundRole::Instrument, "instrument")?;
    let parsed = parse_notes(&args.notes, &grid)?;
    check_in_range(&parsed, &range, &grid)?;
    if let Some(db) = args.gain_db {
        check_gain(db, "gain_db")?;
    }
    let mut warnings = Vec::new();
    if parsed.notes.is_empty() {
        warnings.push("The part has no notes.".to_owned());
    }
    if project
        .tracks()
        .iter()
        .any(|t| t.name().trim().eq_ignore_ascii_case(&name))
    {
        warnings.push(format!(
            "Another track is already named \"{name}\"; refer to tracks by short ID."
        ));
    }
    note_warnings(&grid, &parsed.notes, &mut warnings);
    if is_float_drums(&instrument.id) {
        drum_pad_warnings(&parsed.notes, &mut warnings);
    }
    if let Some(db) = args.gain_db {
        gain_warning(db, &mut warnings);
    }

    let track = TrackId::from_uuid(Uuid::new_v4());
    let clip = ClipId::from_uuid(Uuid::new_v4());
    let instance = InstanceId::from_uuid(Uuid::new_v4());
    let clip_end = clip_end_for(&range, &parsed.notes);
    let len = BeatTick::new(clip_end - range.start).map_err(|e| invalid("bars", e.to_string()))?;
    let mut commands = vec![
        Command::AddTrack(AddTrack {
            id: track,
            kind: TrackKind::Midi,
            name: name.clone(),
        }),
        Command::InsertEffect(InsertEffect {
            track,
            instance,
            plugin_id: instrument.id.clone(),
            at: 0,
        }),
    ];
    if let Some(db) = args.gain_db {
        commands.push(Command::SetTrackParam(SetTrackParam {
            track,
            value: TrackParam::Volume(Db::new(db).map_err(|e| invalid("gain_db", e.to_string()))?),
        }));
    }
    commands.push(Command::AddClip(AddClip {
        track,
        clip,
        placement: ClipPlacement::Musical {
            start: BeatTick::new(range.start).map_err(|e| invalid("bars", e.to_string()))?,
        },
        extent: ClipExtent::Musical { len },
        content: ClipContent::Midi(MidiClipContent {
            notes: local_notes(&parsed.notes, range.start, 0)?,
            events: Vec::new(),
            local_start: BeatTick::ZERO,
            local_len: len,
        }),
    }));
    let mut created = Map::new();
    created.insert(
        "track".into(),
        json!(new_track_short_id(project, track.as_uuid())),
    );
    created.insert("track_id".into(), json!(track.as_uuid().to_string()));
    created.insert(
        "instrument".into(),
        json!(new_effect_short_id(project, instance.as_uuid())),
    );
    created.insert(
        "instrument_instance_id".into(),
        json!(instance.as_uuid().to_string()),
    );
    created.insert("instance_id".into(), json!(instance.as_uuid().to_string()));
    let summary = format!(
        "Created MIDI track \"{name}\" ({}) with {} note(s) in bars {}.",
        instrument.name,
        parsed.notes.len(),
        range.label()
    );
    finish(
        project,
        Batch::new(format!("Create MIDI part \"{name}\""), commands),
        summary,
        warnings,
        parsed.rounding,
        created,
    )
}

struct ExistingNote {
    clip: ClipId,
    original: Note,
    timeline: TimelineNote,
}

fn write_notes(project: &Project, args: WriteNotesArgs) -> ToolResult<CompiledEdit> {
    let track = require_midi(resolve_track(project, &args.track, "track")?, "track")?;
    let grid = BarGrid::new(project.meta().meter_map());
    let range = parse_bars(&args.bars, &grid, MAX_SPAN_BARS)?;
    let parsed = parse_notes(&args.notes, &grid)?;
    check_in_range(&parsed, &range, &grid)?;
    if parsed.notes.is_empty() && args.mode == WriteMode::Append {
        return Err(invalid(
            "notes",
            "notes is empty; there is nothing to append.",
        ));
    }

    let tempo = project.meta().tempo_map();
    let needed_end = clip_end_for(&range, &parsed.notes);
    let mut covering = None;
    let mut existing = Vec::new();
    for clip in track.clips() {
        let ClipContent::Midi(midi) = &clip.content else {
            continue;
        };
        let (start, end) = clip_span(clip, tempo);
        if covering.is_none() && start <= range.start && end >= needed_end {
            covering = Some((clip.id, start, midi.local_start.get()));
        }
        for note in &midi.notes {
            let at = start + (note.start.get() - midi.local_start.get());
            if at >= range.start && at < range.end && at >= start && at < end {
                existing.push(ExistingNote {
                    clip: clip.id,
                    original: *note,
                    timeline: TimelineNote {
                        start: at,
                        len: note.len.get(),
                        key: note.key,
                        velocity: note.velocity,
                        channel: note.channel,
                    },
                });
            }
        }
    }

    let mut commands = Vec::new();
    let mut removed = 0;
    if args.mode == WriteMode::ReplaceRange {
        let mut by_clip: Vec<(ClipId, Vec<Note>)> = Vec::new();
        for item in &existing {
            match by_clip.iter_mut().find(|(clip, _)| *clip == item.clip) {
                Some((_, notes)) => notes.push(item.original),
                None => by_clip.push((item.clip, vec![item.original])),
            }
            removed += 1;
        }
        for (clip, notes) in by_clip {
            commands.push(Command::DeleteNotes(DeleteNotes { clip, notes }));
        }
    }
    let mut created = Map::new();
    created.insert("track_id".into(), json!(track.id().as_uuid().to_string()));
    if !parsed.notes.is_empty() {
        if let Some((clip, clip_start, local_start)) = covering {
            commands.push(Command::AddNotes(AddNotes {
                clip,
                notes: local_notes(&parsed.notes, clip_start, local_start)?,
            }));
        } else {
            let len = BeatTick::new(needed_end - range.start)
                .map_err(|e| invalid("bars", e.to_string()))?;
            let clip = ClipId::from_uuid(Uuid::new_v4());
            commands.push(Command::AddClip(AddClip {
                track: track.id(),
                clip,
                placement: ClipPlacement::Musical {
                    start: BeatTick::new(range.start)
                        .map_err(|e| invalid("bars", e.to_string()))?,
                },
                extent: ClipExtent::Musical { len },
                content: ClipContent::Midi(MidiClipContent {
                    notes: local_notes(&parsed.notes, range.start, 0)?,
                    events: Vec::new(),
                    local_start: BeatTick::ZERO,
                    local_len: len,
                }),
            }));
            created.insert("clip".into(), json!(format!("bars {}", range.label())));
        }
    }
    if commands.is_empty() {
        return Err(invalid(
            "notes",
            format!(
                "Nothing to change: no notes were given and bars {} have none to remove.",
                range.label()
            ),
        ));
    }

    let mut warnings = Vec::new();
    let mut considered: Vec<TimelineNote> = parsed.notes.clone();
    if args.mode == WriteMode::Append {
        considered.extend(existing.iter().map(|e| e.timeline));
    }
    note_warnings(&grid, &considered, &mut warnings);
    if track
        .chain()
        .iter()
        .any(|effect| is_float_drums(&super::resolve::qualified_id(effect.plugin_id())))
    {
        drum_pad_warnings(&parsed.notes, &mut warnings);
    }
    if covering.is_none() && !parsed.notes.is_empty() {
        let tempo_overlap = track.clips().iter().any(|clip| {
            let (start, end) = clip_span(clip, tempo);
            start < range.end && end > range.start
        });
        if tempo_overlap {
            warnings.push(
                "A new clip was created because no clip covers these bars; it overlaps an existing clip."
                    .to_owned(),
            );
        }
    }
    let mode = match args.mode {
        WriteMode::Append => "append",
        WriteMode::ReplaceRange => "replace_range",
    };
    let summary = format!(
        "Wrote {} note(s) to {} in bars {} ({mode}{}).",
        parsed.notes.len(),
        label_of(project, track),
        range.label(),
        if args.mode == WriteMode::ReplaceRange {
            format!(", removed {removed}")
        } else {
            String::new()
        }
    );
    finish(
        project,
        Batch::new(format!("Write notes to \"{}\"", track.name()), commands),
        summary,
        warnings,
        parsed.rounding,
        created,
    )
}

fn set_track_mix(project: &Project, args: SetTrackMixArgs) -> ToolResult<CompiledEdit> {
    let track = resolve_track(project, &args.track, "track")?;
    if args.gain_db.is_some() && args.gain_change_db.is_some() {
        return Err(invalid(
            "gain_change_db",
            "Give either gain_db (absolute) or gain_change_db (relative), not both.",
        ));
    }
    if args.gain_db.is_none()
        && args.gain_change_db.is_none()
        && args.pan.is_none()
        && args.mute.is_none()
        && args.solo.is_none()
    {
        return Err(invalid(
            "track",
            "Give at least one of gain_db, gain_change_db, pan, mute or solo.",
        ));
    }
    let current_gain = track.volume().get();
    let new_gain = match (args.gain_db, args.gain_change_db) {
        (Some(db), _) => Some(db),
        (None, Some(change)) => {
            if !change.is_finite() {
                return Err(invalid(
                    "gain_change_db",
                    "gain_change_db must be a finite number.",
                ));
            }
            Some(current_gain + change)
        }
        _ => None,
    };
    let mut commands = Vec::new();
    let mut parts = Vec::new();
    let mut warnings = Vec::new();
    if let Some(db) = new_gain {
        let field = if args.gain_db.is_some() {
            "gain_db"
        } else {
            "gain_change_db"
        };
        check_gain(db, field)?;
        gain_warning(db, &mut warnings);
        commands.push(Command::SetTrackParam(SetTrackParam {
            track: track.id(),
            value: TrackParam::Volume(Db::new(db).map_err(|e| invalid(field, e.to_string()))?),
        }));
        parts.push(format!("gain {current_gain:+.1} -> {db:+.1} dB"));
    }
    if let Some(pan) = args.pan {
        let value = Pan::new(pan)
            .map_err(|_| invalid("pan", "pan must be a number from -1 (left) to 1 (right)."))?;
        commands.push(Command::SetTrackParam(SetTrackParam {
            track: track.id(),
            value: TrackParam::Pan(value),
        }));
        parts.push(format!("pan {:+.2} -> {pan:+.2}", track.pan().get()));
    }
    if let Some(mute) = args.mute {
        commands.push(Command::SetTrackParam(SetTrackParam {
            track: track.id(),
            value: TrackParam::Mute(mute),
        }));
        parts.push(if mute {
            "muted".into()
        } else {
            "unmuted".into()
        });
    }
    if let Some(solo) = args.solo {
        commands.push(Command::SetTrackParam(SetTrackParam {
            track: track.id(),
            value: TrackParam::Solo(solo),
        }));
        parts.push(if solo {
            "solo on".into()
        } else {
            "solo off".into()
        });
    }
    let summary = format!("{}: {}.", label_of(project, track), parts.join(", "));
    finish(
        project,
        Batch::new(format!("Mix \"{}\"", track.name()), commands),
        summary,
        warnings,
        Vec::new(),
        Map::new(),
    )
}

fn set_instrument(
    project: &Project,
    sounds: &SoundCatalog,
    args: SetInstrumentArgs,
) -> ToolResult<CompiledEdit> {
    let track = require_midi(resolve_track(project, &args.track, "track")?, "track")?;
    let entry = sounds.find(&args.instrument, SoundRole::Instrument, "instrument")?;
    let current = track
        .chain()
        .iter()
        .position(|e| sounds.is_instrument(e.plugin_id()));
    let mut warnings = Vec::new();
    let mut losses: Vec<String> = Vec::new();
    let mut created = Map::new();
    let batch = match current {
        None => {
            let instance = InstanceId::from_uuid(Uuid::new_v4());
            created.insert(
                "instrument".into(),
                json!(new_effect_short_id(project, instance.as_uuid())),
            );
            created.insert(
                "instrument_instance_id".into(),
                json!(instance.as_uuid().to_string()),
            );
            created.insert("instance_id".into(), json!(instance.as_uuid().to_string()));
            Batch::new(
                format!("Set instrument on \"{}\"", track.name()),
                vec![Command::InsertEffect(InsertEffect {
                    track: track.id(),
                    instance,
                    plugin_id: entry.id.clone(),
                    at: 0,
                })],
            )
        }
        Some(index) => {
            if qualified_id(track.chain()[index].plugin_id()) == entry.id {
                return Err(invalid(
                    "instrument",
                    format!("Track \"{}\" already uses {}.", track.name(), entry.name),
                ));
            }
            // The chain is rebuilt in place: the new instrument takes the old one's slot and every
            // other effect keeps its position. Rebuilding gives those effects new instance IDs, so
            // their settings are written back by a dry run's new IDs.
            let plugin_ids: Vec<String> = track
                .chain()
                .iter()
                .enumerate()
                .map(|(i, e)| {
                    if i == index {
                        entry.id.clone()
                    } else {
                        qualified_id(e.plugin_id())
                    }
                })
                .collect();
            let replace = Batch::new(
                "replace chain",
                vec![Command::ReplacePluginChain(ReplacePluginChain {
                    track: track.id(),
                    plugin_ids,
                })],
            );
            let replaced = simulate(project, &replace)?;
            let new_chain = replaced
                .track(track.id())
                .map(|t| t.chain().to_vec())
                .unwrap_or_default();
            let mut commands = replace.commands;
            let mut id_changes = Vec::new();
            for (i, (old, new)) in track.chain().iter().zip(&new_chain).enumerate() {
                if i == index {
                    created.insert(
                        "instrument".into(),
                        json!(new_effect_short_id(project, new.id().as_uuid())),
                    );
                    created.insert(
                        "instrument_instance_id".into(),
                        json!(new.id().as_uuid().to_string()),
                    );
                    created.insert("instance_id".into(), json!(new.id().as_uuid().to_string()));
                    continue;
                }
                // The saved plug-in state goes back first so parameter overrides land on top of it.
                if let Some(state) = old.state_ref() {
                    commands.push(Command::LoadPluginPreset(LoadPluginPreset {
                        instance: new.id(),
                        preset_ref: state.hash.clone(),
                        clear_parameter_overrides: false,
                    }));
                }
                for (slot, media) in old.media_slots().iter().enumerate() {
                    if let Some(media) = media {
                        commands.push(Command::SetPluginMedia(SetPluginMedia {
                            instance: new.id(),
                            slot: u32::try_from(slot).unwrap_or(u32::MAX),
                            media: Some(*media),
                        }));
                    }
                }
                for (param, value) in old.params() {
                    commands.push(Command::SetEffectParam(SetEffectParam {
                        instance: new.id(),
                        param_id: param.clone(),
                        value: *value,
                    }));
                }
                if !old.enabled() {
                    commands.push(Command::SetEffectEnabled(SetEffectEnabled {
                        instance: new.id(),
                        enabled: false,
                    }));
                }
                if old.latency_samples() != new.latency_samples() {
                    losses.push(format!(
                        "{}: reported latency ({} samples) resets until the plug-in is re-instantiated.",
                        old.plugin_id().id,
                        old.latency_samples()
                    ));
                }
                id_changes.push(format!(
                    "{} -> {}",
                    effect_short_id(project, old),
                    new_effect_short_id(project, new.id().as_uuid())
                ));
            }
            losses.push(
                "The previous instrument's settings, saved state and loaded samples are not carried over."
                    .to_owned(),
            );
            if !id_changes.is_empty() {
                warnings.push(format!("Effect IDs changed: {}.", id_changes.join(", ")));
                created.insert("effect_ids".into(), json!(id_changes));
            }
            for lane in track.automation() {
                if let float_core::AutomationTarget::Plugin {
                    plugin_id,
                    param_id,
                    ..
                } = lane.target()
                {
                    losses.push(format!(
                        "Automation of {}.{param_id} is detached: the chain is rebuilt with new effect instances.",
                        plugin_id.id
                    ));
                }
            }
            Batch::new(
                format!("Replace instrument on \"{}\"", track.name()),
                commands,
            )
        }
    };
    let summary = format!(
        "{}: instrument set to {}.",
        label_of(project, track),
        entry.name
    );
    warnings.extend(losses.iter().map(|loss| format!("Lost: {loss}")));
    let mut edit = finish(project, batch, summary, warnings, Vec::new(), created)?;
    edit.losses = losses;
    Ok(edit)
}

/// Resolves `name -> value` pairs against a built-in plug-in's parameters.
fn resolve_params(
    plugin: &PluginId,
    params: &BTreeMap<String, f64>,
    field: &str,
) -> ToolResult<Vec<(String, f64)>> {
    if params.is_empty() {
        return Ok(Vec::new());
    }
    if params.len() > MAX_PARAMS {
        return Err(invalid(
            field,
            format!("At most {MAX_PARAMS} parameters per call."),
        ));
    }
    let Some(known) = builtin_params(plugin) else {
        return Err(invalid(
            field,
            "Parameters can be set by name only on built-in plug-ins.",
        )
        .with_hint("Add the plug-in without `params` and adjust it in its editor."));
    };
    let mut resolved = Vec::new();
    for (key, value) in params {
        let path = format!("{field}.{key}");
        let info = find_param(&known, key, &path)?;
        check_param_value(info, *value, &path)?;
        if resolved.iter().any(|(id, _): &(String, f64)| id == info.id) {
            return Err(invalid(&path, format!("{} is given twice.", info.id)));
        }
        resolved.push((info.id.to_owned(), *value));
    }
    Ok(resolved)
}

fn add_effect(
    project: &Project,
    sounds: &SoundCatalog,
    args: AddEffectArgs,
) -> ToolResult<CompiledEdit> {
    let track = resolve_track(project, &args.track, "track")?;
    let entry = sounds.find(&args.effect, SoundRole::Effect, "effect")?;
    let plugin = plugin_id_from(&entry.id);
    let resolved = resolve_params(&plugin, &args.params.clone().unwrap_or_default(), "params")?;
    let effect_slots: Vec<usize> = track
        .chain()
        .iter()
        .enumerate()
        .filter(|(_, e)| !sounds.is_instrument(e.plugin_id()))
        .map(|(i, _)| i)
        .collect();
    let at = match args.position {
        None => track.chain().len(),
        Some(p) if p == effect_slots.len() => track.chain().len(),
        Some(p) if p < effect_slots.len() => effect_slots[p],
        Some(p) => {
            return Err(invalid(
                "position",
                format!(
                    "position {p} is past the end; the track has {} effect(s), so use 0-{}.",
                    effect_slots.len(),
                    effect_slots.len()
                ),
            ));
        }
    };
    let instance = InstanceId::from_uuid(Uuid::new_v4());
    let mut commands = vec![Command::InsertEffect(InsertEffect {
        track: track.id(),
        instance,
        plugin_id: entry.id.clone(),
        at,
    })];
    for (param_id, value) in &resolved {
        commands.push(Command::SetEffectParam(SetEffectParam {
            instance,
            param_id: param_id.clone(),
            value: *value,
        }));
    }
    let new_id = new_effect_short_id(project, instance.as_uuid());
    let mut created = Map::new();
    created.insert("effect".into(), json!(new_id));
    created.insert(
        "effect_instance_id".into(),
        json!(instance.as_uuid().to_string()),
    );
    created.insert("instance_id".into(), json!(instance.as_uuid().to_string()));
    let summary = format!(
        "Added {} [{new_id}] to {}{}.",
        entry.name,
        label_of(project, track),
        if resolved.is_empty() {
            String::new()
        } else {
            format!(
                " with {}",
                resolved
                    .iter()
                    .map(|(id, v)| format!("{id}={v}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    );
    finish(
        project,
        Batch::new(
            format!("Add {} to \"{}\"", entry.name, track.name()),
            commands,
        ),
        summary,
        Vec::new(),
        Vec::new(),
        created,
    )
}

fn set_effect_params(project: &Project, args: SetEffectParamsArgs) -> ToolResult<CompiledEdit> {
    let (track, effect) = resolve_effect(project, &args.effect)?;
    let params = args.params.clone().unwrap_or_default();
    if params.is_empty() && args.enabled.is_none() {
        return Err(invalid("params", "Give params (name -> value) or enabled."));
    }
    let resolved = resolve_params(effect.plugin_id(), &params, "params")?;
    let mut commands: Vec<Command> = resolved
        .iter()
        .map(|(param_id, value)| {
            Command::SetEffectParam(SetEffectParam {
                instance: effect.id(),
                param_id: param_id.clone(),
                value: *value,
            })
        })
        .collect();
    let mut parts: Vec<String> = resolved.iter().map(|(id, v)| format!("{id}={v}")).collect();
    if let Some(enabled) = args.enabled {
        commands.push(Command::SetEffectEnabled(SetEffectEnabled {
            instance: effect.id(),
            enabled,
        }));
        parts.push(if enabled {
            "enabled".into()
        } else {
            "bypassed".into()
        });
    }
    let summary = format!(
        "{} [{}] on {}: {}.",
        effect.plugin_id().id,
        effect_short_id(project, effect),
        label_of(project, track),
        parts.join(", ")
    );
    finish(
        project,
        Batch::new(format!("Adjust effect on \"{}\"", track.name()), commands),
        summary,
        Vec::new(),
        Vec::new(),
        Map::new(),
    )
}

pub(super) fn compile(
    method: &str,
    params: Value,
    project: &Project,
    sounds: &SoundCatalog,
) -> ToolResult<CompiledEdit> {
    match method {
        "create_midi_part" => create_midi_part(project, sounds, decode(params)?),
        "write_notes" => write_notes(project, decode(params)?),
        "set_track_mix" => set_track_mix(project, decode(params)?),
        "set_instrument" => set_instrument(project, sounds, decode(params)?),
        "add_effect" => add_effect(project, sounds, decode(params)?),
        "set_effect_params" => set_effect_params(project, decode(params)?),
        _ => Err(ToolError::new(
            ToolErrorCode::NotFound,
            "Unknown music edit operation.",
        )),
    }
}

#[cfg(test)]
mod gain_validation_tests {
    use super::check_gain;

    #[test]
    fn track_gain_validation_rejects_non_finite_and_out_of_range_values() {
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -90.001, 6.001] {
            assert!(check_gain(value, "gain_db").is_err(), "{value}");
        }
        assert!(check_gain(-90.0, "gain_db").is_ok());
        assert!(check_gain(6.0, "gain_db").is_ok());
    }
}
