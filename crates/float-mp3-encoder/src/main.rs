//! `float-mp3-encoder --sample-rate <Hz> --channels <1|2> --output <path>`
//!
//! Reads interleaved 32-bit float little-endian PCM from standard input until
//! end of file and writes a CBR 320 kbit/s MP3. The first frame is a LAME tag
//! recording the encoder delay and padding, so decoders can trim them. Exits
//! with a non-zero status on any failure.

use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use float_mp3_encoder::Encoder;

/// Frames read from standard input per encoder call.
const BLOCK_FRAMES: usize = 4096;

struct Arguments {
    sample_rate: u32,
    channels: u16,
    output: PathBuf,
}

fn parse_arguments() -> Result<Arguments, String> {
    let mut sample_rate = None;
    let mut channels = None;
    let mut output = None;
    let mut arguments = std::env::args_os().skip(1);
    while let Some(flag) = arguments.next() {
        let value = arguments
            .next()
            .ok_or_else(|| format!("{} needs a value", flag.to_string_lossy()))?;
        match flag.to_str() {
            Some("--sample-rate") => {
                sample_rate = value.to_str().and_then(|value| value.parse().ok());
            }
            Some("--channels") => channels = value.to_str().and_then(|value| value.parse().ok()),
            Some("--output") => output = Some(PathBuf::from(value)),
            _ => return Err(format!("unknown argument {}", flag.to_string_lossy())),
        }
    }
    Ok(Arguments {
        sample_rate: sample_rate.ok_or("--sample-rate is required")?,
        channels: channels.ok_or("--channels is required")?,
        output: output.ok_or("--output is required")?,
    })
}

fn run() -> Result<(), String> {
    let arguments = parse_arguments()?;
    let mut encoder = Encoder::new(arguments.sample_rate, arguments.channels)
        .map_err(|error| error.to_string())?;
    let file = File::create(&arguments.output)
        .map_err(|error| format!("cannot create the output file: {}", error.kind()))?;
    let mut writer = BufWriter::new(file);
    let write_error =
        |error: std::io::Error| format!("cannot write the output file: {}", error.kind());

    let channels = usize::from(arguments.channels);
    let mut input = std::io::stdin().lock();
    let mut bytes = vec![0u8; BLOCK_FRAMES * channels * 4];
    let mut filled = 0;
    let mut samples = Vec::with_capacity(BLOCK_FRAMES * channels);
    let mut encoded = Vec::new();
    loop {
        let read = input
            .read(&mut bytes[filled..])
            .map_err(|error| format!("cannot read audio input: {}", error.kind()))?;
        filled += read;
        let frame_bytes = channels * 4;
        let complete = if read == 0 {
            filled
        } else {
            filled - filled % frame_bytes
        };
        if read == 0 && complete % frame_bytes != 0 {
            return Err("audio input ended inside a sample frame".to_owned());
        }
        if read != 0 && complete < bytes.len() {
            continue;
        }
        samples.clear();
        samples.extend(
            bytes[..complete]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|sample| f32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]])),
        );
        encoded.clear();
        encoder
            .encode(&samples, &mut encoded)
            .map_err(|error| error.to_string())?;
        writer.write_all(&encoded).map_err(write_error)?;
        bytes.copy_within(complete..filled, 0);
        filled -= complete;
        if read == 0 {
            break;
        }
    }
    encoded.clear();
    encoder
        .flush(&mut encoded)
        .map_err(|error| error.to_string())?;
    writer.write_all(&encoded).map_err(write_error)?;

    let tag = encoder.lame_tag();
    if !tag.is_empty() {
        writer.seek(SeekFrom::Start(0)).map_err(write_error)?;
        writer.write_all(&tag).map_err(write_error)?;
    }
    let file = writer
        .into_inner()
        .map_err(|error| write_error(error.into_error()))?;
    file.sync_all().map_err(write_error)
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("float-mp3-encoder: {message}");
            ExitCode::FAILURE
        }
    }
}
