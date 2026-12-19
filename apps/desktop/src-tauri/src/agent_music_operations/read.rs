//! Read operations: project_summary, inspect_track, read_notes, list_sounds.

use super::grid::{BarGrid, MAX_SPAN_BARS, bars_label, clip_span, parse_bars};
use super::notation::{TimelineNote, format_notes, format_pitch};
use super::resolve::{
    SoundCatalog, SoundRole, SoundSource, builtin_params, effect_short_id, resolve_track,
    track_short_id,
};
use super::{ListSoundsArgs, ListSoundsKind, ListSoundsSource, ReadNotesArgs, TrackArgs, decode};
use float_core::{ClipContent, ClipPlacement, Project, Track, TrackKind};
use float_tools::{ToolError, ToolErrorCode, ToolResult};
use serde_json::{Value, json};

const DEFAULT_SOUND_LIMIT: usize = 30;
const MAX_SOUND_LIMIT: usize = 100;

pub(super) fn track_kind_label(kind: TrackKind) -> &'static str {
    match kind {
        TrackKind::Audio => "audio",
        TrackKind::Midi => "midi",
        TrackKind::Bus => "bus",
        TrackKind::Master => "master",
    }
}

fn number(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn bpm_text(bpm: f64) -> String {
    let text = format!("{bpm:.2}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Bars a clip covers, as `(first, last)`.
fn clip_bars(grid: &BarGrid, start: i64, end: i64) -> (u32, u32) {
    let first = grid.locate(start).bar;
    let last = grid.locate((end - 1).max(start)).bar;
    (first, last.max(first))
}

fn timeline_notes(project: &Project, track: &Track) -> Vec<TimelineNote> {
    let tempo = project.meta().tempo_map();
    let mut notes = Vec::new();
    for clip in track.clips() {
        let ClipContent::Midi(midi) = &clip.content else {
            continue;
        };
        let (clip_start, clip_end) = clip_span(clip, tempo);
        for note in &midi.notes {
            let start = clip_start + (note.start.get() - midi.local_start.get());
            if start < clip_start || start >= clip_end.max(clip_start + 1) {
                continue;
            }
            notes.push(TimelineNote {
                start,
                len: note.len.get(),
                key: note.key,
                velocity: note.velocity,
                channel: note.channel,
            });
        }
    }
    notes
}

fn track_clip_range(project: &Project, grid: &BarGrid, track: &Track) -> Option<(u32, u32)> {
    let tempo = project.meta().tempo_map();
    let spans: Vec<(i64, i64)> = track.clips().iter().map(|c| clip_span(c, tempo)).collect();
    let start = spans.iter().map(|s| s.0).min()?;
    let end = spans.iter().map(|s| s.1).max()?;
    Some(clip_bars(grid, start, end))
}

fn instrument_of<'a>(
    track: &'a Track,
    sounds: &SoundCatalog,
) -> Option<&'a float_core::EffectInstance> {
    track
        .chain()
        .iter()
        .find(|e| sounds.is_instrument(e.plugin_id()))
}

fn plugin_label(sounds: &SoundCatalog, plugin: &float_core::PluginId) -> String {
    sounds
        .name_of(plugin)
        .map_or_else(|| plugin.id.clone(), str::to_owned)
}

fn project_summary(project: &Project, sounds: &SoundCatalog) -> Value {
    let grid = BarGrid::new(project.meta().meter_map());
    let tempo = project.meta().tempo_map();
    let tempo_changes: Vec<Value> = tempo
        .segments()
        .iter()
        .map(|segment| {
            let at = grid.locate(segment.start_beat().get());
            json!({"bar": at.bar, "bpm": number(segment.bpm())})
        })
        .collect();
    let meter_changes: Vec<Value> = project
        .meta()
        .meter_map()
        .segments()
        .iter()
        .map(|segment| {
            let at = grid.locate(segment.start_beat().get());
            let signature = segment.time_signature();
            json!({"bar": at.bar, "time_signature": format!("{}/{}", signature.numerator(), signature.denominator())})
        })
        .collect();
    let mut length_end = 0_i64;
    for track in project.tracks() {
        for clip in track.clips() {
            length_end = length_end.max(clip_span(clip, tempo).1);
        }
    }
    let length_bars = if length_end > 0 {
        grid.locate(length_end - 1).bar
    } else {
        0
    };
    let markers: Vec<Value> = project
        .markers()
        .iter()
        .map(|marker| {
            let tick = match marker.position {
                ClipPlacement::Musical { start } => start.get(),
                ClipPlacement::Absolute { start } => tempo.sample_to_beat(start).get(),
            };
            json!({"marker_id": marker.id, "name": marker.name, "bar": grid.locate(tick).bar, "start_tick": tick, "position": marker.position})
        })
        .collect();
    let harmony = project.harmony();
    let key_signatures: Vec<Value> = harmony
        .key_signatures
        .iter()
        .map(|key| {
            let tick = key.position.get();
            json!({
                "key_id": key.id,
                "name": key_signature_label(key),
                "bar": grid.locate(tick).bar,
                "start_tick": tick,
                "tonic": key.tonic,
                "mode": key.mode,
            })
        })
        .collect();
    // Cap the chord list so a long song does not flood the model context.
    const MAX_SUMMARY_CHORDS: usize = 128;
    let chords: Vec<Value> = harmony
        .chords
        .iter()
        .take(MAX_SUMMARY_CHORDS)
        .map(|chord| {
            let tick = chord.start.get();
            let flats = harmony.key_at(tick).is_some_and(|key| key.prefers_flats());
            json!({
                "chord_id": chord.id,
                "name": chord.symbol.name(flats),
                "bar": grid.locate(tick).bar,
                "start_tick": tick,
                "length_ticks": chord.length.get(),
                "symbol": chord.symbol,
            })
        })
        .collect();
    let mut track_values = Vec::new();
    let mut lines = Vec::new();
    for track in project.tracks() {
        let id = track_short_id(project, track);
        let instrument =
            instrument_of(track, sounds).map(|effect| plugin_label(sounds, effect.plugin_id()));
        let effect_count = track
            .chain()
            .iter()
            .filter(|e| !sounds.is_instrument(e.plugin_id()))
            .count();
        let note_count: usize = track
            .clips()
            .iter()
            .map(|clip| match &clip.content {
                ClipContent::Midi(midi) => midi.notes.len(),
                ClipContent::Audio(_) => 0,
            })
            .sum();
        let notes = timeline_notes(project, track);
        let pitch_range = notes
            .iter()
            .map(|n| n.key)
            .min()
            .zip(notes.iter().map(|n| n.key).max())
            .map(|(l, h)| json!({"low": format_pitch(l), "high": format_pitch(h)}));
        let pitch_classes: Option<Vec<&'static str>> = (!notes.is_empty()).then(|| {
            const NAMES: [&str; 12] = [
                "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
            ];
            let mut present = [false; 12];
            for note in &notes {
                present[usize::from(note.key % 12)] = true;
            }
            NAMES
                .iter()
                .enumerate()
                .filter_map(|(i, &name)| present[i].then_some(name))
                .collect()
        });
        let bars = track_clip_range(project, &grid, track).map(|(a, b)| bars_label(a, b));
        lines.push(format!(
            "- {id} \"{}\" ({}){} {:+.1} dB pan {:+.2}{}{}, {} effect(s), clips: {}{}",
            track.name(),
            track_kind_label(track.kind()),
            instrument
                .as_ref()
                .map_or(String::new(), |name| format!(", {name}")),
            track.volume().get(),
            track.pan().get(),
            if track.mute() { " muted" } else { "" },
            if track.solo() { " solo" } else { "" },
            effect_count,
            bars.as_deref().unwrap_or("none"),
            if note_count > 0 {
                format!(", {note_count} notes")
            } else {
                String::new()
            },
        ));
        let mut track_json = json!({
            "id": id,
            "name": track.name(),
            "kind": track_kind_label(track.kind()),
            "instrument": instrument,
            "gain_db": number(track.volume().get()),
            "pan": number(track.pan().get()),
            "mute": track.mute(),
            "solo": track.solo(),
            "effect_count": effect_count,
            "clip_bars": bars,
            "clip_count": track.clips().len(),
            "note_count": note_count,
        });
        if let Some(range) = pitch_range {
            track_json["pitch_range"] = range;
        }
        if let Some(classes) = pitch_classes {
            track_json["pitch_classes"] = json!(classes);
        }
        track_values.push(track_json);
    }
    let first_bpm = tempo.segments().first().map_or(0.0, |s| s.bpm());
    let signature = project.meta().time_signature();
    let text = format!(
        "Tempo {} BPM{}, {}/{}{}, {} bar(s), {} track(s).{}\n{}",
        bpm_text(first_bpm),
        if tempo_changes.len() > 1 {
            format!(" (+{} tempo change(s))", tempo_changes.len() - 1)
        } else {
            String::new()
        },
        signature.numerator(),
        signature.denominator(),
        if meter_changes.len() > 1 {
            format!(" (+{} meter change(s))", meter_changes.len() - 1)
        } else {
            String::new()
        },
        length_bars,
        project.tracks().len(),
        if markers.is_empty() {
            String::new()
        } else {
            format!(
                " Markers: {}.",
                markers
                    .iter()
                    .map(|m| format!("{} (bar {})", m["name"].as_str().unwrap_or(""), m["bar"]))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        },
        lines.join("\n"),
    );
    let text = if harmony.is_empty() {
        text
    } else {
        let keys = key_signatures
            .iter()
            .map(|k| format!("{} (bar {})", k["name"].as_str().unwrap_or(""), k["bar"]))
            .collect::<Vec<_>>()
            .join(", ");
        let progression = chords
            .iter()
            .map(|c| format!("{}@{}", c["name"].as_str().unwrap_or(""), c["bar"]))
            .collect::<Vec<_>>()
            .join(" ");
        format!(
            "{text}\nHarmony: key {}; chord track ({} chord(s)): {}",
            if keys.is_empty() {
                "unset".to_owned()
            } else {
                keys
            },
            harmony.chords.len(),
            if progression.is_empty() {
                "empty".to_owned()
            } else {
                progression
            },
        )
    };
    json!({
        "text": text,
        "tempo": tempo_changes,
        "meter": meter_changes,
        "length_bars": length_bars,
        "markers": markers,
        "key_signatures": key_signatures,
        "chords": chords,
        "chord_count": harmony.chords.len(),
        "track_count": project.tracks().len(),
        "tracks": track_values,
    })
}

/// Human-readable key name such as `A minor` or `D dorian`.
fn key_signature_label(key: &float_core::KeySignature) -> String {
    let tonic = float_core::pitch_class_name(key.tonic, key.prefers_flats());
    let mode = match key.mode {
        float_core::ScaleMode::Major => "major",
        float_core::ScaleMode::NaturalMinor => "minor",
        float_core::ScaleMode::HarmonicMinor => "harmonic minor",
        float_core::ScaleMode::MelodicMinor => "melodic minor",
        float_core::ScaleMode::Dorian => "dorian",
        float_core::ScaleMode::Phrygian => "phrygian",
        float_core::ScaleMode::Lydian => "lydian",
        float_core::ScaleMode::Mixolydian => "mixolydian",
        float_core::ScaleMode::Locrian => "locrian",
        float_core::ScaleMode::MajorPentatonic => "major pentatonic",
        float_core::ScaleMode::MinorPentatonic => "minor pentatonic",
        float_core::ScaleMode::Blues => "blues",
        float_core::ScaleMode::WholeTone => "whole tone",
        float_core::ScaleMode::Chromatic => "chromatic",
    };
    format!("{tonic} {mode}")
}

fn inspect_track(project: &Project, sounds: &SoundCatalog, args: TrackArgs) -> ToolResult<Value> {
    let track = resolve_track(project, &args.track, "track")?;
    let grid = BarGrid::new(project.meta().meter_map());
    let tempo = project.meta().tempo_map();
    let clips: Vec<Value> = track
        .clips()
        .iter()
        .map(|clip| {
            let (start, end) = clip_span(clip, tempo);
            let (first, last) = clip_bars(&grid, start, end);
            let (kind, notes) = match &clip.content {
                ClipContent::Midi(midi) => ("midi", Some(midi.notes.len())),
                ClipContent::Audio(_) => ("audio", None),
            };
            json!({"kind": kind, "bars": bars_label(first, last), "note_count": notes, "muted": clip.muted})
        })
        .collect();
    let describe = |effect: &float_core::EffectInstance| {
        let params = builtin_params(effect.plugin_id()).map(|list| {
            list.iter()
                .map(|p| {
                    let value = effect.params().get(p.id).copied().unwrap_or(p.default);
                    json!({
                        "name": p.id,
                        "label": p.name,
                        "value": value,
                        "unit": p.unit,
                        "min": p.min,
                        "max": p.max,
                        "default": p.default,
                    })
                })
                .collect::<Vec<_>>()
        });
        json!({
            "id": effect_short_id(project, effect),
            "name": plugin_label(sounds, effect.plugin_id()),
            "plugin": super::resolve::qualified_id(effect.plugin_id()),
            "enabled": effect.enabled(),
            "parameters": params,
        })
    };
    let instrument = instrument_of(track, sounds).map(describe);
    let effects: Vec<Value> = track
        .chain()
        .iter()
        .filter(|e| !sounds.is_instrument(e.plugin_id()))
        .map(describe)
        .collect();
    let id = track_short_id(project, track);
    let mut text = format!(
        "{id} \"{}\" ({}), {:+.1} dB, pan {:+.2}{}{}.",
        track.name(),
        track_kind_label(track.kind()),
        track.volume().get(),
        track.pan().get(),
        if track.mute() { ", muted" } else { "" },
        if track.solo() { ", solo" } else { "" },
    );
    if let Some(inst) = &instrument {
        text.push_str(&format!(
            "\nInstrument: {} [{}]",
            inst["name"].as_str().unwrap_or(""),
            inst["id"].as_str().unwrap_or("")
        ));
    }
    for (index, effect) in effects.iter().enumerate() {
        text.push_str(&format!(
            "\nEffect {}: {} [{}]{}",
            index + 1,
            effect["name"].as_str().unwrap_or(""),
            effect["id"].as_str().unwrap_or(""),
            if effect["enabled"] == json!(false) {
                " (bypassed)"
            } else {
                ""
            }
        ));
    }
    text.push_str(&format!("\nClips: {}", clips.len()));
    Ok(json!({
        "text": text,
        "track": {
            "id": id,
            "name": track.name(),
            "kind": track_kind_label(track.kind()),
            "gain_db": number(track.volume().get()),
            "pan": number(track.pan().get()),
            "mute": track.mute(),
            "solo": track.solo(),
        },
        "instrument": instrument,
        "effects": effects,
        "clips": clips,
    }))
}

fn read_notes(project: &Project, args: ReadNotesArgs) -> ToolResult<Value> {
    let track = resolve_track(project, &args.track, "track")?;
    if track.kind() != TrackKind::Midi {
        return Err(ToolError::new(
            ToolErrorCode::Validation,
            format!("Track \"{}\" is not a MIDI track.", track.name()),
        )
        .with_detail("field", json!("track")));
    }
    let grid = BarGrid::new(project.meta().meter_map());
    let range = match &args.bars {
        Some(spec) => parse_bars(spec, &grid, MAX_SPAN_BARS)?,
        None => {
            let (first, last) = track_clip_range(project, &grid, track).unwrap_or((1, 1));
            let last = last.min(first + MAX_SPAN_BARS - 1);
            parse_bars(&bars_label(first, last), &grid, MAX_SPAN_BARS)?
        }
    };
    let notes: Vec<TimelineNote> = timeline_notes(project, track)
        .into_iter()
        .filter(|n| n.start >= range.start && n.start < range.end)
        .collect();
    let text = format_notes(&grid, &notes);
    // Data the notation cannot carry is reported here, before anyone writes it back.
    let unwritable = notes
        .iter()
        .filter(|n| n.velocity == 0 || n.velocity > 127 || n.key > 127)
        .count();
    let warnings: Vec<String> = (unwritable > 0)
        .then(|| {
            format!(
                "{unwritable} note(s) have a velocity or pitch outside the MIDI range 1-127 / 0-127; write_notes will reject them, so fix or remove them before writing this text back."
            )
        })
        .into_iter()
        .collect();
    let low = notes.iter().map(|n| n.key).min();
    let high = notes.iter().map(|n| n.key).max();
    Ok(json!({
        "format": "float-notes-v1",
        "track": super::resolve::track_short_id(project, track),
        "bars": range.label(),
        "note_count": notes.len(),
        "warnings": warnings,
        "pitch_range": low.zip(high).map(|(l, h)| json!({"low": format_pitch(l), "high": format_pitch(h)})),
        "text": text,
    }))
}

pub(super) fn list_sounds(sounds: &SoundCatalog, args: ListSoundsArgs) -> ToolResult<Value> {
    let limit = args.limit.unwrap_or(DEFAULT_SOUND_LIMIT);
    if !(1..=MAX_SOUND_LIMIT).contains(&limit) {
        return Err(ToolError::new(
            ToolErrorCode::Validation,
            format!("limit must be between 1 and {MAX_SOUND_LIMIT}."),
        )
        .with_detail("field", json!("limit")));
    }
    let role = match args.kind {
        ListSoundsKind::Instrument => SoundRole::Instrument,
        ListSoundsKind::Effect => SoundRole::Effect,
        ListSoundsKind::Preset => SoundRole::Preset,
    };
    let query = args.query.as_deref().map(|q| q.trim().to_lowercase());
    let matching: Vec<_> = sounds
        .entries()
        .iter()
        .filter(|e| e.role == role && e.usable)
        .filter(|e| {
            query.as_ref().is_none_or(|q| {
                e.name.to_lowercase().contains(q) || e.id.to_lowercase().contains(q)
            })
        })
        .collect();
    let mut registered_plugins = Vec::new();
    let mut unregistered_plugins = Vec::new();
    let mut builtins = Vec::new();
    let mut factories = Vec::new();
    for entry in matching {
        match entry.source {
            SoundSource::Plugin if entry.registered_sound_count > 0 => {
                registered_plugins.push(entry);
            }
            SoundSource::Plugin => unregistered_plugins.push(entry),
            SoundSource::BuiltIn => builtins.push(entry),
            SoundSource::Factory => factories.push(entry),
        }
    }
    let builtin = builtins.len();
    let plugin = registered_plugins.len() + unregistered_plugins.len();
    let preset = factories.len();
    let ordered: Vec<_> = match args.source {
        Some(ListSoundsSource::Builtin) => builtins,
        Some(ListSoundsSource::Plugin) => registered_plugins
            .into_iter()
            .chain(unregistered_plugins)
            .collect(),
        Some(ListSoundsSource::Preset) => factories,
        None => registered_plugins
            .into_iter()
            .chain(unregistered_plugins)
            .chain(builtins)
            .chain(factories)
            .collect(),
    };
    let items: Vec<Value> = ordered
        .iter()
        .skip(args.offset)
        .take(limit)
        .map(|e| {
            let mut item = json!({
                "id": e.id,
                "name": e.name,
                "role": e.role.label(),
                "source": e.source.label(),
            });
            if e.source == SoundSource::Plugin {
                if e.registered_sound_count > 0 {
                    item["sound_status"] = json!("registered");
                    item["registered_sound_count"] = json!(e.registered_sound_count);
                } else {
                    item["sound_status"] = json!("unregistered");
                    item["registration_hint"] = json!(
                        "No registered sound yet. Open the editor (open_plugin_editor), inspect (get_plugin_editor_snapshot), select a sound (plugin_editor_input), verify audio, then register it with save_plugin_preset."
                    );
                }
            }
            item
        })
        .collect();
    let next_offset = args.offset.saturating_add(items.len());
    let mut result = json!({
        "total": ordered.len(),
        "source_counts": {"builtin": builtin, "plugin": plugin, "preset": preset},
        "offset": args.offset,
        "next_offset": (next_offset < ordered.len()).then_some(next_offset),
        "plugin_scan": sounds.scan_summary(),
        "returned": items.len(),
        "sounds": items,
    });
    if role == SoundRole::Preset {
        result["usage"] = json!(
            "Presets are samples for Float Sampler: create a part with instrument \"Float Sampler\", call get_agent_tool_schema with method \"load_factory_instrument\", then call load_factory_instrument with the preset id, instance_id, and current project revision."
        );
    }
    Ok(result)
}

pub(super) fn read(
    method: &str,
    params: Value,
    project: &Project,
    sounds: &SoundCatalog,
) -> ToolResult<Value> {
    match method {
        "project_summary" => {
            decode::<super::NoArgs>(params)?;
            Ok(project_summary(project, sounds))
        }
        "inspect_track" => inspect_track(project, sounds, decode(params)?),
        "read_notes" => read_notes(project, decode(params)?),
        "list_sounds" => list_sounds(sounds, decode(params)?),
        _ => Err(ToolError::new(
            ToolErrorCode::NotFound,
            "Unknown music read operation.",
        )),
    }
}
