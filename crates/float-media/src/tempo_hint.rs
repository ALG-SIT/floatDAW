//! Tempo information an audio file declares about itself.
//!
//! Loop libraries record tempo in a few places: the ACID chunk of WAV files, the Apple Loops
//! `basc` chunk of AIFF files, BPM tags (ID3 `TBPM`, MP4 `tmpo`, Vorbis `BPM`), and, most
//! loosely, the file name ("drums_120bpm.wav"). The importer offers the hint to the user; it
//! never changes the project tempo on its own.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use symphonia::core::formats::FormatOptions;
use symphonia::core::formats::probe::Hint;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, MetadataRevision, StandardTag};

/// Plausible tempo range for declared metadata.
const DECLARED_BPM_RANGE: std::ops::RangeInclusive<f64> = 20.0..=400.0;
/// Narrower range for file names, where a stray number is more likely than a tempo.
const FILE_NAME_BPM_RANGE: std::ops::RangeInclusive<f64> = 40.0..=300.0;
/// Chunk scans stop after this many chunks so a corrupt file cannot spin.
const MAX_CHUNKS: usize = 512;

/// Where a tempo hint was read from, strongest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TempoHintSource {
    /// WAV `acid` chunk.
    AcidChunk,
    /// AIFF Apple Loops `basc` chunk, with the tempo derived from its beat count.
    AppleLoop,
    /// A BPM metadata tag.
    Tag,
    /// A number next to "bpm" in the file name.
    FileName,
}

/// Tempo (and meter, when declared) an audio file carries.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AudioTempoHint {
    /// Tempo in quarter notes per minute.
    pub bpm: f64,
    /// Declared meter as `(numerator, denominator)`.
    pub time_signature: Option<(u8, u8)>,
    /// Declared loop length in beats.
    pub beats: Option<u32>,
    /// Where the hint came from.
    pub source: TempoHintSource,
}

/// Reads the strongest tempo hint the file declares, or `None` when it declares none.
///
/// Failures to open or parse are treated as "no hint": the hint is advisory, and the import
/// itself reports real decode errors.
pub fn read_audio_tempo_hint(path: &Path) -> Option<AudioTempoHint> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let chunk_hint = match extension.as_str() {
        "wav" | "wave" => File::open(path)
            .ok()
            .and_then(|mut file| read_acid(&mut file)),
        "aif" | "aiff" | "aifc" => File::open(path)
            .ok()
            .and_then(|mut file| read_apple_loop(&mut file)),
        _ => None,
    };
    chunk_hint
        .or_else(|| read_tag_bpm(path, &extension))
        .or_else(|| {
            let stem = path.file_stem()?.to_str()?;
            Some(AudioTempoHint {
                bpm: bpm_from_file_name(stem)?,
                time_signature: None,
                beats: None,
                source: TempoHintSource::FileName,
            })
        })
}

fn read_acid(file: &mut File) -> Option<AudioTempoHint> {
    let mut header = [0u8; 12];
    file.read_exact(&mut header).ok()?;
    if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
        return None;
    }
    let body = find_chunk(file, b"acid", Endian::Little)?;
    if body.len() < 24 {
        return None;
    }
    let flags = u32::from_le_bytes(body[0..4].try_into().ok()?);
    // Bit 0 marks a one-shot, whose tempo field is meaningless.
    if flags & 0x01 != 0 {
        return None;
    }
    let beats = u32::from_le_bytes(body[12..16].try_into().ok()?);
    let denominator = u16::from_le_bytes(body[16..18].try_into().ok()?);
    let numerator = u16::from_le_bytes(body[18..20].try_into().ok()?);
    let bpm = f64::from(f32::from_le_bytes(body[20..24].try_into().ok()?));
    if !bpm.is_finite() || !DECLARED_BPM_RANGE.contains(&bpm) {
        return None;
    }
    Some(AudioTempoHint {
        bpm: round_bpm(bpm),
        time_signature: meter(numerator, denominator),
        beats: (beats > 0).then_some(beats),
        source: TempoHintSource::AcidChunk,
    })
}

fn read_apple_loop(file: &mut File) -> Option<AudioTempoHint> {
    let mut header = [0u8; 12];
    file.read_exact(&mut header).ok()?;
    if &header[0..4] != b"FORM" || !matches!(&header[8..12], b"AIFF" | b"AIFC") {
        return None;
    }
    let comm = find_chunk(file, b"COMM", Endian::Big)?;
    file.seek(SeekFrom::Start(12)).ok()?;
    let basc = find_chunk(file, b"basc", Endian::Big)?;
    if comm.len() < 18 || basc.len() < 16 {
        return None;
    }
    let frames = u32::from_be_bytes(comm[2..6].try_into().ok()?);
    let sample_rate = extended_to_f64(comm[8..18].try_into().ok()?);
    let beats = u32::from_be_bytes(basc[4..8].try_into().ok()?);
    let numerator = u16::from_be_bytes(basc[12..14].try_into().ok()?);
    let denominator = u16::from_be_bytes(basc[14..16].try_into().ok()?);
    if frames == 0 || beats == 0 || !sample_rate.is_finite() || sample_rate <= 0.0 {
        return None;
    }
    let seconds = f64::from(frames) / sample_rate;
    let bpm = f64::from(beats) * 60.0 / seconds;
    if !DECLARED_BPM_RANGE.contains(&bpm) {
        return None;
    }
    Some(AudioTempoHint {
        bpm: round_bpm(bpm),
        time_signature: meter(numerator, denominator),
        beats: Some(beats),
        source: TempoHintSource::AppleLoop,
    })
}

#[derive(Clone, Copy)]
enum Endian {
    Little,
    Big,
}

/// Scans RIFF/IFF chunks after the 12-byte container header for `id` and returns its body.
fn find_chunk(file: &mut File, id: &[u8; 4], endian: Endian) -> Option<Vec<u8>> {
    let file_len = file.metadata().ok()?.len();
    let mut offset = 12u64;
    for _ in 0..MAX_CHUNKS {
        if offset + 8 > file_len {
            return None;
        }
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut chunk_header = [0u8; 8];
        file.read_exact(&mut chunk_header).ok()?;
        let size_bytes: [u8; 4] = chunk_header[4..8].try_into().ok()?;
        let size = u64::from(match endian {
            Endian::Little => u32::from_le_bytes(size_bytes),
            Endian::Big => u32::from_be_bytes(size_bytes),
        });
        if &chunk_header[0..4] == id {
            // Metadata chunks are small; refuse to buffer anything that claims otherwise.
            if size > 64 * 1024 {
                return None;
            }
            let mut body = vec![0u8; size as usize];
            file.read_exact(&mut body).ok()?;
            return Some(body);
        }
        offset = offset.checked_add(8 + size + (size & 1))?;
    }
    None
}

/// Decodes the 80-bit IEEE 754 extended value AIFF uses for its sample rate.
fn extended_to_f64(bytes: [u8; 10]) -> f64 {
    let sign = if bytes[0] & 0x80 != 0 { -1.0 } else { 1.0 };
    let exponent = (i32::from(bytes[0] & 0x7f) << 8) | i32::from(bytes[1]);
    let mantissa = u64::from_be_bytes(bytes[2..10].try_into().unwrap_or([0; 8]));
    if exponent == 0 && mantissa == 0 {
        return 0.0;
    }
    sign * (mantissa as f64) * 2f64.powi(exponent - 16383 - 63)
}

fn meter(numerator: u16, denominator: u16) -> Option<(u8, u8)> {
    let numerator = u8::try_from(numerator).ok()?;
    let denominator = u8::try_from(denominator).ok()?;
    (numerator > 0 && denominator.is_power_of_two() && denominator <= 64)
        .then_some((numerator, denominator))
}

/// ACID tempos are single-precision floats; 120 BPM must not read as 119.99999.
fn round_bpm(bpm: f64) -> f64 {
    (bpm * 1000.0).round() / 1000.0
}

fn read_tag_bpm(path: &Path, extension: &str) -> Option<AudioTempoHint> {
    let file = File::open(path).ok()?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(extension);
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .ok()?;
    let mut metadata = format.metadata();
    let mut revisions: Vec<MetadataRevision> = Vec::new();
    while let Some(revision) = metadata.pop() {
        revisions.push(revision);
    }
    if let Some(revision) = metadata.current() {
        revisions.push(revision.clone());
    }
    revisions
        .iter()
        .flat_map(|revision| {
            revision.media.tags.iter().chain(
                revision
                    .per_track
                    .iter()
                    .flat_map(|track| track.metadata.tags.iter()),
            )
        })
        .find_map(|tag| match tag.std {
            Some(StandardTag::Bpm(bpm)) => {
                let bpm = bpm as f64;
                DECLARED_BPM_RANGE.contains(&bpm).then_some(AudioTempoHint {
                    bpm,
                    time_signature: None,
                    beats: None,
                    source: TempoHintSource::Tag,
                })
            }
            _ => None,
        })
}

/// Finds a tempo written next to "bpm" in a file name: "120bpm", "120 BPM", "bpm_98.5".
pub fn bpm_from_file_name(stem: &str) -> Option<f64> {
    let lower = stem.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut search = 0;
    while let Some(found) = lower[search..].find("bpm") {
        let at = search + found;
        let end = at + 3;
        // Reject "bpm" inside a longer word such as "abpmx".
        let letter_before = at > 0 && bytes[at - 1].is_ascii_alphabetic();
        let letter_after = end < bytes.len() && bytes[end].is_ascii_alphabetic();
        if !letter_after
            && let Some(bpm) =
                number_before(bytes, at).filter(|bpm| FILE_NAME_BPM_RANGE.contains(bpm))
        {
            return Some(bpm);
        }
        if !letter_before
            && let Some(bpm) =
                number_after(bytes, end).filter(|bpm| FILE_NAME_BPM_RANGE.contains(bpm))
        {
            return Some(bpm);
        }
        search = end;
    }
    None
}

fn is_separator(byte: u8) -> bool {
    matches!(byte, b' ' | b'_' | b'-')
}

fn number_before(bytes: &[u8], at: usize) -> Option<f64> {
    let mut end = at;
    if end > 0 && is_separator(bytes[end - 1]) {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && (bytes[start - 1].is_ascii_digit() || bytes[start - 1] == b'.') {
        start -= 1;
    }
    // A digit run glued to a preceding letter ("v2bpm") or digit group is not a tempo.
    if start > 0 && bytes[start - 1].is_ascii_alphanumeric() {
        return None;
    }
    parse_number(&bytes[start..end])
}

fn number_after(bytes: &[u8], end: usize) -> Option<f64> {
    let mut start = end;
    if start < bytes.len() && is_separator(bytes[start]) {
        start += 1;
    }
    let mut stop = start;
    while stop < bytes.len() && (bytes[stop].is_ascii_digit() || bytes[stop] == b'.') {
        stop += 1;
    }
    if stop < bytes.len() && bytes[stop].is_ascii_alphanumeric() {
        return None;
    }
    parse_number(&bytes[start..stop])
}

fn parse_number(digits: &[u8]) -> Option<f64> {
    let text = std::str::from_utf8(digits).ok()?.trim_matches('.');
    if text.is_empty() || !text.as_bytes()[0].is_ascii_digit() {
        return None;
    }
    text.parse::<f64>().ok().filter(|value| value.is_finite())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_wav_with_acid(dir: &Path, name: &str, flags: u32, bpm: f32) -> std::path::PathBuf {
        let path = dir.join(name);
        let mut acid = Vec::new();
        acid.extend_from_slice(&flags.to_le_bytes());
        acid.extend_from_slice(&60u16.to_le_bytes());
        acid.extend_from_slice(&0u16.to_le_bytes());
        acid.extend_from_slice(&0f32.to_le_bytes());
        acid.extend_from_slice(&8u32.to_le_bytes()); // beats
        acid.extend_from_slice(&4u16.to_le_bytes()); // denominator
        acid.extend_from_slice(&3u16.to_le_bytes()); // numerator
        acid.extend_from_slice(&bpm.to_le_bytes());

        let mut fmt = Vec::new();
        fmt.extend_from_slice(&1u16.to_le_bytes());
        fmt.extend_from_slice(&1u16.to_le_bytes());
        fmt.extend_from_slice(&48_000u32.to_le_bytes());
        fmt.extend_from_slice(&96_000u32.to_le_bytes());
        fmt.extend_from_slice(&2u16.to_le_bytes());
        fmt.extend_from_slice(&16u16.to_le_bytes());

        let mut body = b"WAVE".to_vec();
        for (id, chunk) in [(b"fmt ", fmt), (b"acid", acid), (b"data", vec![0u8; 4])] {
            body.extend_from_slice(id);
            body.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
            body.extend_from_slice(&chunk);
        }
        let mut bytes = b"RIFF".to_vec();
        bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&body);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn acid_chunk_tempo_and_meter_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_wav_with_acid(dir.path(), "loop.wav", 0, 128.0);
        let hint = read_audio_tempo_hint(&path).unwrap();
        assert_eq!(hint.source, TempoHintSource::AcidChunk);
        assert_eq!(hint.bpm, 128.0);
        assert_eq!(hint.time_signature, Some((3, 4)));
        assert_eq!(hint.beats, Some(8));
    }

    #[test]
    fn one_shot_acid_falls_back_to_the_file_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_wav_with_acid(dir.path(), "hit_90bpm.wav", 1, 128.0);
        let hint = read_audio_tempo_hint(&path).unwrap();
        assert_eq!(hint.source, TempoHintSource::FileName);
        assert_eq!(hint.bpm, 90.0);
    }

    #[test]
    fn apple_loop_tempo_is_derived_from_beats_and_length() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("loop.aif");
        // 44.1 kHz as an 80-bit extended float.
        let rate = [0x40, 0x0e, 0xac, 0x44, 0, 0, 0, 0, 0, 0];
        let mut comm = Vec::new();
        comm.extend_from_slice(&2i16.to_be_bytes());
        comm.extend_from_slice(&88_200u32.to_be_bytes()); // 2 s
        comm.extend_from_slice(&16i16.to_be_bytes());
        comm.extend_from_slice(&rate);
        let mut basc = Vec::new();
        basc.extend_from_slice(&1u32.to_be_bytes());
        basc.extend_from_slice(&4u32.to_be_bytes()); // 4 beats in 2 s = 120 BPM
        basc.extend_from_slice(&60u16.to_be_bytes());
        basc.extend_from_slice(&1u16.to_be_bytes());
        basc.extend_from_slice(&4u16.to_be_bytes());
        basc.extend_from_slice(&4u16.to_be_bytes());
        basc.extend_from_slice(&[0u8; 68]);
        let mut body = b"AIFF".to_vec();
        for (id, chunk) in [(b"COMM", comm), (b"basc", basc)] {
            body.extend_from_slice(id);
            body.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
            body.extend_from_slice(&chunk);
        }
        let mut bytes = b"FORM".to_vec();
        bytes.extend_from_slice(&(body.len() as u32).to_be_bytes());
        bytes.extend_from_slice(&body);
        std::fs::write(&path, bytes).unwrap();

        let hint = read_audio_tempo_hint(&path).unwrap();
        assert_eq!(hint.source, TempoHintSource::AppleLoop);
        assert_eq!(hint.bpm, 120.0);
        assert_eq!(hint.time_signature, Some((4, 4)));
    }

    #[test]
    fn file_name_patterns() {
        assert_eq!(bpm_from_file_name("Drums_120bpm"), Some(120.0));
        assert_eq!(bpm_from_file_name("Bass Loop 98 BPM Am"), Some(98.0));
        assert_eq!(bpm_from_file_name("pad-bpm_87.5"), Some(87.5));
        assert_eq!(bpm_from_file_name("BPM140_kit"), Some(140.0));
        assert_eq!(bpm_from_file_name("take 3"), None);
        assert_eq!(
            bpm_from_file_name("sub_808_bpm"),
            None,
            "808 is outside the tempo range"
        );
        assert_eq!(bpm_from_file_name("v2bpm"), None);
        assert_eq!(bpm_from_file_name("120_vocals"), None);
    }

    #[test]
    fn missing_or_plain_files_have_no_hint() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_audio_tempo_hint(&dir.path().join("absent.wav")), None);
        let path = dir.path().join("plain.wav");
        std::fs::write(&path, b"RIFF\x04\x00\x00\x00WAVE").unwrap();
        assert_eq!(read_audio_tempo_hint(&path), None);
    }
}
