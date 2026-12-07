//! Standard MIDI File (SMF) reader for drag-and-drop and picker imports.
//!
//! The reader keeps file ticks as they are and leaves the conversion to project
//! [`float_core::BeatTick`]s to the caller, so the one canonical time conversion stays in
//! `float-core`. Only the subset a DAW import needs is decoded: notes, the channel messages
//! `float-core` models, tempo, meter, and track names. System-exclusive data and unknown
//! meta events are skipped rather than rejected.

use std::path::Path;

use float_core::MidiEventKind;
use thiserror::Error;

/// Upper bound on the file size read into memory. Real arrangements are well under 1 MiB.
const MAX_SMF_BYTES: u64 = 16 * 1024 * 1024;

/// Errors from reading a Standard MIDI File.
#[derive(Debug, Error)]
pub enum MidiFileError {
    /// The file could not be read.
    #[error("could not read the MIDI file: {0}")]
    Io(#[from] std::io::Error),
    /// The file has no `MThd` header.
    #[error("the file is not a Standard MIDI File")]
    NotMidi,
    /// A chunk or event ended before its declared length.
    #[error("the MIDI file is truncated or corrupt")]
    Truncated,
    /// SMPTE time division has no musical beat to map onto the project.
    #[error("MIDI files with SMPTE time division are not supported")]
    SmpteDivision,
    /// The file exceeds the import size bound.
    #[error("the MIDI file is too large to import")]
    TooLarge,
}

/// One note with its file-tick position and length.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiFileNote {
    /// Absolute note-on tick.
    pub tick: u64,
    /// Length in ticks; at least one.
    pub len: u64,
    /// MIDI key number.
    pub key: u8,
    /// Note-on velocity in `1..=127`.
    pub velocity: u8,
    /// MIDI channel in `0..=15`.
    pub channel: u8,
}

/// One controller or expression event at a file tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiFileEvent {
    /// Absolute event tick.
    pub tick: u64,
    /// Typed event payload.
    pub kind: MidiEventKind,
    /// MIDI channel in `0..=15`.
    pub channel: u8,
}

/// One tempo change at a file tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MidiFileTempo {
    /// Absolute tick of the change.
    pub tick: u64,
    /// Tempo in quarter notes per minute.
    pub bpm: f64,
}

/// One time-signature change at a file tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiFileMeter {
    /// Absolute tick of the change.
    pub tick: u64,
    /// Beats per measure.
    pub numerator: u8,
    /// Beat note value; a power of two.
    pub denominator: u8,
}

/// One `MTrk` chunk.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MidiFileTrack {
    /// Track name meta event, when present.
    pub name: Option<String>,
    /// Notes in ascending tick order.
    pub notes: Vec<MidiFileNote>,
    /// Controller and expression events in ascending tick order.
    pub events: Vec<MidiFileEvent>,
}

/// One instrument part to place on its own project track.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MidiFilePart {
    /// Name from the source track, when the file names it.
    pub name: Option<String>,
    /// The single channel this part was split from (format 0), or the channel every note uses.
    pub channel: Option<u8>,
    /// Notes in ascending tick order.
    pub notes: Vec<MidiFileNote>,
    /// Events in ascending tick order.
    pub events: Vec<MidiFileEvent>,
}

impl MidiFilePart {
    /// True when every note is on the General MIDI percussion channel (channel 10).
    pub fn is_percussion(&self) -> bool {
        !self.notes.is_empty() && self.notes.iter().all(|note| note.channel == 9)
    }
}

/// A decoded Standard MIDI File.
#[derive(Clone, Debug, PartialEq)]
pub struct MidiFile {
    /// SMF format (0, 1 or 2).
    pub format: u16,
    /// Ticks per quarter note.
    pub ticks_per_quarter: u16,
    /// Every `MTrk` chunk in file order.
    pub tracks: Vec<MidiFileTrack>,
    /// Tempo changes from all tracks, ascending, one per tick.
    pub tempo_changes: Vec<MidiFileTempo>,
    /// Meter changes from all tracks, ascending, one per tick.
    pub meter_changes: Vec<MidiFileMeter>,
    /// Latest tick reached by any track, including its end-of-track event.
    pub end_tick: u64,
}

/// A value that cannot be represented in an SMF Type 1 file.
#[derive(Debug, Error)]
#[error("MIDI export exceeds the Standard MIDI File limits")]
pub struct MidiFileWriteError;

impl MidiFile {
    /// Encodes a Type 1 file with the supplied marker and key metadata in track zero.
    pub fn encode_type_one(
        &self,
        markers: &[(u64, &str)],
        keys: &[(u64, i8, bool)],
    ) -> Result<Vec<u8>, MidiFileWriteError> {
        let count = u16::try_from(self.tracks.len()).map_err(|_| MidiFileWriteError)?;
        if count == 0 || !(1..=0x7fff).contains(&self.ticks_per_quarter) {
            return Err(MidiFileWriteError);
        }
        let mut bytes = b"MThd\0\0\0\x06\0\x01".to_vec();
        bytes.extend(count.to_be_bytes());
        bytes.extend(self.ticks_per_quarter.to_be_bytes());
        for (index, track) in self.tracks.iter().enumerate() {
            // At the same tick: metadata/control first, note-off before note-on.
            let mut events = Vec::new();
            if let Some(name) = &track.name {
                events.push((0, 0, meta(0x03, name.as_bytes())?));
            }
            if index == 0 {
                for tempo in &self.tempo_changes {
                    let micros = (60_000_000.0 / tempo.bpm).round();
                    if !(1.0..=16_777_215.0).contains(&micros) {
                        return Err(MidiFileWriteError);
                    }
                    events.push((
                        tempo.tick,
                        0,
                        meta(0x51, &(micros as u32).to_be_bytes()[1..])?,
                    ));
                }
                for meter in &self.meter_changes {
                    if meter.numerator == 0 || !meter.denominator.is_power_of_two() {
                        return Err(MidiFileWriteError);
                    }
                    events.push((
                        meter.tick,
                        0,
                        meta(
                            0x58,
                            &[
                                meter.numerator,
                                meter.denominator.trailing_zeros() as u8,
                                24,
                                8,
                            ],
                        )?,
                    ));
                }
                for &(tick, name) in markers {
                    events.push((tick, 0, meta(0x06, name.as_bytes())?));
                }
                for &(tick, fifths, minor) in keys {
                    if !(-7..=7).contains(&fifths) {
                        return Err(MidiFileWriteError);
                    }
                    events.push((tick, 0, meta(0x59, &[fifths as u8, u8::from(minor)])?));
                }
            }
            for event in &track.events {
                let channel = event.channel;
                if channel > 15 || event.kind.validate().is_err() {
                    return Err(MidiFileWriteError);
                }
                let data = match event.kind {
                    MidiEventKind::ControlChange { controller, value } => {
                        vec![0xb0 | channel, controller, value]
                    }
                    MidiEventKind::PitchBend { value } => {
                        vec![0xe0 | channel, (value & 127) as u8, (value >> 7) as u8]
                    }
                    MidiEventKind::ChannelPressure { value } => vec![0xd0 | channel, value],
                    MidiEventKind::ProgramChange { program } => vec![0xc0 | channel, program],
                };
                events.push((event.tick, 0, data));
            }
            for note in &track.notes {
                if note.channel > 15 || note.key > 127 || !(1..=127).contains(&note.velocity) {
                    return Err(MidiFileWriteError);
                }
                let end = note
                    .tick
                    .checked_add(note.len.max(1))
                    .ok_or(MidiFileWriteError)?;
                events.push((
                    note.tick,
                    2,
                    vec![0x90 | note.channel, note.key, note.velocity],
                ));
                events.push((end, 1, vec![0x80 | note.channel, note.key, 0]));
            }
            events.sort_by_key(|event| (event.0, event.1));
            let mut body = Vec::new();
            let mut previous = 0;
            for (tick, _, data) in events {
                write_delta(tick - previous, &mut body)?;
                body.extend(data);
                previous = tick;
            }
            write_delta(self.end_tick.saturating_sub(previous), &mut body)?;
            body.extend([0xff, 0x2f, 0]);
            let len = u32::try_from(body.len()).map_err(|_| MidiFileWriteError)?;
            if (bytes.len() + 8 + body.len()) as u64 > MAX_SMF_BYTES {
                return Err(MidiFileWriteError);
            }
            bytes.extend(b"MTrk");
            bytes.extend(len.to_be_bytes());
            bytes.extend(body);
        }
        Ok(bytes)
    }

    /// Reads and decodes a file from disk.
    pub fn read(path: &Path) -> Result<Self, MidiFileError> {
        if std::fs::metadata(path)?.len() > MAX_SMF_BYTES {
            return Err(MidiFileError::TooLarge);
        }
        Self::parse(&std::fs::read(path)?)
    }

    /// Decodes an in-memory file. RIFF `RMID` wrappers are unwrapped.
    pub fn parse(bytes: &[u8]) -> Result<Self, MidiFileError> {
        let bytes = unwrap_rmid(bytes);
        let mut reader = Reader::new(bytes);
        if reader.take(4)? != b"MThd" {
            return Err(MidiFileError::NotMidi);
        }
        let header_len = reader.u32()? as usize;
        let header = reader.take(header_len)?;
        if header.len() < 6 {
            return Err(MidiFileError::Truncated);
        }
        let format = u16::from_be_bytes([header[0], header[1]]);
        let declared_tracks = u16::from_be_bytes([header[2], header[3]]);
        let division = u16::from_be_bytes([header[4], header[5]]);
        if division & 0x8000 != 0 {
            return Err(MidiFileError::SmpteDivision);
        }
        if division == 0 {
            return Err(MidiFileError::Truncated);
        }

        let mut file = Self {
            format,
            ticks_per_quarter: division,
            tracks: Vec::new(),
            tempo_changes: Vec::new(),
            meter_changes: Vec::new(),
            end_tick: 0,
        };
        while file.tracks.len() < usize::from(declared_tracks) && !reader.is_empty() {
            let id = reader.take(4)?;
            let len = reader.u32()? as usize;
            // Some writers declare a length past the end of the file; read what exists.
            let body = reader.take_up_to(len);
            if id == b"MTrk" {
                let track = parse_track(body, &mut file)?;
                file.tracks.push(track);
            }
        }
        if file.tracks.is_empty() {
            return Err(MidiFileError::Truncated);
        }
        sort_and_dedup_by_tick(&mut file.tempo_changes, |change| change.tick);
        sort_and_dedup_by_tick(&mut file.meter_changes, |change| change.tick);
        Ok(file)
    }

    /// Splits the file into instrument parts that each become one project track.
    ///
    /// Format 0 files hold every channel in one track, so they are split by channel the way
    /// other DAWs do. Format 1 and 2 tracks stay whole. Tracks without notes (conductor
    /// tracks, controller-only tracks) are dropped.
    pub fn parts(&self) -> Vec<MidiFilePart> {
        let mut parts = Vec::new();
        for track in &self.tracks {
            if track.notes.is_empty() {
                continue;
            }
            if self.format == 0 {
                for channel in 0..16u8 {
                    let notes: Vec<_> = track
                        .notes
                        .iter()
                        .copied()
                        .filter(|note| note.channel == channel)
                        .collect();
                    if notes.is_empty() {
                        continue;
                    }
                    let events = track
                        .events
                        .iter()
                        .copied()
                        .filter(|event| event.channel == channel)
                        .collect();
                    parts.push(MidiFilePart {
                        name: track.name.clone(),
                        channel: Some(channel),
                        notes,
                        events,
                    });
                }
            } else {
                let first = track.notes[0].channel;
                let single = track.notes.iter().all(|note| note.channel == first);
                parts.push(MidiFilePart {
                    name: track.name.clone(),
                    channel: single.then_some(first),
                    notes: track.notes.clone(),
                    events: track.events.clone(),
                });
            }
        }
        parts
    }
}

const MAX_VLQ: u64 = 0x0fff_ffff;

fn write_vlq(mut value: u64, out: &mut Vec<u8>) -> Result<(), MidiFileWriteError> {
    if value > MAX_VLQ {
        return Err(MidiFileWriteError);
    }
    let mut buf = [0; 4];
    let mut start = 3;
    buf[start] = (value & 127) as u8;
    while value >= 128 {
        value >>= 7;
        start -= 1;
        buf[start] = 0x80 | (value & 127) as u8;
    }
    out.extend_from_slice(&buf[start..]);
    Ok(())
}

fn write_delta(mut delta: u64, out: &mut Vec<u8>) -> Result<(), MidiFileWriteError> {
    // A neutral, empty text event can carry time across a gap larger than one VLQ.
    while delta > MAX_VLQ {
        if out.len() as u64 >= MAX_SMF_BYTES {
            return Err(MidiFileWriteError);
        }
        write_vlq(MAX_VLQ, out)?;
        out.extend([0xff, 0x01, 0]);
        delta -= MAX_VLQ;
    }
    write_vlq(delta, out)
}

fn meta(kind: u8, data: &[u8]) -> Result<Vec<u8>, MidiFileWriteError> {
    let mut bytes = vec![0xff, kind];
    write_vlq(data.len() as u64, &mut bytes)?;
    bytes.extend(data);
    Ok(bytes)
}

#[cfg(test)]
#[test]
fn type_one_writer_round_trips() {
    let file = MidiFile {
        format: 1,
        ticks_per_quarter: 960,
        tracks: vec![
            MidiFileTrack {
                name: Some("曲".into()),
                ..Default::default()
            },
            MidiFileTrack {
                name: Some("Piano".into()),
                notes: vec![MidiFileNote {
                    tick: 128,
                    len: 16_384,
                    key: 60,
                    velocity: 100,
                    channel: 4,
                }],
                events: [
                    MidiEventKind::ControlChange {
                        controller: 64,
                        value: 127,
                    },
                    MidiEventKind::PitchBend { value: 12_345 },
                    MidiEventKind::ProgramChange { program: 7 },
                    MidiEventKind::ChannelPressure { value: 12 },
                ]
                .into_iter()
                .map(|kind| MidiFileEvent {
                    tick: 32,
                    kind,
                    channel: 4,
                })
                .collect(),
            },
        ],
        tempo_changes: vec![MidiFileTempo {
            tick: 0,
            bpm: 120.0,
        }],
        meter_changes: vec![MidiFileMeter {
            tick: 0,
            numerator: 7,
            denominator: 8,
        }],
        end_tick: 17_000,
    };
    let bytes = file
        .encode_type_one(&[(960, "Verse")], &[(0, -3, true)])
        .unwrap();
    assert_eq!(MidiFile::parse(&bytes).unwrap(), file);
    assert!(bytes.windows(8).any(|b| b == b"\xff\x06\x05Verse"));
    assert!(bytes.windows(5).any(|b| b == [0xff, 0x59, 2, 253, 1]));
}

fn unwrap_rmid(bytes: &[u8]) -> &[u8] {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"RMID" {
        return bytes;
    }
    let mut offset = 12;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let len = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let start = offset + 8;
        let end = start.saturating_add(len).min(bytes.len());
        if id == b"data" {
            return &bytes[start..end];
        }
        offset = end + (len & 1);
    }
    bytes
}

fn sort_and_dedup_by_tick<T>(items: &mut Vec<T>, tick: impl Fn(&T) -> u64) {
    // Stable sort keeps file order within one tick, so the last change at a tick wins.
    items.sort_by_key(&tick);
    let mut deduped: Vec<T> = Vec::with_capacity(items.len());
    for item in items.drain(..) {
        if deduped.last().is_some_and(|last| tick(last) == tick(&item)) {
            deduped.pop();
        }
        deduped.push(item);
    }
    *items = deduped;
}

fn parse_track(body: &[u8], file: &mut MidiFile) -> Result<MidiFileTrack, MidiFileError> {
    let mut reader = Reader::new(body);
    let mut track = MidiFileTrack::default();
    let mut tick: u64 = 0;
    let mut running_status: Option<u8> = None;
    // Open note-ons per (channel, key), oldest first, so overlapping repeats pair FIFO.
    let mut open: Vec<Vec<(u64, u8)>> = vec![Vec::new(); 16 * 128];

    while !reader.is_empty() {
        tick = tick.saturating_add(u64::from(reader.vlq()?));
        let first = reader.u8()?;
        let (status, first_data) = if first & 0x80 != 0 {
            (first, None)
        } else {
            // Running status reuses the previous channel status for this data byte.
            (running_status.ok_or(MidiFileError::Truncated)?, Some(first))
        };
        match status {
            0xff => {
                let kind = reader.u8()?;
                let len = reader.vlq()? as usize;
                let data = reader.take(len)?;
                match kind {
                    0x2f => break,
                    0x03 if track.name.is_none() => {
                        let name = String::from_utf8_lossy(data).trim().to_string();
                        if !name.is_empty() {
                            track.name = Some(name);
                        }
                    }
                    0x51 if data.len() >= 3 => {
                        let micros = u32::from_be_bytes([0, data[0], data[1], data[2]]);
                        if micros > 0 {
                            file.tempo_changes.push(MidiFileTempo {
                                tick,
                                bpm: 60_000_000.0 / f64::from(micros),
                            });
                        }
                    }
                    0x58 if data.len() >= 2 => {
                        let denominator = 1u32.checked_shl(u32::from(data[1])).unwrap_or(0);
                        if data[0] > 0 && (1..=64).contains(&denominator) {
                            file.meter_changes.push(MidiFileMeter {
                                tick,
                                numerator: data[0],
                                denominator: denominator as u8,
                            });
                        }
                    }
                    _ => {}
                }
            }
            0xf0 | 0xf7 => {
                let len = reader.vlq()? as usize;
                reader.take(len)?;
            }
            0x80..=0xef => {
                running_status = Some(status);
                let channel = status & 0x0f;
                let mut first_data = first_data;
                let mut next = || -> Result<u8, MidiFileError> {
                    match first_data.take() {
                        Some(byte) => Ok(byte & 0x7f),
                        None => Ok(reader.u8()? & 0x7f),
                    }
                };
                match status & 0xf0 {
                    0x80 | 0x90 => {
                        let key = next()?;
                        let velocity = next()?;
                        let slot = &mut open[usize::from(channel) * 128 + usize::from(key)];
                        if status & 0xf0 == 0x90 && velocity > 0 {
                            slot.push((tick, velocity));
                        } else if !slot.is_empty() {
                            let (start, velocity) = slot.remove(0);
                            track.notes.push(MidiFileNote {
                                tick: start,
                                len: tick.saturating_sub(start).max(1),
                                key,
                                velocity,
                                channel,
                            });
                        }
                    }
                    0xa0 => {
                        // Polyphonic key pressure has no project model; skip it.
                        next()?;
                        next()?;
                    }
                    0xb0 => {
                        let controller = next()?;
                        let value = next()?;
                        track.events.push(MidiFileEvent {
                            tick,
                            kind: MidiEventKind::ControlChange { controller, value },
                            channel,
                        });
                    }
                    0xc0 => {
                        let program = next()?;
                        track.events.push(MidiFileEvent {
                            tick,
                            kind: MidiEventKind::ProgramChange { program },
                            channel,
                        });
                    }
                    0xd0 => {
                        let value = next()?;
                        track.events.push(MidiFileEvent {
                            tick,
                            kind: MidiEventKind::ChannelPressure { value },
                            channel,
                        });
                    }
                    _ => {
                        let lsb = next()?;
                        let msb = next()?;
                        track.events.push(MidiFileEvent {
                            tick,
                            kind: MidiEventKind::PitchBend {
                                value: (u16::from(msb) << 7) | u16::from(lsb),
                            },
                            channel,
                        });
                    }
                }
            }
            // System common/real-time bytes do not belong in files; stop rather than misread.
            _ => return Err(MidiFileError::Truncated),
        }
    }

    // Notes still sounding at end of track end there.
    for (index, slot) in open.into_iter().enumerate() {
        for (start, velocity) in slot {
            track.notes.push(MidiFileNote {
                tick: start,
                len: tick.saturating_sub(start).max(1),
                key: (index % 128) as u8,
                velocity,
                channel: (index / 128) as u8,
            });
        }
    }
    track
        .notes
        .sort_by_key(|note| (note.tick, note.channel, note.key));
    file.end_tick = file.end_tick.max(tick);
    Ok(track)
}

struct Reader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn is_empty(&self) -> bool {
        self.offset >= self.bytes.len()
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], MidiFileError> {
        let end = self
            .offset
            .checked_add(len)
            .filter(|end| *end <= self.bytes.len())
            .ok_or(MidiFileError::Truncated)?;
        let slice = &self.bytes[self.offset..end];
        self.offset = end;
        Ok(slice)
    }

    fn take_up_to(&mut self, len: usize) -> &'a [u8] {
        let end = self.offset.saturating_add(len).min(self.bytes.len());
        let slice = &self.bytes[self.offset..end];
        self.offset = end;
        slice
    }

    fn u8(&mut self) -> Result<u8, MidiFileError> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> Result<u32, MidiFileError> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn vlq(&mut self) -> Result<u32, MidiFileError> {
        let mut value = 0u32;
        for _ in 0..4 {
            let byte = self.u8()?;
            value = (value << 7) | u32::from(byte & 0x7f);
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(MidiFileError::Truncated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vlq(mut value: u32) -> Vec<u8> {
        let mut bytes = vec![(value & 0x7f) as u8];
        value >>= 7;
        while value > 0 {
            bytes.insert(0, ((value & 0x7f) as u8) | 0x80);
            value >>= 7;
        }
        bytes
    }

    fn chunk(id: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut bytes = id.to_vec();
        bytes.extend_from_slice(&(body.len() as u32).to_be_bytes());
        bytes.extend_from_slice(body);
        bytes
    }

    fn smf(format: u16, ppq: u16, tracks: &[Vec<u8>]) -> Vec<u8> {
        let mut header = Vec::new();
        header.extend_from_slice(&format.to_be_bytes());
        header.extend_from_slice(&(tracks.len() as u16).to_be_bytes());
        header.extend_from_slice(&ppq.to_be_bytes());
        let mut bytes = chunk(b"MThd", &header);
        for track in tracks {
            bytes.extend(chunk(b"MTrk", track));
        }
        bytes
    }

    fn event(delta: u32, data: &[u8]) -> Vec<u8> {
        let mut bytes = vlq(delta);
        bytes.extend_from_slice(data);
        bytes
    }

    fn end_of_track() -> Vec<u8> {
        event(0, &[0xff, 0x2f, 0x00])
    }

    #[test]
    fn format1_reads_conductor_tempo_meter_and_named_parts() {
        let mut conductor = event(0, &[0xff, 0x51, 0x03, 0x07, 0xa1, 0x20]); // 120 BPM
        conductor.extend(event(0, &[0xff, 0x58, 0x04, 0x03, 0x02, 0x18, 0x08])); // 3/4
        conductor.extend(event(960, &[0xff, 0x51, 0x03, 0x09, 0x27, 0xc0])); // 100 BPM
        conductor.extend(end_of_track());

        let mut piano = event(0, &[0xff, 0x03, 0x05]);
        piano.extend_from_slice(b"Piano");
        piano.extend(event(0, &[0x90, 60, 100]));
        // Running status with velocity 0 is a note-off.
        piano.extend(event(480, &[60, 0]));
        piano.extend(event(0, &[0xb0, 64, 127]));
        piano.extend(event(0, &[0xe0, 0x00, 0x40]));
        piano.extend(end_of_track());

        let mut drums = event(0, &[0x99, 36, 90]);
        drums.extend(event(240, &[0x89, 36, 0]));
        drums.extend(end_of_track());

        let file = MidiFile::parse(&smf(1, 480, &[conductor, piano, drums])).unwrap();
        assert_eq!(file.ticks_per_quarter, 480);
        assert_eq!(file.tempo_changes.len(), 2);
        assert!((file.tempo_changes[0].bpm - 120.0).abs() < 1e-9);
        assert_eq!(file.tempo_changes[1].tick, 960);
        assert!((file.tempo_changes[1].bpm - 100.0).abs() < 1e-9);
        assert_eq!(
            file.meter_changes,
            vec![MidiFileMeter {
                tick: 0,
                numerator: 3,
                denominator: 4
            }]
        );

        let parts = file.parts();
        assert_eq!(parts.len(), 2, "the conductor track has no notes");
        assert_eq!(parts[0].name.as_deref(), Some("Piano"));
        assert_eq!(
            parts[0].notes,
            vec![MidiFileNote {
                tick: 0,
                len: 480,
                key: 60,
                velocity: 100,
                channel: 0
            }]
        );
        assert_eq!(parts[0].events.len(), 2);
        assert_eq!(
            parts[0].events[1].kind,
            MidiEventKind::PitchBend { value: 8192 }
        );
        assert!(!parts[0].is_percussion());
        assert!(parts[1].is_percussion());
        assert_eq!(parts[1].channel, Some(9));
    }

    #[test]
    fn format0_splits_by_channel() {
        let mut track = event(0, &[0x90, 60, 100]);
        track.extend(event(0, &[0x91, 48, 80]));
        track.extend(event(0, &[0xc1, 33]));
        track.extend(event(480, &[0x80, 60, 0]));
        track.extend(event(0, &[0x81, 48, 0]));
        track.extend(end_of_track());
        let file = MidiFile::parse(&smf(0, 96, &[track])).unwrap();
        let parts = file.parts();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].channel, Some(0));
        assert_eq!(parts[0].notes[0].key, 60);
        assert!(parts[0].events.is_empty());
        assert_eq!(parts[1].channel, Some(1));
        assert_eq!(parts[1].notes[0].key, 48);
        assert_eq!(
            parts[1].events[0].kind,
            MidiEventKind::ProgramChange { program: 33 }
        );
    }

    #[test]
    fn overlapping_repeats_pair_first_in_first_out_and_hanging_notes_end_at_track_end() {
        let mut track = event(0, &[0x90, 60, 100]);
        track.extend(event(100, &[0x90, 60, 50]));
        track.extend(event(100, &[0x80, 60, 0]));
        track.extend(event(100, &[0x90, 62, 70]));
        track.extend(event(300, &[0xff, 0x2f, 0x00]));
        let file = MidiFile::parse(&smf(1, 480, &[track])).unwrap();
        let notes = &file.tracks[0].notes;
        assert_eq!(notes.len(), 3);
        assert_eq!(
            (notes[0].tick, notes[0].len, notes[0].velocity),
            (0, 200, 100)
        );
        // The second C has no note-off and ends with the track.
        assert_eq!(
            (notes[1].tick, notes[1].len, notes[1].velocity),
            (100, 500, 50)
        );
        assert_eq!((notes[2].tick, notes[2].len, notes[2].key), (300, 300, 62));
        assert_eq!(file.end_tick, 600);
    }

    #[test]
    fn sysex_and_unknown_chunks_are_skipped() {
        let mut track = event(0, &[0xf0, 0x03, 0x7e, 0x09, 0xf7]);
        track.extend(event(0, &[0xff, 0x7f, 0x02, 0x00, 0x00]));
        track.extend(event(0, &[0x90, 64, 1]));
        track.extend(event(10, &[0x80, 64, 0]));
        track.extend(end_of_track());
        let mut bytes = smf(1, 480, &[]);
        // Declare one track, then put a vendor chunk before it.
        bytes[10..12].copy_from_slice(&1u16.to_be_bytes());
        bytes.extend(chunk(b"XFIH", &[1, 2, 3]));
        bytes.extend(chunk(b"MTrk", &track));
        let file = MidiFile::parse(&bytes).unwrap();
        assert_eq!(file.tracks[0].notes.len(), 1);
    }

    #[test]
    fn rmid_wrapper_is_unwrapped() {
        let mut track = event(0, &[0x90, 64, 1]);
        track.extend(event(10, &[0x80, 64, 0]));
        track.extend(end_of_track());
        let inner = smf(0, 480, &[track]);
        let mut riff = b"RIFF".to_vec();
        riff.extend_from_slice(&((inner.len() + 12) as u32).to_le_bytes());
        riff.extend_from_slice(b"RMIDdata");
        riff.extend_from_slice(&(inner.len() as u32).to_le_bytes());
        riff.extend_from_slice(&inner);
        assert_eq!(MidiFile::parse(&riff).unwrap().tracks.len(), 1);
    }

    #[test]
    fn rejects_non_midi_smpte_and_truncation() {
        assert!(matches!(
            MidiFile::parse(b"RIFF0000WAVE"),
            Err(MidiFileError::NotMidi)
        ));
        assert!(matches!(
            MidiFile::parse(&smf(1, 0xe728, &[end_of_track()])),
            Err(MidiFileError::SmpteDivision)
        ));
        let mut truncated = smf(1, 480, &[event(0, &[0x90, 60, 100])]);
        truncated.truncate(truncated.len() - 1);
        assert!(MidiFile::parse(&truncated).is_err());
    }
}
