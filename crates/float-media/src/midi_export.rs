//! ADR-0136: convert a committed project snapshot to SMF and publish it atomically.

use std::{
    collections::HashSet,
    io::Write,
    path::{Path, PathBuf},
};

use float_core::{
    BeatTick, ClipContent, MidiChaseEvent, PluginBackendKind, Project, ProjectRevision, SampleTime,
    ScaleMode, TICKS_PER_QUARTER, Track, TrackId, TrackKind, for_each_midi_track_chase,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    MidiFile, MidiFileEvent, MidiFileMeter, MidiFileNote, MidiFileTempo, MidiFileTrack,
    publish_if_absent_with,
};

const TICKS_PER_FILE_TICK: u64 = 1_000;
const PPQ: u16 = (TICKS_PER_QUARTER as u64 / TICKS_PER_FILE_TICK) as u16;
const MELODIC_CHANNELS: [u8; 15] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 10, 11, 12, 13, 14, 15];

/// The project time span to export.
#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MidiExportRangeKind {
    /// Include the full arrangement.
    #[default]
    All,
    /// Rebase the project's cycle range to the file origin.
    Loop,
}

/// Shared export arguments; only trusted entry points accept an additional overwrite flag.
#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MidiExportArgs {
    /// Destination .mid or .midi file path.
    pub output_path: PathBuf,
    /// MIDI tracks to include; `None` selects every MIDI track.
    pub track_ids: Option<Vec<TrackId>>,
    /// Include muted tracks and clips; solo does not affect export.
    #[serde(default)]
    pub include_muted: bool,
    /// Export the full arrangement or the cycle range.
    #[serde(default)]
    pub range_kind: MidiExportRangeKind,
}

/// Original project range, measured in project ticks (not SMF ticks).
#[derive(Debug, Serialize)]
pub struct MidiExportRange {
    /// Inclusive project tick.
    pub start_tick: BeatTick,
    /// End boundary in project ticks.
    pub end_tick: BeatTick,
}

/// A track written after the conductor track.
#[derive(Debug, Serialize)]
pub struct MidiExportTrack {
    /// Source track ID.
    pub track_id: TrackId,
    /// Source track name.
    pub name: String,
    /// The single zero-based channel if one applies; otherwise null.
    pub channel: Option<u8>,
    /// Number of exported notes.
    pub notes: usize,
    /// Number of exported non-note channel events.
    pub events: usize,
}

/// Receipt for the file published from one immutable project revision.
#[derive(Debug, Serialize)]
pub struct MidiExportResult {
    /// Published destination.
    pub path: PathBuf,
    /// Source revision; export does not advance it.
    pub revision: u64,
    /// Standard MIDI File format (1).
    pub format: u16,
    /// File resolution in ticks per quarter note.
    pub ticks_per_quarter: u16,
    /// Source time range.
    pub range: MidiExportRange,
    /// Written instrument tracks in file order, excluding the conductor.
    pub tracks: Vec<MidiExportTrack>,
    /// Total number of notes.
    pub notes: usize,
    /// File length in bytes.
    pub bytes: usize,
    /// Hex-encoded BLAKE3 of the file.
    pub blake3: String,
}

/// Stable export failure reasons with no private path or system error text.
#[derive(Debug, Error)]
pub enum MidiExportError {
    /// At least one requested ID is unknown or not a MIDI track.
    #[error("invalid_track_ids")]
    InvalidTrackIds,
    /// The selected range is invalid or cannot be resolved.
    #[error("invalid_midi_range")]
    InvalidRange,
    /// The destination is not a MIDI file path.
    #[error("invalid_midi_output_path")]
    InvalidOutputPath,
    /// No playable notes in the selection.
    #[error("nothing_to_export")]
    NothingToExport,
    /// Publishing without overwrite found an existing destination.
    #[error("output_exists")]
    OutputExists,
    /// The destination cannot atomically publish a file without replacement.
    #[error("output_location_unsupported")]
    OutputLocationUnsupported,
    /// The arrangement cannot be encoded within SMF limits.
    #[error("midi_encoding_failed")]
    Encoding,
    /// Staging, syncing, or publication failed.
    #[error("midi_write_failed")]
    Write,
}

impl From<float_core::TimeModelError> for MidiExportError {
    fn from(_: float_core::TimeModelError) -> Self {
        Self::InvalidRange
    }
}

/// Writes the selected MIDI arrangement without mutating the project or its history.
pub fn export_midi(
    project: &Project,
    project_name: &str,
    revision: ProjectRevision,
    args: &MidiExportArgs,
    overwrite: bool,
) -> Result<MidiExportResult, MidiExportError> {
    let selected = args
        .track_ids
        .as_ref()
        .map(|ids| ids.iter().copied().collect::<HashSet<_>>());
    if selected.as_ref().is_some_and(|ids| {
        ids.iter().any(|id| {
            !project
                .track(*id)
                .is_some_and(|track| track.kind() == TrackKind::Midi)
        })
    }) {
        return Err(MidiExportError::InvalidTrackIds);
    }
    if !args
        .output_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mid") || e.eq_ignore_ascii_case("midi"))
    {
        return Err(MidiExportError::InvalidOutputPath);
    }
    let tempo = project.meta().tempo_map();
    let cycle = project.loop_region();
    let loop_ticks = match args.range_kind {
        MidiExportRangeKind::All => None,
        MidiExportRangeKind::Loop => {
            let resolve = |sample| -> Result<_, MidiExportError> {
                let sample = i64::try_from(sample).map_err(|_| MidiExportError::InvalidRange)?;
                Ok(tempo.sample_to_beat(SampleTime::new(sample)?))
            };
            let start = resolve(cycle.start())?;
            let end = resolve(cycle.end())?;
            if start >= end {
                return Err(MidiExportError::InvalidRange);
            }
            Some((start, end))
        }
    };
    let start_sample = match args.range_kind {
        MidiExportRangeKind::All => 0,
        MidiExportRangeKind::Loop => {
            i64::try_from(cycle.start()).map_err(|_| MidiExportError::InvalidRange)?
        }
    };
    let start_tick = loop_ticks.map_or(BeatTick::ZERO, |(start, _)| start);
    let loop_end = loop_ticks.map(|(_, end)| end);
    let file_loop_end = loop_end.map(|end| file_tick(end, start_tick).max(1));
    let in_range = |tick| tick >= start_tick && loop_end.is_none_or(|end| tick < end);
    let mut end_tick = start_tick;
    let mut last_file_note_end = 0;
    let mut file = MidiFile {
        format: 1,
        ticks_per_quarter: PPQ,
        tracks: vec![MidiFileTrack {
            name: Some(project_name.to_owned()),
            ..Default::default()
        }],
        tempo_changes: Vec::new(),
        meter_changes: Vec::new(),
        end_tick: 0,
    };
    let mut tracks = Vec::new();
    let mut next_channel = 0;
    for track in project.tracks() {
        if track.kind() != TrackKind::Midi
            || (track.mute() && !args.include_muted)
            || selected
                .as_ref()
                .is_some_and(|ids| !ids.contains(&track.id()))
        {
            continue;
        }
        let automatic = automatic_channel(track, &mut next_channel);
        let mut part = MidiFileTrack {
            name: Some(track.name().to_owned()),
            ..Default::default()
        };
        let mut channel_mask = 0u16;
        let mut chase_events = Vec::new();
        for clip in track.clips() {
            let clip_muted = clip.muted && !args.include_muted;
            let ClipContent::Midi(midi) = &clip.content else {
                continue;
            };
            let clip_start = clip.placement.resolve_to_beat(tempo);
            for note in &midi.notes {
                if clip_muted {
                    continue;
                }
                let Some((on, off)) = midi.timeline_note(clip_start, note)? else {
                    continue;
                };
                // Match the playback compiler's omission of sub-sample notes.
                if tempo.beat_to_sample(off) <= tempo.beat_to_sample(on) {
                    continue;
                }
                let on = on.max(start_tick);
                let off = loop_end.map_or(off, |end| end.min(off));
                if on >= off {
                    continue;
                }
                let mut tick = file_tick(on, start_tick);
                if let Some(end) = file_loop_end {
                    tick = tick.min(end - 1);
                }
                let stop = file_tick(off, start_tick).max(tick + 1);
                let channel = automatic.unwrap_or(note.channel.min(15));
                part.notes.push(MidiFileNote {
                    tick,
                    len: stop - tick,
                    key: note.key,
                    velocity: note.velocity,
                    channel,
                });
                channel_mask |= 1 << channel;
                end_tick = end_tick.max(off);
                last_file_note_end = last_file_note_end.max(stop);
            }
            for event in &midi.events {
                let at = midi.timeline_tick(clip_start, event.at)?;
                chase_events.push(MidiChaseEvent {
                    position: tempo.beat_to_sample(at).get(),
                    channel: event.channel.min(15),
                    kind: event.kind,
                    muted: clip_muted,
                });
                if clip_muted {
                    continue;
                }
                let channel = automatic.unwrap_or(event.channel.min(15));
                if in_range(at) {
                    let tick = file_tick(at, start_tick);
                    let tick = file_loop_end.map_or(tick, |end| tick.min(end - 1));
                    part.events.push(MidiFileEvent {
                        tick,
                        kind: event.kind,
                        channel,
                    });
                    channel_mask |= 1 << channel;
                    end_tick = end_tick.max(at);
                }
            }
        }
        // Playback's compiler uses a stable sample sort after clip/event traversal.
        chase_events.sort_by_key(|event| event.position);
        let note_channels = track
            .clips()
            .iter()
            .filter_map(|clip| match &clip.content {
                ClipContent::Midi(midi) => Some(&midi.notes),
                ClipContent::Audio(_) => None,
            })
            .flat_map(|notes| notes.iter())
            .map(|note| note.channel);
        let mut initial_events = Vec::new();
        for_each_midi_track_chase(
            note_channels,
            chase_events.into_iter(),
            start_sample,
            track.pitch_bend_range(),
            |source_channel, kind| {
                let channel = automatic.unwrap_or(source_channel.min(15));
                channel_mask |= 1 << channel;
                initial_events.push(MidiFileEvent {
                    tick: 0,
                    channel,
                    kind,
                });
            },
        );
        part.events.splice(..0, initial_events);
        tracks.push(MidiExportTrack {
            track_id: track.id(),
            name: track.name().to_owned(),
            channel: automatic.or_else(|| {
                channel_mask
                    .is_power_of_two()
                    .then(|| channel_mask.trailing_zeros() as u8)
            }),
            notes: part.notes.len(),
            events: part.events.len(),
        });
        file.tracks.push(part);
    }
    let notes = tracks.iter().map(|track| track.notes).sum();
    if notes == 0 {
        return Err(MidiExportError::NothingToExport);
    }

    // The last declaration at/before the origin is carried forward to file tick zero.
    let tempos = tempo.segments();
    let first_tempo = tempos
        .partition_point(|seg| seg.start_beat() <= start_tick)
        .saturating_sub(1);
    for seg in &tempos[first_tempo..] {
        let at = seg.start_beat().max(start_tick);
        if in_range(at) {
            file.tempo_changes.push(MidiFileTempo {
                tick: file_tick(at, start_tick),
                bpm: seg.bpm(),
            });
            end_tick = end_tick.max(at);
        }
    }
    let meters = project.meta().meter_map().segments();
    let first_meter = meters
        .partition_point(|seg| seg.start_beat() <= start_tick)
        .saturating_sub(1);
    for seg in &meters[first_meter..] {
        let at = seg.start_beat().max(start_tick);
        if in_range(at) {
            let meter = seg.time_signature();
            file.meter_changes.push(MidiFileMeter {
                tick: file_tick(at, start_tick),
                numerator: meter.numerator(),
                denominator: meter.denominator(),
            });
            end_tick = end_tick.max(at);
        }
    }
    let mut markers = Vec::new();
    for marker in project.markers() {
        let at = marker.position.resolve_to_beat(tempo);
        if in_range(at) {
            markers.push((file_tick(at, start_tick), marker.name.as_str()));
            end_tick = end_tick.max(at);
        }
    }
    let mut keys = Vec::new();
    let signatures = &project.harmony().key_signatures;
    let first_key = signatures
        .partition_point(|key| key.position <= start_tick)
        .saturating_sub(1);
    for key in &signatures[first_key..] {
        let at = key.position.max(start_tick);
        if in_range(at)
            && let Some((fifths, minor)) = midi_key(key.tonic, key.mode)
        {
            keys.push((file_tick(at, start_tick), fifths, minor));
            end_tick = end_tick.max(at);
        }
    }
    if let Some(end) = loop_end {
        end_tick = end;
    } else {
        // Arrangement length includes trailing silence, but never truncates a playable note.
        for clip in project.tracks().iter().flat_map(Track::clips) {
            end_tick = end_tick.max(clip.end_beat(tempo)?);
        }
    }
    file.end_tick = file_tick(end_tick, start_tick).max(last_file_note_end);
    let bytes = file
        .encode_type_one(&markers, &keys)
        .map_err(|_| MidiExportError::Encoding)?;
    let path =
        std::path::absolute(&args.output_path).map_err(|_| MidiExportError::InvalidOutputPath)?;
    let parent = path.parent().ok_or(MidiExportError::InvalidOutputPath)?;
    let mut open_options = std::fs::OpenOptions::new();
    open_options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Match an ordinary exported file: 0666 filtered by the caller's umask.
        open_options.mode(0o666);
    }
    let mut temp = tempfile::Builder::new()
        .prefix(".float-midi-")
        .make_in(parent, |path| open_options.open(path))
        .map_err(|_| MidiExportError::Write)?;
    temp.write_all(&bytes)
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|_| MidiExportError::Write)?;
    publish_midi_file(temp, &path, overwrite, |from, to| {
        std::fs::hard_link(from, to)
    })?;
    Ok(MidiExportResult {
        path,
        revision: revision.get(),
        format: file.format,
        ticks_per_quarter: file.ticks_per_quarter,
        range: MidiExportRange {
            start_tick,
            end_tick,
        },
        tracks,
        notes,
        bytes: bytes.len(),
        blake3: blake3::hash(&bytes).to_hex().to_string(),
    })
}

fn publish_midi_file(
    temp: tempfile::NamedTempFile,
    path: &Path,
    overwrite: bool,
    link: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), MidiExportError> {
    if overwrite {
        #[cfg(windows)]
        {
            // tempfile::persist calls Win32 with unprefixed paths. The stage was
            // opened as a normal file and synced, so use std's long-path rename.
            let mut stage = temp.into_temp_path();
            std::fs::rename(&stage, path).map_err(|_| MidiExportError::Write)?;
            stage.disable_cleanup(true);
        }
        #[cfg(not(windows))]
        temp.persist(path).map_err(|_| MidiExportError::Write)?;
        return Ok(());
    }
    let temp = temp.into_temp_path();
    match publish_if_absent_with(&temp, path, false, link) {
        Ok(true) => Ok(()),
        Ok(false) => Err(MidiExportError::OutputExists),
        Err(crate::MediaError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::Unsupported =>
        {
            Err(MidiExportError::OutputLocationUnsupported)
        }
        Err(_) => Err(MidiExportError::Write),
    }
}

fn file_tick(position: BeatTick, origin: BeatTick) -> u64 {
    ((position.get() - origin.get()) as u64 + TICKS_PER_FILE_TICK / 2) / TICKS_PER_FILE_TICK
}

fn automatic_channel(track: &Track, next: &mut usize) -> Option<u8> {
    // Inspect the entire source track: range/mute filters must not rewrite manually set channels.
    let all_default = track.clips().iter().all(|clip| match &clip.content {
        ClipContent::Midi(midi) => {
            midi.notes.iter().all(|note| note.channel == 0)
                && midi.events.iter().all(|event| event.channel == 0)
        }
        ClipContent::Audio(_) => true,
    });
    if !all_default {
        return None;
    }
    if track.chain().iter().any(|effect| {
        effect.plugin_id().backend == PluginBackendKind::BuiltIn
            && effect.plugin_id().id == "float.drums"
    }) {
        return Some(9);
    }
    let channel = MELODIC_CHANNELS[*next];
    *next = (*next + 1) % MELODIC_CHANNELS.len();
    Some(channel)
}

fn midi_key(tonic: u8, mode: ScaleMode) -> Option<(i8, bool)> {
    const MAJOR_FIFTHS: [i8; 12] = [0, -5, 2, -3, 4, -1, 6, 1, -4, 3, -2, 5];
    match mode {
        ScaleMode::Major => Some((MAJOR_FIFTHS[usize::from(tonic)], false)),
        ScaleMode::NaturalMinor | ScaleMode::HarmonicMinor | ScaleMode::MelodicMinor => {
            Some((MAJOR_FIFTHS[(usize::from(tonic) + 3) % 12], true))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_hard_links_fail_closed_without_replacing_the_destination() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("song.mid");
        std::fs::write(&destination, b"existing").unwrap();
        let temp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        temp.as_file().write_all(b"new").unwrap();

        let result = publish_midi_file(temp, &destination, false, |_, _| {
            Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
        });

        assert!(matches!(
            result,
            Err(MidiExportError::OutputLocationUnsupported)
        ));
        assert_eq!(std::fs::read(&destination).unwrap(), b"existing");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
