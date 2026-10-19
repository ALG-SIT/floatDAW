//! In-process FLAC and ALAC (`.m4a`) encoders for streaming exports.
//!
//! Both take the exporter's float samples, quantize them with the same rules
//! as the WAV path, and encode fixed 4096-frame blocks, so memory stays bounded
//! for any export length.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};

use flacenc::bitsink::ByteSink;
use flacenc::component::{BitRepr, Stream, StreamInfo};
use flacenc::config;
use flacenc::error::{Verified, Verify};
use flacenc::source::{Context, Fill, FrameBuf};

use crate::m4a::M4aWriter;

/// Frames per FLAC frame and ALAC packet.
const BLOCK_FRAMES: usize = 4096;

/// Converts float samples to integers of the export bit depth.
///
/// 16-bit output gets triangular dither, matching the WAV exporter; 24-bit output
/// is truncated toward zero after clamping.
pub(crate) struct Quantizer {
    bits_per_sample: u16,
    state: u32,
}

impl Quantizer {
    pub(crate) fn new(bits_per_sample: u16) -> Self {
        Self {
            bits_per_sample,
            state: 12345,
        }
    }

    fn next_unit(&mut self) -> f32 {
        self.state = self.state.wrapping_mul(1664525).wrapping_add(1013904223);
        (self.state as f32) / (u32::MAX as f32)
    }

    pub(crate) fn quantize(&mut self, sample: f32) -> i32 {
        if self.bits_per_sample == 16 {
            let dither = (self.next_unit() + self.next_unit() - 1.0) / 32768.0;
            ((sample + dither) * 32768.0).clamp(-32768.0, 32767.0) as i32
        } else {
            (sample * 8_388_608.0).clamp(-8_388_608.0, 8_388_607.0) as i32
        }
    }
}

/// Collects quantized samples into fixed-size blocks.
struct BlockBuffer {
    channels: usize,
    samples: Vec<i32>,
    quantizer: Quantizer,
}

impl BlockBuffer {
    fn new(channels: usize, bits_per_sample: u16) -> Self {
        Self {
            channels,
            samples: Vec::with_capacity(BLOCK_FRAMES * channels),
            quantizer: Quantizer::new(bits_per_sample),
        }
    }

    /// Quantizes `input`, handing each completed block to `emit`.
    fn push<E>(
        &mut self,
        input: &[f32],
        mut emit: impl FnMut(&[i32]) -> Result<(), E>,
    ) -> Result<(), E> {
        let block = BLOCK_FRAMES * self.channels;
        for sample in input {
            self.samples.push(self.quantizer.quantize(*sample));
            if self.samples.len() == block {
                emit(&self.samples)?;
                self.samples.clear();
            }
        }
        Ok(())
    }

    /// Hands the final partial block, if any, to `emit`.
    fn flush<E>(&mut self, emit: impl FnOnce(&[i32]) -> Result<(), E>) -> Result<(), E> {
        if self.samples.is_empty() {
            return Ok(());
        }
        let result = emit(&self.samples);
        self.samples.clear();
        result
    }
}

/// Streaming FLAC writer.
///
/// STREAMINFO (sizes, sample count, MD5) is known only at the end, so a
/// placeholder of the same length is written first and replaced in `finish`.
pub(crate) struct FlacSink {
    file: BufWriter<File>,
    blocks: BlockBuffer,
    config: Verified<config::Encoder>,
    framebuf: FrameBuf,
    context: Context,
    info: StreamInfo,
    frame_number: usize,
    sink: ByteSink,
}

impl FlacSink {
    pub(crate) fn create(
        file: File,
        sample_rate: u32,
        channels: usize,
        bits_per_sample: u16,
    ) -> Result<Self, String> {
        let config = config::Encoder::default()
            .into_verified()
            .map_err(|(_, error)| format!("FLAC encoder configuration is invalid: {error}"))?;
        let info = StreamInfo::new(sample_rate as usize, channels, usize::from(bits_per_sample))
            .map_err(|error| format!("FLAC cannot encode this layout: {error}"))?;
        let framebuf = FrameBuf::with_size(channels, BLOCK_FRAMES)
            .map_err(|error| format!("FLAC cannot encode this layout: {error}"))?;
        let mut sink = Self {
            file: BufWriter::new(file),
            blocks: BlockBuffer::new(channels, bits_per_sample),
            config,
            framebuf,
            context: Context::new(usize::from(bits_per_sample), channels),
            info,
            frame_number: 0,
            sink: ByteSink::new(),
        };
        let header = sink.header()?;
        sink.file.write_all(&header).map_err(io_message)?;
        Ok(sink)
    }

    fn header(&self) -> Result<Vec<u8>, String> {
        let stream = Stream::with_stream_info(self.info.clone());
        let mut sink = ByteSink::new();
        stream
            .write(&mut sink)
            .map_err(|error| format!("FLAC header could not be written: {error}"))?;
        Ok(sink.into_inner())
    }

    pub(crate) fn write(&mut self, samples: &[f32]) -> Result<(), String> {
        let Self {
            file,
            blocks,
            config,
            framebuf,
            context,
            info,
            frame_number,
            sink,
        } = self;
        blocks.push(samples, |block| {
            encode_flac_block(
                block,
                file,
                config,
                framebuf,
                context,
                info,
                frame_number,
                sink,
            )
        })
    }

    pub(crate) fn finish(mut self) -> Result<(), String> {
        let Self {
            file,
            blocks,
            config,
            framebuf,
            context,
            info,
            frame_number,
            sink,
        } = &mut self;
        blocks.flush(|block| {
            encode_flac_block(
                block,
                file,
                config,
                framebuf,
                context,
                info,
                frame_number,
                sink,
            )
        })?;
        // A fixed-blocksize stream records the nominal block size as both
        // bounds, as the reference encoder does; the last frame may be shorter.
        self.info
            .set_block_sizes(BLOCK_FRAMES, BLOCK_FRAMES)
            .map_err(|error| format!("FLAC block size is invalid: {error}"))?;
        self.info.set_md5_digest(&self.context.md5_digest());
        self.info.set_total_samples(self.context.total_samples());
        let header = self.header()?;
        self.file.seek(SeekFrom::Start(0)).map_err(io_message)?;
        self.file.write_all(&header).map_err(io_message)?;
        let file = self
            .file
            .into_inner()
            .map_err(|error| io_message(error.into_error()))?;
        file.sync_all().map_err(io_message)
    }
}

#[allow(clippy::too_many_arguments)]
fn encode_flac_block(
    block: &[i32],
    file: &mut BufWriter<File>,
    config: &Verified<config::Encoder>,
    framebuf: &mut FrameBuf,
    context: &mut Context,
    info: &mut StreamInfo,
    frame_number: &mut usize,
    sink: &mut ByteSink,
) -> Result<(), String> {
    framebuf
        .fill_interleaved(block)
        .map_err(|error| format!("FLAC input is invalid: {error}"))?;
    context
        .fill_interleaved(block)
        .map_err(|error| format!("FLAC input is invalid: {error}"))?;
    let frame = flacenc::encode_fixed_size_frame(config, framebuf, *frame_number, info)
        .map_err(|error| format!("FLAC frame could not be encoded: {error}"))?;
    info.update_frame_info(&frame);
    sink.clear();
    frame
        .write(sink)
        .map_err(|error| format!("FLAC frame could not be written: {error}"))?;
    file.write_all(sink.as_slice()).map_err(io_message)?;
    *frame_number += 1;
    Ok(())
}

/// Streaming ALAC encoder writing an `.m4a` file.
pub(crate) struct AlacSink {
    writer: M4aWriter,
    encoder: float_alac::Encoder,
    blocks: BlockBuffer,
}

impl AlacSink {
    pub(crate) fn create(
        file: File,
        sample_rate: u32,
        channels: usize,
        bits_per_sample: u16,
    ) -> Result<Self, String> {
        let encoder = float_alac::Encoder::new(sample_rate, channels, u32::from(bits_per_sample))
            .map_err(|error| error.to_string())?;
        let writer = M4aWriter::create(file, sample_rate, channels as u16, bits_per_sample)
            .map_err(io_message)?;
        Ok(Self {
            writer,
            encoder,
            blocks: BlockBuffer::new(channels, bits_per_sample),
        })
    }

    pub(crate) fn write(&mut self, samples: &[f32]) -> Result<(), String> {
        let Self {
            writer,
            encoder,
            blocks,
        } = self;
        blocks.push(samples, |block| encode_alac_packet(block, encoder, writer))
    }

    pub(crate) fn finish(mut self) -> Result<(), String> {
        let Self {
            writer,
            encoder,
            blocks,
        } = &mut self;
        blocks.flush(|block| encode_alac_packet(block, encoder, writer))?;
        let cookie = self.encoder.magic_cookie();
        self.writer.finish(&cookie).map_err(io_message)
    }
}

fn encode_alac_packet(
    block: &[i32],
    encoder: &mut float_alac::Encoder,
    writer: &mut M4aWriter,
) -> Result<(), String> {
    let frames = (block.len() / encoder.channels()) as u32;
    let packet = encoder.encode_packet(block);
    writer.write_packet(packet, frames).map_err(io_message)
}

fn io_message(error: std::io::Error) -> String {
    format!("could not write the encoded audio: {}", error.kind())
}
