//! Gapless trimming for AAC in MP4 containers.
//!
//! AAC encoders prepend priming frames (1024 for FFmpeg, 2112 for Apple) and pad
//! the last packet. The container records the playable range in the audio
//! track's edit list (`moov/trak/edts/elst`): `media_time` is the first audible
//! frame in the track's media timescale and `segment_duration` is the audible
//! length in the movie timescale. Symphonia 0.6 parses the atom but does not
//! report it as codec delay, so an imported stem would start late by the
//! priming length and drift against MIDI parts and other media.

/// Audible frame range of the first sound track, in decoded sample frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EditRange {
    /// Frames to drop from the start of the decoded stream.
    pub skip: u64,
    /// Audible frame count after `skip`, when the edit states one.
    pub frames: Option<u64>,
}

/// Reads the edit list of the first `soun` track, scaled to `sample_rate` frames.
///
/// Returns `None` for files without a single usable edit, so callers keep the
/// decoder output unchanged rather than guessing.
pub(crate) fn audio_edit_range(bytes: &[u8], sample_rate: u32) -> Option<EditRange> {
    let moov = find_child(bytes, b"moov")?;
    let movie_timescale = mvhd_timescale(find_child(moov, b"mvhd")?)?;
    for trak in children(moov)
        .filter(|(kind, _)| kind == b"trak")
        .map(|(_, body)| body)
    {
        let mdia = find_child(trak, b"mdia")?;
        let handler = find_child(mdia, b"hdlr")?;
        if handler.get(8..12) != Some(b"soun") {
            continue;
        }
        let media_timescale = mdhd_timescale(find_child(mdia, b"mdhd")?)?;
        let elst = find_child(find_child(trak, b"edts")?, b"elst")?;
        let (segment_duration, media_time) = single_edit(elst)?;
        if media_time < 0 || media_timescale == 0 || movie_timescale == 0 {
            return None;
        }
        let rate = u128::from(sample_rate);
        let skip = (media_time as u128 * rate / u128::from(media_timescale)) as u64;
        let frames = (segment_duration > 0)
            .then(|| (u128::from(segment_duration) * rate / u128::from(movie_timescale)) as u64);
        return Some(EditRange { skip, frames });
    }
    None
}

fn children(mut bytes: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        if bytes.len() < 8 {
            return None;
        }
        let size32 = u32::from_be_bytes(bytes[0..4].try_into().ok()?) as u64;
        let kind: [u8; 4] = bytes[4..8].try_into().ok()?;
        let (header, size) = match size32 {
            1 => (16, u64::from_be_bytes(bytes.get(8..16)?.try_into().ok()?)),
            0 => (8, bytes.len() as u64),
            n => (8, n),
        };
        let size = usize::try_from(size).ok()?;
        if size < header || size > bytes.len() {
            return None;
        }
        let body = &bytes[header..size];
        bytes = &bytes[size..];
        Some((kind, body))
    })
}

fn find_child<'a>(bytes: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    children(bytes)
        .find(|(k, _)| k == kind)
        .map(|(_, body)| body)
}

fn mvhd_timescale(body: &[u8]) -> Option<u32> {
    // version(1) flags(3), then creation/modification times (4 or 8 bytes each).
    let offset = if *body.first()? == 1 { 20 } else { 12 };
    Some(u32::from_be_bytes(
        body.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn mdhd_timescale(body: &[u8]) -> Option<u32> {
    mvhd_timescale(body)
}

fn single_edit(body: &[u8]) -> Option<(u64, i64)> {
    let version = *body.first()?;
    let count = u32::from_be_bytes(body.get(4..8)?.try_into().ok()?);
    if count != 1 {
        return None;
    }
    if version == 1 {
        let duration = u64::from_be_bytes(body.get(8..16)?.try_into().ok()?);
        let media_time = i64::from_be_bytes(body.get(16..24)?.try_into().ok()?);
        Some((duration, media_time))
    } else {
        let duration = u64::from(u32::from_be_bytes(body.get(8..12)?.try_into().ok()?));
        let media_time = i64::from(i32::from_be_bytes(body.get(12..16)?.try_into().ok()?));
        Some((duration, media_time))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atom(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    fn header_v0(timescale: u32) -> Vec<u8> {
        let mut body = vec![0; 12];
        body.extend_from_slice(&timescale.to_be_bytes());
        body.extend_from_slice(&[0; 8]);
        body
    }

    fn movie(handler: &[u8; 4], edits: &[(u32, i32)]) -> Vec<u8> {
        let mut elst = vec![0, 0, 0, 0];
        elst.extend_from_slice(&(edits.len() as u32).to_be_bytes());
        for (duration, media_time) in edits {
            elst.extend_from_slice(&duration.to_be_bytes());
            elst.extend_from_slice(&media_time.to_be_bytes());
            elst.extend_from_slice(&0x0001_0000_u32.to_be_bytes());
        }
        let mut hdlr = vec![0; 8];
        hdlr.extend_from_slice(handler);
        hdlr.extend_from_slice(&[0; 12]);
        let mdia = [atom(b"mdhd", &header_v0(48_000)), atom(b"hdlr", &hdlr)].concat();
        let trak = [atom(b"edts", &atom(b"elst", &elst)), atom(b"mdia", &mdia)].concat();
        let moov = [atom(b"mvhd", &header_v0(1000)), atom(b"trak", &trak)].concat();
        [atom(b"ftyp", b"M4A \0\0\0\0"), atom(b"moov", &moov)].concat()
    }

    #[test]
    fn reads_priming_and_audible_length_of_the_sound_track() {
        let bytes = movie(b"soun", &[(2_000, 1_024)]);
        assert_eq!(
            audio_edit_range(&bytes, 48_000),
            Some(EditRange {
                skip: 1_024,
                frames: Some(96_000)
            })
        );
        // Scaled when the decoded rate differs from the media timescale.
        assert_eq!(
            audio_edit_range(&bytes, 24_000),
            Some(EditRange {
                skip: 512,
                frames: Some(48_000)
            })
        );
    }

    #[test]
    fn ignores_files_without_one_usable_audio_edit() {
        assert_eq!(
            audio_edit_range(&movie(b"vide", &[(2_000, 1_024)]), 48_000),
            None
        );
        assert_eq!(
            audio_edit_range(&movie(b"soun", &[(1, 0), (2, 1_024)]), 48_000),
            None
        );
        assert_eq!(
            audio_edit_range(&movie(b"soun", &[(2_000, -1)]), 48_000),
            None
        );
        assert_eq!(audio_edit_range(b"RIFF\0\0\0\0WAVE", 48_000), None);
        assert_eq!(audio_edit_range(&[0, 0, 0, 200, b'm', b'o'], 48_000), None);
    }
}
