//! Pure, non-RT projection of a source window. No time or media reads on the audio thread.

use super::{
    extent_from_duration, matching_lengths, proportional_length, require_clip, shift_placement,
};
use crate::clip::{RegionCycle, RegionEdit};
use crate::{
    BeatTick, Clip, ClipContent, ClipExtent, CommandError, Edge, MidiClipContent, MidiEvent, Note,
    Project, StretchMode, TrimClip,
};

use CommandError::TrimOutOfBounds as Bounds;

pub(super) fn trimmed(command: &TrimClip, project: &Project) -> Result<Clip, CommandError> {
    command.new_length.validate()?;
    let (_, original) = require_clip(project, command.clip)?;
    let (old, len) = matching_lengths(original.extent, command.new_length)?;
    let mut clip = original.clone();
    let delta = if command.edge == Edge::Start {
        old - len
    } else {
        0
    };
    if delta != 0 {
        clip.placement = shift_placement(original.placement, original.extent, delta, project)?;
    }
    clip.extent = extent_from_duration(command.new_length);
    shift_placement(clip.placement, clip.extent, len, project)?;
    // Legacy SetClipLoop explicitly opts into an unbounded, source-sized loop.
    // Do not reinterpret the old timeline extent as its source period.
    if matches!(&clip.content, ClipContent::Audio(a) if a.looped)
        && clip.region_edit.is_none()
        && command.edge != Edge::Start
    {
        return if len == 0 { Err(Bounds) } else { Ok(clip) };
    }
    let mut state = if let Some(edit) = clip.region_edit.take() {
        edit
    } else {
        // Unstretched sample playback reads one source frame per timeline
        // frame. The original range can be longer than its current extent.
        let source_extent = match (&original.content, original.extent) {
            (ClipContent::Audio(audio), extent)
                if audio.looped && audio.stretch != StretchMode::FitMusicalLength =>
            {
                // Project one rendered pass into the window's timebase for
                // edge previews. Playback still wraps in frames, not ticks.
                let frames = match audio.stretch {
                    StretchMode::Rate(factor) => super::rate_length(audio.source_len, factor)?,
                    _ => audio.source_len,
                };
                match extent {
                    ClipExtent::Samples { .. } => frames,
                    ClipExtent::Musical { .. } => {
                        let tempo = project.meta().tempo_map();
                        let start = original.placement;
                        let end = start.resolve_to_sample(tempo).checked_add(frames)?;
                        tempo.sample_to_beat(end).get() - start.resolve_to_beat(tempo).get()
                    }
                }
            }
            (ClipContent::Audio(audio), ClipExtent::Samples { .. })
                if audio.stretch == StretchMode::None =>
            {
                audio.source_len
            }
            _ => old,
        };
        let legacy_loop = matches!(&original.content, ClipContent::Audio(a) if a.looped);
        Box::new(RegionEdit {
            source: original.content.clone(),
            source_extent,
            offset: 0,
            cycle: legacy_loop.then_some(RegionCycle {
                start: 0,
                period: source_extent,
                end: old,
                frame_offset: None,
            }),
        })
    };
    if let (ClipContent::Midi(source), ClipContent::Midi(current)) =
        (&state.source, &original.content)
        && original.region_edit.is_some()
        && midi_window(source, state.offset, old, state.cycle)? != *current
    {
        // A piano-roll edit targets individual visible events (including copies).
        // Materialize the backing window, not just the visible repeats.
        *state = reconcile_midi(source, current, &state, old)?;
    }
    state.offset = state.offset.checked_add(delta).ok_or(Bounds)?;
    let end = state.offset.checked_add(len).ok_or(Bounds)?;
    if command.edge == Edge::LoopEnd {
        if old == 0 || len == 0 {
            return Err(Bounds);
        }
        let cycle = state.cycle.get_or_insert(RegionCycle {
            start: state.offset,
            period: old,
            end,
            frame_offset: None,
        });
        if end <= cycle.start {
            return Err(Bounds);
        }
        cycle.end = end.max(cycle.start.checked_add(cycle.period).ok_or(Bounds)?);
    }
    match (&state.source, &mut clip.content) {
        (ClipContent::Midi(source), ClipContent::Midi(midi)) => {
            *midi = midi_window(source, state.offset, len, state.cycle)?;
        }
        (ClipContent::Audio(source), ClipContent::Audio(audio)) => {
            let (from, to) = if let Some(cycle) = state.cycle {
                if source.looped
                    && source.stretch != StretchMode::FitMusicalLength
                    && matches!(clip.extent, ClipExtent::Musical { .. })
                {
                    let tempo = project.meta().tempo_map();
                    let advance = clip.placement.resolve_to_sample(tempo).get()
                        - original.placement.resolve_to_sample(tempo).get();
                    let frames = original.source_loop_frames(tempo)?.unwrap_or(0);
                    state.cycle = Some(RegionCycle {
                        frame_offset: Some(frames.checked_add(advance).ok_or(Bounds)?),
                        ..cycle
                    });
                }
                // Keep a complete pass, even when the visible end is partial.
                if state.offset < cycle.start || (!source.looped && end > cycle.end) {
                    return Err(Bounds);
                }
                (
                    cycle.start,
                    cycle.start.checked_add(cycle.period).ok_or(Bounds)?,
                )
            } else {
                (state.offset, end)
            };
            if from < 0 || to > state.source_extent {
                return Err(Bounds);
            }
            // Map both endpoints from the original, never from an already
            // rounded subrange. In reverse playback the leading edge is high.
            let low = proportional_length(source.source_len, from, state.source_extent);
            let high = proportional_length(source.source_len, to, state.source_extent);
            audio.source_start = source.source_start.checked_add(if clip.reversed {
                source.source_len - high
            } else {
                low
            })?;
            audio.source_len = high - low;
            audio.looped = state.cycle.is_some() || source.looped;
            if audio.looped && audio.source_len == 0 {
                return Err(Bounds);
            }
        }
        _ => return Err(Bounds),
    }
    // At the original bounds, recover even the exact MIDI-local coordinate
    // system of an imported clip; do not keep a redundant backing copy.
    if state.cycle.is_none() && state.offset == 0 && len == state.source_extent {
        if matches!(state.source, ClipContent::Midi(_)) {
            clip.content = state.source;
        }
    } else {
        clip.region_edit = Some(state);
    }
    Ok(clip)
}

// Bound both allocations and work, including a one-tick loop with no notes.
const MAX_REPEAT_WORK: i64 = 1_000_000;

pub(super) fn midi_window(
    source: &MidiClipContent,
    offset: i64,
    len: i64,
    cycle: Option<RegionCycle>,
) -> Result<MidiClipContent, CommandError> {
    let mut out = MidiClipContent {
        notes: Vec::new(),
        events: Vec::new(),
        local_start: BeatTick::ZERO,
        local_len: BeatTick::new(len)?,
    };
    let end = offset.checked_add(len).ok_or(Bounds)?;
    let Some(cycle) = cycle else {
        append_pass(&mut out, source, offset, end, 0)?;
        return Ok(out);
    };
    // To the left of the first pass, ordinary extension reveals original
    // material, never another repeat. Past the explicit repeat end is silence.
    if offset < cycle.start {
        append_pass(&mut out, source, offset, end.min(cycle.start), 0)?;
    }
    let stop = end.min(cycle.end);
    if stop <= cycle.start || stop <= offset {
        return Ok(out);
    }
    let first = offset.saturating_sub(cycle.start).max(0) / cycle.period;
    let last = (stop - 1).checked_sub(cycle.start).ok_or(Bounds)? / cycle.period;
    let work = source
        .notes
        .len()
        .saturating_add(source.events.len())
        .max(1);
    if last - first >= MAX_REPEAT_WORK / i64::try_from(work).map_err(|_| Bounds)? {
        return Err(Bounds);
    }
    for index in first..=last {
        let shift = index * cycle.period;
        let from = cycle.start.max(offset.checked_sub(shift).ok_or(Bounds)?);
        let to = stop
            .checked_sub(shift)
            .ok_or(Bounds)?
            .min(cycle.start.checked_add(cycle.period).ok_or(Bounds)?);
        append_pass(
            &mut out,
            source,
            from,
            to,
            from.checked_add(shift)
                .and_then(|v| v.checked_sub(offset))
                .ok_or(Bounds)?,
        )?;
    }
    Ok(out)
}

// Source interval [a,b), projected onto `dest` in the visible clip.
fn append_pass(
    out: &mut MidiClipContent,
    source: &MidiClipContent,
    a: i64,
    b: i64,
    dest: i64,
) -> Result<(), CommandError> {
    let origin = source.local_start.get();
    for note in &source.notes {
        let at = note.start.get() - origin;
        let start = at.max(a);
        let end = at.saturating_add(note.len.get()).min(b);
        if end > start {
            out.notes.push(Note {
                start: BeatTick::new(dest + (start - a))?,
                len: BeatTick::new(end - start)?,
                ..*note
            });
        }
    }
    for event in &source.events {
        let at = event.at.get() - origin;
        if (a..b).contains(&at) {
            out.events.push(MidiEvent {
                at: BeatTick::new(dest + (at - a))?,
                ..*event
            });
        }
    }
    Ok(())
}

fn reconcile_midi(
    source: &MidiClipContent,
    current: &MidiClipContent,
    state: &RegionEdit,
    len: i64,
) -> Result<RegionEdit, CommandError> {
    let offset = state.offset;
    let end = offset.checked_add(len).ok_or(Bounds)?;
    let left = state
        .cycle
        .map_or(0, |cycle| cycle.start.min(0))
        .min(offset);
    let right = state
        .cycle
        .map_or(state.source_extent, |cycle| {
            state.source_extent.max(cycle.end)
        })
        .max(end);
    let full = right.checked_sub(left).ok_or(Bounds)?;
    let mut backing = midi_window(source, left, full, state.cycle)?;
    let from = offset - left;
    let to = end - left;
    let mut merged = MidiClipContent {
        notes: Vec::new(),
        events: Vec::new(),
        local_start: BeatTick::ZERO,
        local_len: backing.local_len,
    };
    append_pass(&mut merged, current, 0, len, from)?;
    // Restore matched notes whole before appending hidden fragments of
    // unmatched notes. A change elsewhere must not introduce a new attack.
    restore_sustains(&mut backing.notes, &mut merged.notes, from, to);
    if from > 0 {
        append_pass(&mut merged, &backing, 0, from, 0)?;
    }
    if to < full {
        append_pass(&mut merged, &backing, to, full, to)?;
    }
    merged.notes.sort_by_key(note_geometry);
    merged.events.sort_by_key(|event| event.at);
    Ok(RegionEdit {
        source: ClipContent::Midi(merged),
        source_extent: full,
        offset: from,
        cycle: None,
    })
}

fn note_geometry(note: &Note) -> (i64, i64, u8, u8) {
    (note.start.get(), note.len.get(), note.key, note.channel)
}

fn restore_sustains(backing: &mut Vec<Note>, edited: &mut [Note], from: i64, to: i64) {
    // The index keeps identical notes distinct. Reserve exact matches first:
    // different sustains can look identical inside the trimmed window.
    let mut pending: std::collections::BTreeSet<_> = edited
        .iter()
        .enumerate()
        .map(|(index, note)| (note_geometry(note), note.velocity, index))
        .collect();
    for exact in [true, false] {
        backing.retain(|note| {
            let (at, len, key, channel) = note_geometry(note);
            let start = at.max(from);
            let end = (at + len).min(to);
            if start >= end {
                return true;
            }
            let geometry = (start, end - start, key, channel);
            let (low, high) = if exact {
                (note.velocity, note.velocity)
            } else {
                (0, u8::MAX)
            };
            let range = (geometry, low, 0)..=(geometry, high, usize::MAX);
            let Some(entry @ (_, _, index)) = pending.range(range).next().copied() else {
                return true;
            };
            pending.remove(&entry);
            edited[index].start = note.start;
            edited[index].len = note.len;
            false
        });
    }
}
