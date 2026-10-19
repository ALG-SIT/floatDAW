//! Streaming MP4 (`.m4a`) writer for a single ALAC audio track.
//!
//! Packets go straight into `mdat` as they are encoded; the sample tables and
//! the codec cookie are only known at the end, so `moov` follows `mdat`. ALAC
//! has no encoder delay, so the track needs no edit list: every decoded frame
//! is audible.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};

/// `ftyp` box: major brand `M4A `, compatible with `M4A `, `mp42`, and `isom`.
const FTYP: &[u8] = &[
    0, 0, 0, 28, b'f', b't', b'y', b'p', b'M', b'4', b'A', b' ', 0, 0, 0, 0, b'M', b'4', b'A',
    b' ', b'm', b'p', b'4', b'2', b'i', b's', b'o', b'm',
];

/// Writes one ALAC track into an MP4 container.
pub(crate) struct M4aWriter {
    file: BufWriter<File>,
    mdat_start: u64,
    position: u64,
    sample_rate: u32,
    channels: u16,
    bit_depth: u16,
    packet_sizes: Vec<u32>,
    packet_offsets: Vec<u64>,
    packet_frames: Vec<u32>,
}

impl M4aWriter {
    /// Writes `ftyp` and an `mdat` header whose size is filled in by [`Self::finish`].
    pub(crate) fn create(
        file: File,
        sample_rate: u32,
        channels: u16,
        bit_depth: u16,
    ) -> std::io::Result<Self> {
        let mut file = BufWriter::new(file);
        file.write_all(FTYP)?;
        let mdat_start = FTYP.len() as u64;
        // 64-bit box: size 1 means the real size follows the type.
        file.write_all(&1u32.to_be_bytes())?;
        file.write_all(b"mdat")?;
        file.write_all(&0u64.to_be_bytes())?;
        Ok(Self {
            file,
            mdat_start,
            position: mdat_start + 16,
            sample_rate,
            channels,
            bit_depth,
            packet_sizes: Vec::new(),
            packet_offsets: Vec::new(),
            packet_frames: Vec::new(),
        })
    }

    /// Appends one encoded packet holding `frames` sample frames.
    pub(crate) fn write_packet(&mut self, packet: &[u8], frames: u32) -> std::io::Result<()> {
        let size = u32::try_from(packet.len())
            .map_err(|_| std::io::Error::other("ALAC packet exceeds 4 GiB"))?;
        self.file.write_all(packet)?;
        self.packet_offsets.push(self.position);
        self.packet_sizes.push(size);
        self.packet_frames.push(frames);
        self.position += u64::from(size);
        Ok(())
    }

    /// Completes `mdat`, appends `moov`, and flushes the file.
    pub(crate) fn finish(mut self, cookie: &[u8]) -> std::io::Result<()> {
        let moov = self.moov(cookie);
        self.file.write_all(&moov)?;
        let mdat_size = self.position - self.mdat_start;
        self.file.seek(SeekFrom::Start(self.mdat_start + 8))?;
        self.file.write_all(&mdat_size.to_be_bytes())?;
        let file = self.file.into_inner().map_err(|error| error.into_error())?;
        file.sync_all()
    }

    fn duration(&self) -> u64 {
        self.packet_frames
            .iter()
            .map(|frames| u64::from(*frames))
            .sum()
    }

    fn moov(&self, cookie: &[u8]) -> Vec<u8> {
        let duration = self.duration();
        let mut moov = Vec::new();
        mp4_box(&mut moov, b"moov", |moov| {
            full_box(moov, b"mvhd", version_for(duration), 0, |mvhd| {
                time_fields(mvhd, duration, self.sample_rate);
                mvhd.extend_from_slice(&0x0001_0000u32.to_be_bytes()); // rate 1.0
                mvhd.extend_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
                mvhd.extend_from_slice(&[0; 10]);
                identity_matrix(mvhd);
                mvhd.extend_from_slice(&[0; 24]);
                mvhd.extend_from_slice(&2u32.to_be_bytes()); // next track id
            });
            mp4_box(moov, b"trak", |trak| {
                // Flags: track enabled, in movie, in preview.
                full_box(trak, b"tkhd", version_for(duration), 7, |tkhd| {
                    if version_for(duration) == 1 {
                        tkhd.extend_from_slice(&[0; 16]);
                        tkhd.extend_from_slice(&1u32.to_be_bytes());
                        tkhd.extend_from_slice(&[0; 4]);
                        tkhd.extend_from_slice(&duration.to_be_bytes());
                    } else {
                        tkhd.extend_from_slice(&[0; 8]);
                        tkhd.extend_from_slice(&1u32.to_be_bytes());
                        tkhd.extend_from_slice(&[0; 4]);
                        tkhd.extend_from_slice(&(duration as u32).to_be_bytes());
                    }
                    tkhd.extend_from_slice(&[0; 8]);
                    tkhd.extend_from_slice(&[0; 4]); // layer, alternate group
                    tkhd.extend_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
                    tkhd.extend_from_slice(&[0; 2]);
                    identity_matrix(tkhd);
                    tkhd.extend_from_slice(&[0; 8]); // width, height
                });
                mp4_box(trak, b"mdia", |mdia| {
                    full_box(mdia, b"mdhd", version_for(duration), 0, |mdhd| {
                        time_fields(mdhd, duration, self.sample_rate);
                        mdhd.extend_from_slice(&0x55c4u16.to_be_bytes()); // "und"
                        mdhd.extend_from_slice(&[0; 2]);
                    });
                    full_box(mdia, b"hdlr", 0, 0, |hdlr| {
                        hdlr.extend_from_slice(&[0; 4]);
                        hdlr.extend_from_slice(b"soun");
                        hdlr.extend_from_slice(&[0; 12]);
                        hdlr.extend_from_slice(b"SoundHandler\0");
                    });
                    mp4_box(mdia, b"minf", |minf| {
                        full_box(minf, b"smhd", 0, 0, |smhd| smhd.extend_from_slice(&[0; 4]));
                        mp4_box(minf, b"dinf", |dinf| {
                            full_box(dinf, b"dref", 0, 0, |dref| {
                                dref.extend_from_slice(&1u32.to_be_bytes());
                                // Flag 1: media data is in this file.
                                full_box(dref, b"url ", 0, 1, |_| {});
                            });
                        });
                        mp4_box(minf, b"stbl", |stbl| self.sample_tables(stbl, cookie));
                    });
                });
            });
        });
        moov
    }

    fn sample_tables(&self, stbl: &mut Vec<u8>, cookie: &[u8]) {
        full_box(stbl, b"stsd", 0, 0, |stsd| {
            stsd.extend_from_slice(&1u32.to_be_bytes());
            mp4_box(stsd, b"alac", |entry| {
                entry.extend_from_slice(&[0; 6]);
                entry.extend_from_slice(&1u16.to_be_bytes()); // data reference index
                entry.extend_from_slice(&[0; 8]);
                entry.extend_from_slice(&self.channels.to_be_bytes());
                entry.extend_from_slice(&self.bit_depth.to_be_bytes());
                entry.extend_from_slice(&[0; 4]);
                // 16.16 fixed point; rates above 65535 Hz are carried by the cookie.
                let rate = if self.sample_rate <= u32::from(u16::MAX) {
                    self.sample_rate << 16
                } else {
                    0
                };
                entry.extend_from_slice(&rate.to_be_bytes());
                full_box(entry, b"alac", 0, 0, |config| {
                    config.extend_from_slice(cookie)
                });
            });
        });
        full_box(stbl, b"stts", 0, 0, |stts| {
            let mut runs: Vec<(u32, u32)> = Vec::new();
            for frames in &self.packet_frames {
                match runs.last_mut() {
                    Some((count, delta)) if delta == frames => *count += 1,
                    _ => runs.push((1, *frames)),
                }
            }
            stts.extend_from_slice(&(runs.len() as u32).to_be_bytes());
            for (count, delta) in runs {
                stts.extend_from_slice(&count.to_be_bytes());
                stts.extend_from_slice(&delta.to_be_bytes());
            }
        });
        // One packet per chunk keeps the chunk table a plain list of offsets.
        full_box(stbl, b"stsc", 0, 0, |stsc| {
            if self.packet_sizes.is_empty() {
                stsc.extend_from_slice(&0u32.to_be_bytes());
            } else {
                stsc.extend_from_slice(&1u32.to_be_bytes());
                for value in [1u32, 1, 1] {
                    stsc.extend_from_slice(&value.to_be_bytes());
                }
            }
        });
        full_box(stbl, b"stsz", 0, 0, |stsz| {
            stsz.extend_from_slice(&0u32.to_be_bytes());
            stsz.extend_from_slice(&(self.packet_sizes.len() as u32).to_be_bytes());
            for size in &self.packet_sizes {
                stsz.extend_from_slice(&size.to_be_bytes());
            }
        });
        let count = (self.packet_offsets.len() as u32).to_be_bytes();
        if self.position > u64::from(u32::MAX) {
            full_box(stbl, b"co64", 0, 0, |co64| {
                co64.extend_from_slice(&count);
                for offset in &self.packet_offsets {
                    co64.extend_from_slice(&offset.to_be_bytes());
                }
            });
        } else {
            full_box(stbl, b"stco", 0, 0, |stco| {
                stco.extend_from_slice(&count);
                for offset in &self.packet_offsets {
                    stco.extend_from_slice(&(*offset as u32).to_be_bytes());
                }
            });
        }
    }
}

fn version_for(duration: u64) -> u8 {
    u8::from(duration > u64::from(u32::MAX))
}

/// Creation and modification times (zero), timescale, and duration.
fn time_fields(out: &mut Vec<u8>, duration: u64, timescale: u32) {
    if version_for(duration) == 1 {
        out.extend_from_slice(&[0; 16]);
        out.extend_from_slice(&timescale.to_be_bytes());
        out.extend_from_slice(&duration.to_be_bytes());
    } else {
        out.extend_from_slice(&[0; 8]);
        out.extend_from_slice(&timescale.to_be_bytes());
        out.extend_from_slice(&(duration as u32).to_be_bytes());
    }
}

fn identity_matrix(out: &mut Vec<u8>) {
    for value in [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000] {
        out.extend_from_slice(&value.to_be_bytes());
    }
}

fn mp4_box(out: &mut Vec<u8>, kind: &[u8; 4], body: impl FnOnce(&mut Vec<u8>)) {
    let start = out.len();
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(kind);
    body(out);
    let size = (out.len() - start) as u32;
    out[start..start + 4].copy_from_slice(&size.to_be_bytes());
}

fn full_box(
    out: &mut Vec<u8>,
    kind: &[u8; 4],
    version: u8,
    flags: u32,
    body: impl FnOnce(&mut Vec<u8>),
) {
    mp4_box(out, kind, |out| {
        out.push(version);
        out.extend_from_slice(&flags.to_be_bytes()[1..]);
        body(out);
    });
}
