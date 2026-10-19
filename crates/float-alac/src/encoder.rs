//! Safe sample-oriented front end for the ALAC codec.

use alloc::vec::Vec;
use core::fmt;

use crate::{AlacEncoder, FormatDescription};

/// Frames per ALAC packet. Every packet except the last holds exactly this many.
pub const FRAMES_PER_PACKET: usize = 4096;
/// Float exports mono or stereo. Wider ALAC layouts need a channel layout box
/// and Apple's channel order, which this encoder does not produce.
const MAX_CHANNELS: usize = 2;
const MAX_SAMPLE_RATE: u32 = 384_000;

/// Rejected encoder configuration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigError {
    /// ALAC stores 16- or 24-bit integer samples here.
    BitDepth(u32),
    /// This encoder writes mono or stereo ALAC.
    Channels(usize),
    /// The sample rate is zero or above 384 kHz.
    SampleRate(u32),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BitDepth(bits) => write!(
                formatter,
                "ALAC supports 16-bit or 24-bit PCM, not {bits}-bit"
            ),
            Self::Channels(channels) => {
                write!(
                    formatter,
                    "ALAC export supports mono or stereo, not {channels} channels"
                )
            }
            Self::SampleRate(rate) => write!(
                formatter,
                "ALAC supports sample rates up to 384 kHz, not {rate} Hz"
            ),
        }
    }
}

/// Streaming ALAC encoder that turns interleaved integer PCM into packets.
pub struct Encoder {
    codec: AlacEncoder,
    input_format: FormatDescription,
    bit_depth: u32,
    channels: usize,
    pcm: Vec<u8>,
    packet: Vec<u8>,
}

impl Encoder {
    /// Frames per packet; see [`FRAMES_PER_PACKET`].
    pub const FRAMES_PER_PACKET: usize = FRAMES_PER_PACKET;

    /// Creates an encoder for `channels` interleaved channels of `bit_depth`-bit samples.
    pub fn new(sample_rate: u32, channels: usize, bit_depth: u32) -> Result<Self, ConfigError> {
        if !matches!(bit_depth, 16 | 24) {
            return Err(ConfigError::BitDepth(bit_depth));
        }
        if channels == 0 || channels > MAX_CHANNELS {
            return Err(ConfigError::Channels(channels));
        }
        if sample_rate == 0 || sample_rate > MAX_SAMPLE_RATE {
            return Err(ConfigError::SampleRate(sample_rate));
        }
        let output_format = FormatDescription::alac_bits(
            f64::from(sample_rate),
            FRAMES_PER_PACKET as u32,
            channels as u32,
            bit_depth,
        );
        // The bit writer updates whole 32-bit words, so leave room past the
        // largest packet the codec can emit.
        let packet_capacity = output_format.max_packet_size() + 8;
        Ok(Self {
            codec: AlacEncoder::new(&output_format),
            input_format: FormatDescription::pcm_bits(
                f64::from(sample_rate),
                channels as u32,
                bit_depth,
            ),
            bit_depth,
            channels,
            pcm: Vec::with_capacity(FRAMES_PER_PACKET * channels * 3),
            packet: vec![0; packet_capacity],
        })
    }

    /// Encodes up to [`FRAMES_PER_PACKET`] interleaved frames into one packet.
    ///
    /// Samples must already fit the configured bit depth; values outside it are
    /// clamped. Only the final packet of a stream may hold fewer frames.
    ///
    /// # Panics
    ///
    /// Panics when `interleaved` is empty, holds a partial frame, or holds more
    /// than [`FRAMES_PER_PACKET`] frames.
    pub fn encode_packet(&mut self, interleaved: &[i32]) -> &[u8] {
        assert!(!interleaved.is_empty() && interleaved.len() % self.channels == 0);
        assert!(interleaved.len() / self.channels <= FRAMES_PER_PACKET);
        self.pcm.clear();
        match self.bit_depth {
            16 => {
                for sample in interleaved {
                    let value = (*sample).clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                    self.pcm.extend_from_slice(&value.to_le_bytes());
                }
            }
            _ => {
                for sample in interleaved {
                    let value = (*sample).clamp(-8_388_608, 8_388_607);
                    self.pcm.extend_from_slice(&value.to_be_bytes()[1..]);
                }
            }
        }
        self.packet.fill(0);
        let size = self
            .codec
            .encode(&self.input_format, &self.pcm, &mut self.packet);
        &self.packet[..size]
    }

    /// Returns the `ALACSpecificConfig` cookie for the MP4 `alac` sample entry.
    ///
    /// Call it after the last packet: the cookie records the largest packet size.
    pub fn magic_cookie(&self) -> Vec<u8> {
        self.codec.magic_cookie()
    }

    /// Configured bits per sample.
    pub fn bit_depth(&self) -> u32 {
        self.bit_depth
    }

    /// Configured channel count.
    pub fn channels(&self) -> usize {
        self.channels
    }
}

#[cfg(test)]
mod tests {
    use super::{ConfigError, Encoder, FRAMES_PER_PACKET};

    #[test]
    fn rejects_layouts_alac_cannot_store() {
        assert_eq!(
            Encoder::new(48_000, 2, 32).err(),
            Some(ConfigError::BitDepth(32))
        );
        assert_eq!(
            Encoder::new(48_000, 9, 24).err(),
            Some(ConfigError::Channels(9))
        );
        assert_eq!(
            Encoder::new(768_000, 2, 24).err(),
            Some(ConfigError::SampleRate(768_000))
        );
    }

    #[test]
    fn silence_compresses_and_the_cookie_records_the_layout() {
        let mut sixteen = Encoder::new(96_000, 2, 16).unwrap();
        let packet_len = sixteen.encode_packet(&[0; FRAMES_PER_PACKET * 2]).len();
        assert!(packet_len < 64, "{packet_len} bytes");
        // 24-bit ALAC stores the low byte of every sample verbatim, as Apple's
        // reference encoder does, and predicts only the upper 16 bits.
        let mut encoder = Encoder::new(96_000, 2, 24).unwrap();
        let packet_len = encoder.encode_packet(&[0; FRAMES_PER_PACKET * 2]).len();
        assert!(
            (FRAMES_PER_PACKET * 2..FRAMES_PER_PACKET * 2 + 64).contains(&packet_len),
            "{packet_len} bytes"
        );
        let cookie = encoder.magic_cookie();
        assert_eq!(cookie.len(), 24);
        assert_eq!(u32::from_be_bytes(cookie[..4].try_into().unwrap()), 4096);
        assert_eq!(cookie[5], 24, "bit depth");
        assert_eq!(cookie[9], 2, "channels");
        assert_eq!(
            u32::from_be_bytes(cookie[20..24].try_into().unwrap()),
            96_000
        );
    }

    #[test]
    fn full_scale_noise_falls_back_to_bounded_escape_packets() {
        let mut encoder = Encoder::new(44_100, 2, 16).unwrap();
        let mut state = 1_u32;
        let noise = (0..FRAMES_PER_PACKET * 2)
            .map(|_| {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                (state >> 16) as i32 - 32768
            })
            .collect::<alloc::vec::Vec<_>>();
        let packet_len = encoder.encode_packet(&noise).len();
        // An escape packet stores the samples verbatim behind a short header.
        assert!(
            packet_len <= FRAMES_PER_PACKET * 2 * 2 + 16,
            "{packet_len} bytes"
        );
        assert!(
            packet_len >= FRAMES_PER_PACKET * 2 * 2,
            "{packet_len} bytes"
        );
    }

    #[test]
    fn partial_escape_packets_fit_the_packet_bound() {
        // A final packet shorter than 4096 frames carries a 32-bit frame count, so
        // an uncompressed (escape) partial packet is longer than a full one's header.
        for channels in [1, 2] {
            let mut encoder = Encoder::new(48_000, channels, 16).unwrap();
            let mut state = 9_u32;
            let frames = FRAMES_PER_PACKET - 1;
            let noise = (0..frames * channels)
                .map(|_| {
                    state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                    (state >> 16) as i32 - 32768
                })
                .collect::<alloc::vec::Vec<_>>();
            let packet_len = encoder.encode_packet(&noise).len();
            assert!(packet_len >= frames * channels * 2, "{packet_len} bytes");
        }
    }
}
