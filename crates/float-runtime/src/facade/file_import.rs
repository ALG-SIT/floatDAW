//! Multi-file import planning: classifying dropped or picked files, reading the tempo they
//! declare, adopting that tempo on request, and turning Standard MIDI Files into tracks.
//!
//! Audio files still go through the asynchronous import worker one at a time. This module
//! adds the parts that must be decided before those jobs start (what each file is, and
//! whether the project should take its tempo) and the MIDI import, which needs no decoding
//! worker and commits as one batch.

use std::path::{Path, PathBuf};

use float_core::{
    ActionSource, Actor, AddClip, AddMeterChange, AddTempoChange, AddTrack, ApplyContext, Batch,
    BeatTick, ClipContent, ClipExtent, ClipId, ClipPlacement, Command, CommandPolicy, InsertEffect,
    InstanceId, MeterChangeId, MeterMap, MidiClipContent, MidiEvent, Note, PermissionLevel,
    SampleTime, SetMeterChangeValue, SetTempo, SetTempoChangeBpm, SetTimeSignature,
    TICKS_PER_QUARTER, TempoChangeId, TempoMap, TrackId, TrackKind,
};
use float_media::{AudioTempoHint, MidiFile, TempoHintSource};
use float_tools::CommitView;
use serde::Serialize;
use uuid::Uuid;

use super::{DesktopError, DesktopFacade, now_timestamp};

/// Audio containers the import worker decodes.
const AUDIO_EXTENSIONS: &[&str] = &[
    "wav", "wave", "aif", "aiff", "aifc", "flac", "mp3", "m4a", "mp4", "aac", "alac",
];
/// Standard MIDI File extensions, including RIFF-wrapped `.rmi`.
const MIDI_EXTENSIONS: &[&str] = &["mid", "midi", "smf", "kar", "rmi"];
/// One MIDI part creates a track, an instrument, and a clip.
const COMMANDS_PER_MIDI_PART: usize = 3;
/// More parts than this is not an arrangement anyone drops on a timeline.
const MAX_MIDI_PARTS: usize = 64;
/// Tempo and meter changes adopted from one file.
const MAX_ADOPTED_CHANGES: usize = 512;
/// Tempos closer than this are the same tempo for the "ask the user" decision.
const BPM_EPSILON: f64 = 0.005;

/// What an import candidate is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportFileKind {
    /// Decodable audio.
    Audio,
    /// Standard MIDI File.
    Midi,
    /// Neither; the UI reports and skips it.
    Unsupported,
}

/// Where a tempo offer came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportTempoSource {
    /// WAV ACID chunk.
    AcidChunk,
    /// AIFF Apple Loops chunk.
    AppleLoop,
    /// BPM tag.
    Tag,
    /// "120bpm" in the file name.
    FileName,
    /// Standard MIDI File tempo and time-signature events.
    MidiFile,
}

/// Tempo a file declares, compared against the project at the import position.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ImportTempoOffer {
    /// First tempo in the file.
    pub bpm: f64,
    /// First meter numerator, when declared.
    pub numerator: Option<u8>,
    /// First meter denominator, when declared.
    pub denominator: Option<u8>,
    /// Tempo changes after the first one (MIDI only).
    pub later_tempo_changes: usize,
    /// Meter changes after the first one (MIDI only).
    pub later_meter_changes: usize,
    /// Where the hint was read from.
    pub source: ImportTempoSource,
    /// True when adopting it would leave the project tempo and meter unchanged.
    pub matches_project: bool,
}

/// One MIDI part as it will appear as a track.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MidiPartSummary {
    /// Track name the import will use.
    pub name: String,
    /// Number of notes.
    pub note_count: usize,
    /// True when the part goes to the built-in drum instrument.
    pub percussion: bool,
}

/// Inspection result for one import candidate.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ImportFileInfo {
    /// Path as given.
    pub path: String,
    /// File name for display.
    pub file_name: String,
    /// Classification.
    pub kind: ImportFileKind,
    /// Declared tempo, when any.
    pub tempo: Option<ImportTempoOffer>,
    /// Parts a MIDI file will create, in order.
    pub midi_parts: Vec<MidiPartSummary>,
    /// Why the file cannot be imported, when it cannot.
    pub error: Option<String>,
}

/// Result of adopting a file's tempo.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ImportTempoApplied {
    /// The commit, or `None` when the project already had this tempo.
    pub commit: Option<CommitView>,
    /// The import position re-expressed after the tempo change, so the file still lands on
    /// the bar the user dropped it on.
    pub anchor_sample: i64,
}

/// A file's tempo map in file-relative beats.
struct DeclaredTempo {
    tempos: Vec<(BeatTick, f64)>,
    meters: Vec<(BeatTick, u8, u8)>,
    source: ImportTempoSource,
}

fn extension_of(path: &Path) -> String {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default()
}

fn file_name_of(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string()
}

fn file_stem_of(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string()
}

/// Classifies a path by extension, then by content for unknown extensions so a MIDI file
/// saved without one is still recognised.
pub(crate) fn classify(path: &Path) -> ImportFileKind {
    let extension = extension_of(path);
    if AUDIO_EXTENSIONS.contains(&extension.as_str()) {
        return ImportFileKind::Audio;
    }
    if MIDI_EXTENSIONS.contains(&extension.as_str()) {
        return ImportFileKind::Midi;
    }
    let mut magic = [0u8; 4];
    let read = std::fs::File::open(path)
        .and_then(|mut file| std::io::Read::read_exact(&mut file, &mut magic));
    if read.is_ok() && &magic == b"MThd" {
        ImportFileKind::Midi
    } else {
        ImportFileKind::Unsupported
    }
}

/// Converts file ticks to project ticks. Exact for every common resolution (96–960 PPQ).
fn file_ticks_to_beat(tick: u64, ticks_per_quarter: u16) -> Result<BeatTick, DesktopError> {
    let ticks = (u128::from(tick) * TICKS_PER_QUARTER as u128 + u128::from(ticks_per_quarter) / 2)
        / u128::from(ticks_per_quarter);
    let ticks = i64::try_from(ticks).map_err(|_| DesktopError::MediaTooLong)?;
    Ok(BeatTick::new(ticks)?)
}

fn declared_from_audio(hint: AudioTempoHint) -> DeclaredTempo {
    DeclaredTempo {
        tempos: vec![(BeatTick::ZERO, hint.bpm)],
        meters: hint
            .time_signature
            .map(|(numerator, denominator)| vec![(BeatTick::ZERO, numerator, denominator)])
            .unwrap_or_default(),
        source: match hint.source {
            TempoHintSource::AcidChunk => ImportTempoSource::AcidChunk,
            TempoHintSource::AppleLoop => ImportTempoSource::AppleLoop,
            TempoHintSource::Tag => ImportTempoSource::Tag,
            TempoHintSource::FileName => ImportTempoSource::FileName,
        },
    }
}

/// A MIDI file's tempo map, or `None` when it declares no tempo.
///
/// Pattern libraries often omit tempo events and put the tempo in the file name instead
/// ("Intro 63bpm_4bar.mid"), so the name is the fallback. The SMF default of 120 BPM is not
/// information worth asking about.
fn declared_from_midi(file: &MidiFile, stem: &str) -> Result<Option<DeclaredTempo>, DesktopError> {
    if file.tempo_changes.is_empty() {
        let Some(bpm) = float_media::bpm_from_file_name(stem) else {
            return Ok(None);
        };
        return Ok(Some(DeclaredTempo {
            tempos: vec![(BeatTick::ZERO, bpm)],
            meters: midi_meters(file)?,
            source: ImportTempoSource::FileName,
        }));
    }
    let ppq = file.ticks_per_quarter;
    let mut tempos = Vec::with_capacity(file.tempo_changes.len() + 1);
    // Before the first tempo event the SMF tempo is 120 BPM.
    if file.tempo_changes[0].tick > 0 {
        tempos.push((BeatTick::ZERO, 120.0));
    }
    for change in &file.tempo_changes {
        tempos.push((file_ticks_to_beat(change.tick, ppq)?, round_bpm(change.bpm)));
    }
    Ok(Some(DeclaredTempo {
        tempos,
        meters: midi_meters(file)?,
        source: ImportTempoSource::MidiFile,
    }))
}

fn midi_meters(file: &MidiFile) -> Result<Vec<(BeatTick, u8, u8)>, DesktopError> {
    let mut meters = Vec::with_capacity(file.meter_changes.len() + 1);
    // Before the first time-signature event the SMF meter is 4/4.
    if file
        .meter_changes
        .first()
        .is_some_and(|change| change.tick > 0)
    {
        meters.push((BeatTick::ZERO, 4, 4));
    }
    for change in &file.meter_changes {
        meters.push((
            file_ticks_to_beat(change.tick, file.ticks_per_quarter)?,
            change.numerator,
            change.denominator,
        ));
    }
    Ok(meters)
}

/// SMF tempos are whole microseconds per quarter; 120 BPM must stay 120, not 119.99999.
fn round_bpm(bpm: f64) -> f64 {
    (bpm * 1000.0).round() / 1000.0
}

fn read_declared_tempo(path: &Path) -> Result<Option<DeclaredTempo>, DesktopError> {
    match classify(path) {
        ImportFileKind::Audio => {
            Ok(float_media::read_audio_tempo_hint(path).map(declared_from_audio))
        }
        ImportFileKind::Midi => declared_from_midi(&MidiFile::read(path)?, &file_stem_of(path)),
        ImportFileKind::Unsupported => Ok(None),
    }
}

/// The musical position of an import anchor given in samples.
///
/// The UI snaps drops to the grid in samples, and a sample cannot hold a beat exactly, so
/// converting back can land a tick or two off the bar line. Among the ticks that map to the
/// same sample, prefer the one on the coarsest note grid; an unsnapped drop keeps its exact
/// position because no grid tick maps to its sample.
fn anchor_beat(tempo: &TempoMap, anchor_sample: i64) -> Result<BeatTick, DesktopError> {
    let sample = SampleTime::new(anchor_sample.max(0))?;
    let beat = tempo.sample_to_beat(sample);
    for division in [1, 2, 3, 4, 6, 8, 12, 16, 24, 32, 64, 128, 960] {
        let grid = TICKS_PER_QUARTER / division;
        let candidate = BeatTick::new((beat.get() + grid / 2) / grid * grid)?;
        if tempo.beat_to_sample(candidate) == sample {
            return Ok(candidate);
        }
    }
    Ok(beat)
}

fn bpm_at(tempo: &TempoMap, beat: BeatTick) -> f64 {
    tempo
        .segments()
        .iter()
        .rev()
        .find(|segment| segment.start_beat() <= beat)
        .map_or_else(|| tempo.segments()[0].bpm(), |segment| segment.bpm())
}

fn matches_project(
    declared: &DeclaredTempo,
    tempo: &TempoMap,
    meter: &MeterMap,
    anchor: BeatTick,
) -> bool {
    // A file with its own tempo or meter changes always differs: the project would gain them.
    if declared.tempos.len() > 1 || declared.meters.len() > 1 {
        return false;
    }
    let same_tempo = (bpm_at(tempo, anchor) - declared.tempos[0].1).abs() < BPM_EPSILON;
    let same_meter = declared
        .meters
        .first()
        .is_none_or(|&(_, numerator, denominator)| {
            let current = meter.time_signature_at(anchor);
            current.numerator() == numerator && current.denominator() == denominator
        });
    same_tempo && same_meter
}

/// Track names for MIDI parts: the file's own names when it has them, otherwise the file
/// name, numbered when one file yields several unnamed parts.
fn midi_part_names(stem: &str, file: &MidiFile) -> Vec<String> {
    let parts = file.parts();
    let unnamed = parts.iter().filter(|part| part.name.is_none()).count();
    let mut counter = 0;
    parts
        .iter()
        .map(|part| match (&part.name, part.channel) {
            (Some(name), Some(channel)) if file.format == 0 => {
                format!("{name} Ch {}", channel + 1)
            }
            (Some(name), _) => name.clone(),
            (None, Some(channel)) if file.format == 0 => format!("{stem} Ch {}", channel + 1),
            (None, _) if unnamed > 1 => {
                counter += 1;
                format!("{stem} {counter}")
            }
            (None, _) => stem.to_string(),
        })
        .collect()
}

fn ui_context(max_commands: usize) -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        now_timestamp(),
        CommandPolicy::for_level(PermissionLevel::ExecuteSafe, max_commands),
    )
    .with_confirmation(false)
    .with_source(ActionSource::Ui)
}

impl DesktopFacade {
    /// Classifies import candidates and reads the tempo each declares, compared against the
    /// project tempo at `anchor_sample`. Reads files only; never changes the project.
    pub fn inspect_import_files(
        &self,
        paths: &[PathBuf],
        anchor_sample: i64,
    ) -> Result<Vec<ImportFileInfo>, DesktopError> {
        let snapshot = self.service.snapshot()?;
        let project = snapshot.project();
        let tempo = project.meta().tempo_map();
        let meter = project.meta().meter_map();
        let anchor = anchor_beat(tempo, anchor_sample)?;
        Ok(paths
            .iter()
            .map(|path| {
                let kind = classify(path);
                let mut info = ImportFileInfo {
                    path: path.to_string_lossy().to_string(),
                    file_name: file_name_of(path),
                    kind,
                    tempo: None,
                    midi_parts: Vec::new(),
                    error: None,
                };
                let declared = match kind {
                    ImportFileKind::Audio => {
                        float_media::read_audio_tempo_hint(path).map(declared_from_audio)
                    }
                    ImportFileKind::Midi => match MidiFile::read(path) {
                        Ok(file) => {
                            let names = midi_part_names(&file_stem_of(path), &file);
                            info.midi_parts = file
                                .parts()
                                .into_iter()
                                .zip(names)
                                .map(|(part, name)| MidiPartSummary {
                                    name,
                                    note_count: part.notes.len(),
                                    percussion: part.is_percussion(),
                                })
                                .collect();
                            if info.midi_parts.is_empty() {
                                info.error = Some("the MIDI file contains no notes".into());
                            }
                            declared_from_midi(&file, &file_stem_of(path))
                                .ok()
                                .flatten()
                        }
                        Err(error) => {
                            info.error = Some(error.to_string());
                            None
                        }
                    },
                    ImportFileKind::Unsupported => None,
                };
                info.tempo = declared.map(|declared| ImportTempoOffer {
                    bpm: declared.tempos[0].1,
                    numerator: declared.meters.first().map(|meter| meter.1),
                    denominator: declared.meters.first().map(|meter| meter.2),
                    later_tempo_changes: declared.tempos.len().saturating_sub(1),
                    later_meter_changes: declared.meters.len().saturating_sub(1),
                    source: declared.source,
                    matches_project: matches_project(&declared, tempo, meter, anchor),
                });
                info
            })
            .collect())
    }

    /// Adopts the tempo (and meter) a file declares, starting at the import position.
    ///
    /// The file's first tempo replaces the tempo at the anchor: at the project origin that is
    /// the project tempo, elsewhere it becomes a tempo change on the anchor beat. Later MIDI
    /// tempo and meter changes follow at the same musical offsets as in the file. Existing
    /// project changes are kept (removing them would be destructive); a change already on
    /// the same beat is updated instead of duplicated. Everything commits as one undo step.
    pub fn apply_import_tempo(
        &self,
        path: &Path,
        anchor_sample: i64,
    ) -> Result<ImportTempoApplied, DesktopError> {
        let declared = read_declared_tempo(path)?.ok_or(DesktopError::NoImportTempo)?;
        if declared.tempos.len() + declared.meters.len() > MAX_ADOPTED_CHANGES {
            return Err(DesktopError::NoImportTempo);
        }
        let snapshot = self.service.snapshot()?;
        let revision = snapshot.revision();
        let project = snapshot.project();
        let mut tempo = project.meta().tempo_map().clone();
        let mut meter = project.meta().meter_map().clone();
        let anchor = anchor_beat(&tempo, anchor_sample)?;

        // Each step skips values already in effect at its position, and updates the
        // simulated maps so later steps see the earlier ones.
        let mut commands = Vec::new();
        for &(offset, bpm) in &declared.tempos {
            let position = anchor.checked_add(offset.get())?;
            if (bpm_at(&tempo, position) - bpm).abs() < BPM_EPSILON {
                continue;
            }
            let existing = tempo
                .segments()
                .iter()
                .find(|segment| segment.start_beat() == position)
                .map(|segment| segment.id());
            match existing {
                Some(_) if position == BeatTick::ZERO => {
                    tempo = tempo.set_initial_bpm(bpm)?;
                    commands.push(Command::SetTempo(SetTempo { bpm, at: None }));
                }
                Some(id) => {
                    tempo = tempo.set_change_bpm(id, bpm)?;
                    commands.push(Command::SetTempoChangeBpm(SetTempoChangeBpm { id, bpm }));
                }
                None => {
                    let id = TempoChangeId::from_uuid(Uuid::new_v4());
                    tempo = tempo.add_change(id, position, bpm)?;
                    commands.push(Command::AddTempoChange(AddTempoChange {
                        id,
                        position,
                        bpm,
                    }));
                }
            }
        }
        for &(offset, numerator, denominator) in &declared.meters {
            let position = anchor.checked_add(offset.get())?;
            let signature = float_core::TimeSignature::new(numerator, denominator)?;
            if meter.time_signature_at(position) == signature {
                continue;
            }
            let existing = meter
                .segments()
                .iter()
                .find(|segment| segment.start_beat() == position)
                .map(|segment| segment.id());
            match existing {
                Some(_) if position == BeatTick::ZERO => {
                    meter = meter.set_initial(signature)?;
                    commands.push(Command::SetTimeSignature(SetTimeSignature {
                        numerator,
                        denominator,
                    }));
                }
                Some(id) => {
                    meter = meter.set_change_value(id, signature)?;
                    commands.push(Command::SetMeterChangeValue(SetMeterChangeValue {
                        id,
                        numerator,
                        denominator,
                        beat_groups: Vec::new(),
                    }));
                }
                None => {
                    let id = MeterChangeId::from_uuid(Uuid::new_v4());
                    meter = meter.add_change(id, position, signature)?;
                    commands.push(Command::AddMeterChange(AddMeterChange {
                        id,
                        position,
                        numerator,
                        denominator,
                    }));
                }
            }
        }

        let anchor_sample = tempo.beat_to_sample(anchor).get();
        if commands.is_empty() {
            return Ok(ImportTempoApplied {
                commit: None,
                anchor_sample,
            });
        }
        let max_commands = commands.len();
        let batch = Batch::new(format!("Use tempo from {}", file_name_of(path)), commands);
        let (commit, _) = self.service.apply_batch_and_snapshot(
            batch,
            Some(revision),
            ui_context(max_commands),
        )?;
        Ok(ImportTempoApplied {
            commit: Some(CommitView::from(commit)),
            anchor_sample,
        })
    }

    /// Imports a Standard MIDI File as one undo step.
    ///
    /// Each part (a format 1 track, or one channel of a format 0 file) becomes a MIDI track
    /// with the built-in synth, or the built-in drum kit for channel 10, holding one clip that
    /// starts at `start_sample`. When `track_id` names a MIDI track and the file has a single
    /// part, the clip goes onto that track instead and no instrument is added.
    pub fn import_midi_file(
        &self,
        path: &Path,
        track_id: Option<TrackId>,
        start_sample: i64,
    ) -> Result<CommitView, DesktopError> {
        let file = MidiFile::read(path)?;
        let parts = file.parts();
        if parts.is_empty() {
            return Err(DesktopError::EmptyMidiFile);
        }
        if parts.len() > MAX_MIDI_PARTS {
            return Err(DesktopError::TooManyMidiParts);
        }
        let names = midi_part_names(&file_stem_of(path), &file);
        let snapshot = self.service.snapshot()?;
        let revision = snapshot.revision();
        let project = snapshot.project();
        let start = anchor_beat(project.meta().tempo_map(), start_sample)?;
        let ppq = file.ticks_per_quarter;

        // One clip length for every part keeps the parts aligned as a block when moved.
        let last_note_end = parts
            .iter()
            .flat_map(|part| part.notes.iter())
            .map(|note| note.tick.saturating_add(note.len))
            .max()
            .unwrap_or(0);
        let end = file_ticks_to_beat(file.end_tick.max(last_note_end), ppq)?.get();
        let quarters = (end + TICKS_PER_QUARTER - 1) / TICKS_PER_QUARTER;
        let len = BeatTick::new(quarters.max(1) * TICKS_PER_QUARTER)?;

        let existing_target = track_id.filter(|id| {
            parts.len() == 1
                && project
                    .track(*id)
                    .is_some_and(|track| track.kind() == TrackKind::Midi)
        });

        let mut commands = Vec::with_capacity(parts.len() * COMMANDS_PER_MIDI_PART);
        for (part, name) in parts.iter().zip(names) {
            let track = match existing_target {
                Some(id) => id,
                None => {
                    let id = TrackId::from_uuid(Uuid::new_v4());
                    commands.push(Command::AddTrack(AddTrack {
                        id,
                        kind: TrackKind::Midi,
                        name,
                    }));
                    commands.push(Command::InsertEffect(InsertEffect {
                        track: id,
                        instance: InstanceId::from_uuid(Uuid::new_v4()),
                        plugin_id: if part.is_percussion() {
                            "builtin:float.drums".into()
                        } else {
                            "builtin:float.synth".into()
                        },
                        at: 0,
                    }));
                    id
                }
            };
            let notes = part
                .notes
                .iter()
                .map(|note| {
                    Ok(Note::with_channel(
                        file_ticks_to_beat(note.tick, ppq)?,
                        BeatTick::new(file_ticks_to_beat(note.len, ppq)?.get().max(1))?,
                        note.key,
                        note.velocity,
                        note.channel,
                    ))
                })
                .collect::<Result<Vec<_>, DesktopError>>()?;
            let events = part
                .events
                .iter()
                .map(|event| {
                    Ok(MidiEvent::with_channel(
                        file_ticks_to_beat(event.tick, ppq)?,
                        event.kind,
                        event.channel,
                    ))
                })
                .collect::<Result<Vec<_>, DesktopError>>()?;
            commands.push(Command::AddClip(AddClip {
                track,
                clip: ClipId::from_uuid(Uuid::new_v4()),
                placement: ClipPlacement::Musical { start },
                extent: ClipExtent::Musical { len },
                content: ClipContent::Midi(MidiClipContent {
                    notes,
                    events,
                    local_start: BeatTick::ZERO,
                    local_len: len,
                }),
            }));
        }

        let max_commands = commands.len();
        let batch = Batch::new(format!("Import {}", file_name_of(path)), commands);
        let (commit, _) = self.service.apply_batch_and_snapshot(
            batch,
            Some(revision),
            ui_context(max_commands),
        )?;
        Ok(CommitView::from(commit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_ticks_map_exactly_for_common_resolutions() {
        for ppq in [96u16, 192, 240, 384, 480, 960] {
            assert_eq!(
                file_ticks_to_beat(u64::from(ppq) * 3, ppq).unwrap().get(),
                3 * TICKS_PER_QUARTER
            );
        }
        // 1000 PPQ does not divide the project resolution; it rounds to the nearest tick.
        assert_eq!(file_ticks_to_beat(1, 1000).unwrap().get(), 960);
    }

    #[test]
    fn anchors_snap_to_the_grid_tick_that_shares_their_sample() {
        let tempo = TempoMap::constant(96_000, 152.0).unwrap();
        // Bar 2 in 4/4 at 152 BPM is 151 578.9 samples; the UI sends the rounded sample.
        let bar = BeatTick::new(4 * TICKS_PER_QUARTER).unwrap();
        let sample = tempo.beat_to_sample(bar).get();
        assert_ne!(tempo.sample_to_beat(SampleTime::new(sample).unwrap()), bar);
        assert_eq!(anchor_beat(&tempo, sample).unwrap(), bar);
        // A position off every grid keeps its own tick.
        let free = tempo.sample_to_beat(SampleTime::new(12_345).unwrap());
        assert_eq!(anchor_beat(&tempo, 12_345).unwrap(), free);
    }

    #[test]
    fn classify_by_extension_and_midi_magic() {
        let dir = tempfile::tempdir().unwrap();
        let unknown = dir.path().join("song");
        std::fs::write(&unknown, b"MThd\0\0\0\x06").unwrap();
        assert_eq!(classify(&unknown), ImportFileKind::Midi);
        let text = dir.path().join("notes.txt");
        std::fs::write(&text, b"hello").unwrap();
        assert_eq!(classify(&text), ImportFileKind::Unsupported);
        assert_eq!(classify(Path::new("Loop.WAV")), ImportFileKind::Audio);
        assert_eq!(classify(Path::new("song.MID")), ImportFileKind::Midi);
    }
}
