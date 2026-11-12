//! Audio preprocessing shared by indexing and capture: decoding, mono mixdown, 16 kHz
//! resampling, loudness normalization, and window selection for long files.
//!
//! This is the Rust counterpart of the Python worker's `_audio_segments` / `_prepare`.
//! The output must stay numerically aligned with that code, because both produce the
//! vectors that are compared in the same search index.

use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

use hound::{SampleFormat, WavReader, WavSpec};
use rubato::{FftFixedIn, Resampler};

/// Sample rate expected by the Gemma audio encoder.
pub const TARGET_SAMPLE_RATE: u32 = 16_000;
/// Longest input embedded as a single window.
pub const MAX_AUDIO_SECONDS: u64 = 60;
/// Length of each window used for files longer than [`MAX_AUDIO_SECONDS`].
pub const LONG_AUDIO_WINDOW_SECONDS: u64 = 30;
/// Maximum number of evenly spaced windows taken from a long file.
pub const MAX_LONG_AUDIO_WINDOWS: u64 = 4;
/// Upper bound on decoded interleaved samples (frames times channels) for one file.
pub const MAX_SOURCE_SAMPLES: u64 = 8_000_000;
/// Identifies the preprocessing contract in stored vectors. Matches the Python `AUDIO_PREPROCESSING`.
pub const PREPROCESSING_PROFILE: &str = concat!(
    "soundfile-f32; arithmetic-mean-mono-with-phase-cancel-fallback-to-max-energy-channel; ",
    "soxr-HQ-16000Hz; rms=-20dBFS; max-gain=24dB; peak<=0.98; Gemma-audio; ",
    ">60s: mean of <=4 evenly spaced 30s windows"
);

const TARGET_AUDIO_RMS: f64 = 0.1;
const MAX_AUDIO_PEAK: f64 = 0.98;
const MAX_AUDIO_GAIN_DB: f64 = 24.0;
const MAX_CHANNELS: u16 = 8;
const SILENCE_THRESHOLD: f32 = 1e-6;
/// rubato FFT resampler settings: input chunk and sub-chunk count (measured best against soxr).
const RESAMPLE_CHUNK_FRAMES: usize = 1536;
const RESAMPLE_SUB_CHUNKS: usize = 2;

/// Errors from reading and preprocessing audio. Messages never include file paths.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PreprocessError {
    /// The file could not be opened or its data could not be decoded.
    #[error("audio file cannot be read: {0}")]
    Unreadable(String),
    /// The file or samples use a layout this preprocessor does not accept.
    #[error("audio format is not supported: {0}")]
    Unsupported(String),
    /// Every window (or the whole signal after mixdown) is silent.
    #[error("audio is silent after preprocessing")]
    Silent,
    /// The audio contains NaN or infinite samples.
    #[error("audio contains non-finite samples")]
    NonFinite,
    /// The file has no frames.
    #[error("audio file has no decodable samples")]
    Empty,
}

impl PreprocessError {
    /// Returns a short description that is safe to show in UI or logs.
    pub fn message(&self) -> String {
        self.to_string()
    }
}

/// Normalized 16 kHz mono windows decoded from one file.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedAudio {
    /// One entry per embedded window. Silent windows are not included.
    pub segments: Vec<Vec<f32>>,
}

/// Decodes a WAV file and returns its normalized 16 kHz mono windows.
///
/// Only the frames of each window are read from disk, so long files are not loaded whole.
pub fn prepare_file(path: &Path) -> Result<PreparedAudio, PreprocessError> {
    match prepare_with_hound(path) {
        Err(PreprocessError::Unreadable(reason)) => {
            // hound rejects some valid files, such as an odd-sized `bext` chunk followed by
            // its pad byte (common in broadcast WAVs). symphonia parses those.
            prepare_with_symphonia(path).map_err(|_| PreprocessError::Unreadable(reason))
        }
        result => result,
    }
}

fn prepare_with_hound(path: &Path) -> Result<PreparedAudio, PreprocessError> {
    let file = File::open(path).map_err(|error| PreprocessError::Unreadable(io_reason(&error)))?;
    let mut reader = WavReader::new(BufReader::new(file)).map_err(read_error)?;
    let spec = reader.spec();
    let frames = u64::from(reader.duration());
    validate_layout(&spec, frames)?;

    let mut segments = Vec::new();
    for (start, length) in audio_windows(frames, spec.sample_rate, spec.channels) {
        let samples = read_window(&mut reader, &spec, start, length)?;
        if samples.iter().any(|sample| !sample.is_finite()) {
            return Err(PreprocessError::NonFinite);
        }
        if is_silent(&samples) {
            // A silent intro or tail window would only dilute the average.
            continue;
        }
        segments.push(prepare_samples(&samples, spec.channels, spec.sample_rate)?);
    }
    if segments.is_empty() {
        return Err(PreprocessError::Silent);
    }
    Ok(PreparedAudio { segments })
}

/// Preserve the previous total decoded-sample limit, without retaining that PCM.
const MAX_FALLBACK_SAMPLES: usize = 20 * 60 * 96_000 * 8;

type CopyFrames<'a> = dyn Fn(std::ops::Range<usize>, &mut [f32]) + 'a;

// Borrows decoder-owned audio. Copy only intersecting frames, with no packet-sized scratch.
struct DecodedPacket<'a> {
    channels: u16,
    rate: u32,
    samples: usize,
    copy: &'a CopyFrames<'a>,
}

type PacketResult<'a> = Result<DecodedPacket<'a>, symphonia::core::errors::Error>;
type PacketVisitor<'a> = dyn FnMut(PacketResult<'_>) -> Result<(), PreprocessError> + 'a;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DecodedSummary {
    channels: u16,
    rate: u32,
    samples: usize,
}

fn inconsistent_decode() -> PreprocessError {
    PreprocessError::Unreadable("audio changed between decoding passes".to_owned())
}

/// Count successful PCM first, then reopen and retain only the existing selected windows.
fn prepare_with_symphonia(path: &Path) -> Result<PreparedAudio, PreprocessError> {
    prepare_stamped_fallback(path, |visitor| scan_symphonia(path, visitor))
}

fn prepare_stamped_fallback(
    path: &Path,
    mut scan: impl FnMut(&mut PacketVisitor<'_>) -> Result<(), PreprocessError>,
) -> Result<PreparedAudio, PreprocessError> {
    let stamp = || {
        let metadata = std::fs::metadata(path)
            .map_err(|error| PreprocessError::Unreadable(io_reason(&error)))?;
        Ok::<_, PreprocessError>((
            metadata.len(),
            metadata
                .modified()
                .map_err(|error| PreprocessError::Unreadable(io_reason(&error)))?,
        ))
    };
    let initial = stamp()?;
    prepare_fallback_passes(|visitor| {
        if stamp()? != initial {
            return Err(inconsistent_decode());
        }
        scan(visitor)?;
        if stamp()? != initial {
            return Err(inconsistent_decode());
        }
        Ok(())
    })
}

fn decode_pass(
    scan: &mut impl FnMut(&mut PacketVisitor<'_>) -> Result<(), PreprocessError>,
    mut consume: impl FnMut(usize, &DecodedPacket<'_>) -> Result<(), PreprocessError>,
) -> Result<DecodedSummary, PreprocessError> {
    use symphonia::core::errors::Error as SymphoniaError;
    let mut summary: Option<DecodedSummary> = None;
    scan(&mut |result| {
        let packet = match result {
            Ok(packet) => packet,
            Err(SymphoniaError::DecodeError(_)) => return Ok(()),
            Err(_) => {
                return Err(PreprocessError::Unreadable(
                    "audio file cannot be decoded".to_owned(),
                ));
            }
        };
        if packet.channels == 0 || packet.channels > MAX_CHANNELS {
            return Err(PreprocessError::Unsupported(
                "channel count must be 1 to 8".to_owned(),
            ));
        }
        if packet.rate == 0 {
            return Err(PreprocessError::Unsupported(
                "sample rate must be positive".to_owned(),
            ));
        }
        let known = summary.get_or_insert(DecodedSummary {
            channels: packet.channels,
            rate: packet.rate,
            samples: 0,
        });
        if (known.channels, known.rate) != (packet.channels, packet.rate) {
            return Err(PreprocessError::Unsupported(
                "audio layout changes within the file".to_owned(),
            ));
        }
        let end = known
            .samples
            .checked_add(packet.samples)
            .filter(|total| *total <= MAX_FALLBACK_SAMPLES)
            .ok_or_else(|| PreprocessError::Unsupported("audio file is too long".to_owned()))?;
        consume(known.samples, &packet)?;
        known.samples = end;
        Ok(())
    })?;
    summary
        .filter(|summary| summary.samples / usize::from(summary.channels) != 0)
        .ok_or(PreprocessError::Empty)
}

fn prepare_fallback_passes(
    mut scan: impl FnMut(&mut PacketVisitor<'_>) -> Result<(), PreprocessError>,
) -> Result<PreparedAudio, PreprocessError> {
    let first = decode_pass(&mut scan, |_, _| Ok(()))?;
    let channels = usize::from(first.channels);
    let windows = audio_windows(
        (first.samples / channels) as u64,
        first.rate,
        first.channels,
    );
    // Fixed exact-length storage: no geometric Vec growth or full-packet conversion copy.
    let mut buffers: Vec<Vec<f32>> = windows
        .iter()
        .map(|(_, length)| vec![0.0; *length as usize * channels])
        .collect();
    #[cfg(test)]
    let source_length = buffers.iter().map(Vec::len).sum();
    #[cfg(test)]
    let source_capacity = buffers.iter().map(Vec::capacity).sum();
    let second = decode_pass(&mut scan, |offset, packet| {
        if (packet.channels, packet.rate) != (first.channels, first.rate) {
            return Err(inconsistent_decode());
        }
        #[cfg(test)]
        observe_source(source_length, source_capacity, packet.samples);
        let packet_start = offset / channels;
        let packet_end = (offset + packet.samples) / channels;
        for ((start, length), buffer) in windows.iter().zip(&mut buffers) {
            let start = *start as usize;
            let end = start + *length as usize;
            let from = start.max(packet_start);
            let to = end.min(packet_end);
            if from < to {
                (packet.copy)(
                    from - packet_start..to - packet_start,
                    &mut buffer[(from - start) * channels..(to - start) * channels],
                );
            }
        }
        Ok(())
    })?;
    if second != first {
        return Err(inconsistent_decode());
    }
    let mut segments = Vec::new();
    for window in buffers {
        if window.iter().any(|sample| !sample.is_finite()) {
            return Err(PreprocessError::NonFinite);
        }
        if !is_silent(&window) {
            segments.push(prepare_samples(&window, first.channels, first.rate)?);
        }
        // Each source window is dropped after conversion, rather than kept with segments.
    }
    if segments.is_empty() {
        return Err(PreprocessError::Silent);
    }
    Ok(PreparedAudio { segments })
}

fn scan_symphonia(path: &Path, visitor: &mut PacketVisitor<'_>) -> Result<(), PreprocessError> {
    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::formats::{FormatOptions, TrackType};
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;

    let unreadable = |_| PreprocessError::Unreadable("audio file cannot be decoded".to_owned());
    let file = File::open(path).map_err(|error| PreprocessError::Unreadable(io_reason(&error)))?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|extension| extension.to_str()) {
        hint.with_extension(extension);
    }
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(unreadable)?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| PreprocessError::Unreadable("audio file has no audio track".to_owned()))?;
    let codec_params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or_else(|| PreprocessError::Unreadable("audio file has no audio track".to_owned()))?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(codec_params, &AudioDecoderOptions::default())
        .map_err(unreadable)?;
    let track_id = track.id;
    while let Some(packet) = format.next_packet().map_err(unreadable)? {
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(audio) => {
                #[cfg(test)]
                fallback_tests::observe_decoder(
                    packet.data.len(),
                    audio.capacity() * audio.num_planes(),
                );
                let spec = audio.spec();
                let channels = u16::try_from(spec.channels().count()).map_err(|_| {
                    PreprocessError::Unsupported("channel count must be 1 to 8".to_owned())
                })?;
                let copy = |range: std::ops::Range<usize>, target: &mut [f32]| {
                    use symphonia::core::audio::{Audio, GenericAudioBufferRef};
                    // 0.6.0 exposes slice on typed buffers, not the generic reference.
                    macro_rules! copy_range {
                        ($($variant:ident),*) => {
                            match &audio {
                                $(GenericAudioBufferRef::$variant(buffer) =>
                                    buffer.slice(range).copy_to_slice_interleaved(target),)*
                            }
                        };
                    }
                    copy_range!(U8, U16, U24, U32, S8, S16, S24, S32, F32, F64);
                };
                visitor(Ok(DecodedPacket {
                    channels,
                    rate: spec.rate(),
                    samples: audio.samples_interleaved(),
                    copy: &copy,
                }))?;
            }
            Err(error) => visitor(Err(error))?,
        }
    }
    Ok(())
}

/// Converts one interleaved buffer to normalized 16 kHz mono.
///
/// Mixdown averages the channels, but falls back to the loudest channel when the mono sum
/// cancels (a polarity-inverted stereo pair). The result is scaled to the target RMS while
/// keeping the peak under [`MAX_AUDIO_PEAK`] and the gain under 24 dB.
pub fn prepare_samples(
    interleaved: &[f32],
    channels: u16,
    sample_rate: u32,
) -> Result<Vec<f32>, PreprocessError> {
    if channels == 0 || channels > MAX_CHANNELS {
        return Err(PreprocessError::Unsupported(
            "channel count must be 1 to 8".to_owned(),
        ));
    }
    if sample_rate == 0 {
        return Err(PreprocessError::Unsupported(
            "sample rate must be positive".to_owned(),
        ));
    }
    if interleaved.is_empty() {
        return Err(PreprocessError::Empty);
    }
    let channel_count = usize::from(channels);
    if !interleaved.len().is_multiple_of(channel_count) {
        return Err(PreprocessError::Unsupported(
            "sample count is not a whole number of frames".to_owned(),
        ));
    }
    if interleaved.iter().any(|sample| !sample.is_finite()) {
        return Err(PreprocessError::NonFinite);
    }

    let frame_count = interleaved.len() / channel_count;
    let loudest = loudest_channel(interleaved, channel_count, frame_count);
    let mut mono = mix_to_mono(interleaved, channel_count);
    let mono_rms = rms(&mono);
    if mono_rms < loudest.1 * 0.1 {
        mono = interleaved
            .iter()
            .skip(loudest.0)
            .step_by(channel_count)
            .copied()
            .collect();
    }

    if sample_rate != TARGET_SAMPLE_RATE {
        mono = resample(&mono, sample_rate)?;
    }
    if mono.is_empty() {
        return Err(PreprocessError::Empty);
    }
    if mono.iter().any(|sample| !sample.is_finite()) {
        return Err(PreprocessError::NonFinite);
    }

    let mono_rms = rms(&mono);
    let peak = mono
        .iter()
        .fold(0.0_f64, |peak, sample| peak.max(f64::from(sample.abs())));
    if !mono_rms.is_finite() || mono_rms <= 1e-10 || !peak.is_finite() || peak <= 0.0 {
        return Err(PreprocessError::Silent);
    }
    let max_gain = 10f64.powf(MAX_AUDIO_GAIN_DB / 20.0);
    let gain = (TARGET_AUDIO_RMS / mono_rms)
        .min(max_gain)
        .min(MAX_AUDIO_PEAK / peak);
    let gain = gain as f32;
    for sample in &mut mono {
        *sample *= gain;
    }
    Ok(mono)
}

/// Returns `(start_frame, length_frames)` windows to embed for one file.
///
/// A file of at most 60 seconds (and within [`MAX_SOURCE_SAMPLES`]) is one window. Longer
/// files use up to four evenly spaced 30-second windows, the last one ending at the file's end.
pub fn audio_windows(frames: u64, sample_rate: u32, channels: u16) -> Vec<(u64, u64)> {
    if frames == 0 || sample_rate == 0 || channels == 0 {
        return Vec::new();
    }
    let rate = u64::from(sample_rate);
    let max_frames = MAX_SOURCE_SAMPLES / u64::from(channels);
    if frames <= MAX_AUDIO_SECONDS * rate && frames <= max_frames {
        return vec![(0, frames)];
    }
    let length = (LONG_AUDIO_WINDOW_SECONDS * rate)
        .min(max_frames)
        .min(frames);
    let count = MAX_LONG_AUDIO_WINDOWS.min(frames.div_ceil(length));
    if count == 1 {
        return vec![(0, length)];
    }
    let step = (frames - length) as f64 / (count - 1) as f64;
    (0..count)
        .map(|index| ((index as f64 * step).round_ties_even() as u64, length))
        .collect()
}

fn validate_layout(spec: &WavSpec, frames: u64) -> Result<(), PreprocessError> {
    if spec.channels == 0 || spec.channels > MAX_CHANNELS {
        return Err(PreprocessError::Unsupported(
            "channel count must be 1 to 8".to_owned(),
        ));
    }
    if spec.sample_rate == 0 {
        return Err(PreprocessError::Unsupported(
            "sample rate must be positive".to_owned(),
        ));
    }
    if frames == 0 {
        return Err(PreprocessError::Empty);
    }
    match spec.sample_format {
        SampleFormat::Float if spec.bits_per_sample == 32 => Ok(()),
        SampleFormat::Int if (8..=32).contains(&spec.bits_per_sample) => Ok(()),
        _ => Err(PreprocessError::Unsupported(format!(
            "{}-bit {:?} samples",
            spec.bits_per_sample, spec.sample_format
        ))),
    }
}

/// Reads `length` frames starting at `start` as interleaved f32 in [-1, 1).
fn read_window<R: Read + Seek>(
    reader: &mut WavReader<R>,
    spec: &WavSpec,
    start: u64,
    length: u64,
) -> Result<Vec<f32>, PreprocessError> {
    let start = u32::try_from(start)
        .map_err(|_| PreprocessError::Unsupported("window offset too large".to_owned()))?;
    reader
        .seek(start)
        .map_err(|error| PreprocessError::Unreadable(io_reason(&error)))?;
    let count = usize::try_from(length * u64::from(spec.channels))
        .map_err(|_| PreprocessError::Unsupported("window too large".to_owned()))?;
    let mut samples = Vec::with_capacity(count);
    match spec.sample_format {
        SampleFormat::Float => {
            for sample in reader.samples::<f32>().take(count) {
                samples.push(sample.map_err(read_error)?);
            }
        }
        SampleFormat::Int => {
            // Matches soundfile's dtype=float32 scaling: full scale is 2^(bits-1).
            let scale = 1.0_f32 / (1_u64 << (spec.bits_per_sample - 1)) as f32;
            for sample in reader.samples::<i32>().take(count) {
                samples.push(sample.map_err(read_error)? as f32 * scale);
            }
        }
    }
    let whole = samples.len() - samples.len() % usize::from(spec.channels);
    samples.truncate(whole);
    Ok(samples)
}

fn is_silent(samples: &[f32]) -> bool {
    samples
        .iter()
        .all(|sample| sample.abs() <= SILENCE_THRESHOLD)
}

fn read_error(error: hound::Error) -> PreprocessError {
    match error {
        hound::Error::IoError(io) => PreprocessError::Unreadable(io_reason(&io)),
        hound::Error::FormatError(reason) => PreprocessError::Unreadable(reason.to_owned()),
        hound::Error::Unsupported | hound::Error::TooWide | hound::Error::InvalidSampleFormat => {
            PreprocessError::Unsupported("WAV sample layout".to_owned())
        }
        hound::Error::UnfinishedSample => {
            PreprocessError::Unreadable("truncated sample".to_owned())
        }
    }
}

fn io_reason(error: &std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::NotFound => "file not found".to_owned(),
        std::io::ErrorKind::PermissionDenied => "permission denied".to_owned(),
        _ => "I/O error".to_owned(),
    }
}

/// Returns the index and RMS of the loudest channel. Ties keep the first channel, as numpy's argmax does.
fn loudest_channel(interleaved: &[f32], channel_count: usize, frame_count: usize) -> (usize, f64) {
    let mut sums = vec![0.0_f64; channel_count];
    for frame in interleaved.chunks_exact(channel_count) {
        for (sum, sample) in sums.iter_mut().zip(frame) {
            *sum += f64::from(*sample) * f64::from(*sample);
        }
    }
    let mut best = (0, 0.0_f64);
    for (index, sum) in sums.iter().enumerate() {
        let channel_rms = (sum / frame_count as f64).sqrt();
        if index == 0 || channel_rms > best.1 {
            best = (index, channel_rms);
        }
    }
    best
}

fn mix_to_mono(interleaved: &[f32], channel_count: usize) -> Vec<f32> {
    let divisor = channel_count as f32;
    interleaved
        .chunks_exact(channel_count)
        .map(|frame| frame.iter().sum::<f32>() / divisor)
        .collect()
}

fn rms(samples: &[f32]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples
        .iter()
        .map(|sample| f64::from(*sample) * f64::from(*sample))
        .sum();
    (sum / samples.len() as f64).sqrt()
}

/// Resamples mono audio to [`TARGET_SAMPLE_RATE`].
///
/// The output length follows soxr: round half up of `n * 16000 / from`. The filter delay
/// reported by rubato is removed, so output sample `k` lines up with input time `k * from / 16000`.
/// The FFT configuration was chosen by measuring against Python soxr HQ output on 24 reference
/// files (see the parity test); the sinc alternatives did not reach the same alignment.
fn resample(mono: &[f32], from: u32) -> Result<Vec<f32>, PreprocessError> {
    let from64 = u64::from(from);
    let out_len = usize::try_from(
        (mono.len() as u64 * u64::from(TARGET_SAMPLE_RATE) * 2 + from64) / (from64 * 2),
    )
    .map_err(|_| PreprocessError::Unsupported("resampled length too large".to_owned()))?;
    let mut resampler = FftFixedIn::<f32>::new(
        from as usize,
        TARGET_SAMPLE_RATE as usize,
        RESAMPLE_CHUNK_FRAMES,
        RESAMPLE_SUB_CHUNKS,
        1,
    )
    .map_err(|_| PreprocessError::Unsupported("resampler rejected the sample rate".to_owned()))?;
    let delay = resampler.output_delay();
    let needed = out_len + delay;

    let mut output = Vec::with_capacity(needed + RESAMPLE_CHUNK_FRAMES);
    let mut produced = resampler.output_buffer_allocate(true);
    let mut input = vec![0.0_f32; resampler.input_frames_max()];
    let mut position = 0;
    while output.len() < needed {
        let frames = resampler.input_frames_next();
        let available = mono.len().saturating_sub(position).min(frames);
        input[..available].copy_from_slice(&mono[position..position + available]);
        input[available..frames].fill(0.0);
        position += available;
        let (_, written) = resampler
            .process_into_buffer(&[&input[..frames]], &mut produced, None)
            .map_err(|_| PreprocessError::Unsupported("resampling failed".to_owned()))?;
        output.extend_from_slice(&produced[0][..written]);
    }
    output.drain(..delay);
    output.truncate(out_len);
    Ok(output)
}

#[cfg(test)]
#[path = "preprocess_fallback_tests.rs"]
mod fallback_tests;
#[cfg(test)]
use fallback_tests::observe_source;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn odd_sized_metadata_chunk_falls_back_to_symphonia() {
        // RIFF chunks are word aligned: an odd-sized `bext` chunk is followed by a pad byte.
        let rate = 16_000u32;
        let data = (0..rate)
            .map(|frame| {
                let value = (2.0 * std::f32::consts::PI * 440.0 * frame as f32 / rate as f32).sin();
                (value * 0.3 * f32::from(i16::MAX)) as i16
            })
            .flat_map(i16::to_le_bytes)
            .collect::<Vec<u8>>();
        let mut body = b"WAVE".to_vec();
        body.extend(b"fmt ");
        body.extend(16u32.to_le_bytes());
        body.extend(1u16.to_le_bytes());
        body.extend(1u16.to_le_bytes());
        body.extend(rate.to_le_bytes());
        body.extend((rate * 2).to_le_bytes());
        body.extend(2u16.to_le_bytes());
        body.extend(16u16.to_le_bytes());
        body.extend(b"bext");
        body.extend(3u32.to_le_bytes());
        body.extend([1, 2, 3, 0]);
        body.extend(b"data");
        body.extend((data.len() as u32).to_le_bytes());
        body.extend(&data);
        let mut file = b"RIFF".to_vec();
        file.extend((body.len() as u32).to_le_bytes());
        file.extend(body);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("broadcast.wav");
        fs::write(&path, file).unwrap();

        assert!(matches!(
            prepare_with_hound(&path),
            Err(PreprocessError::Unreadable(_))
        ));
        let prepared = prepare_file(&path).unwrap();
        assert_eq!(prepared.segments.len(), 1);
        assert_eq!(prepared.segments[0].len(), rate as usize);
        let rms = (prepared.segments[0]
            .iter()
            .map(|sample| f64::from(*sample).powi(2))
            .sum::<f64>()
            / f64::from(rate))
        .sqrt();
        assert!((rms - TARGET_AUDIO_RMS).abs() < 1e-3);
    }

    fn write_wav_i16(path: &Path, channels: u16, rate: u32, samples: &[i16]) {
        let spec = WavSpec {
            channels,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        for sample in samples {
            writer.write_sample(*sample).unwrap();
        }
        writer.finalize().unwrap();
    }

    fn tone(frames: usize, rate: u32, freq: f32) -> Vec<f32> {
        (0..frames)
            .map(|index| {
                0.5 * (2.0 * std::f32::consts::PI * freq * index as f32 / rate as f32).sin()
            })
            .collect()
    }

    #[test]
    fn windows_keep_a_sixty_second_file_whole() {
        assert_eq!(
            audio_windows(60 * 48_000, 48_000, 2),
            vec![(0, 60 * 48_000)]
        );
    }

    #[test]
    fn windows_split_a_seventy_second_file_into_three_thirty_second_windows() {
        let frames = 70 * 16_000;
        let windows = audio_windows(frames, 16_000, 1);
        assert_eq!(
            windows,
            vec![(0, 480_000), (320_000, 480_000), (640_000, 480_000)]
        );
        assert_eq!(windows.last().map(|(start, len)| start + len), Some(frames));
    }

    #[test]
    fn windows_cap_long_files_at_four_and_end_on_the_last_frame() {
        let frames = 234 * 16_000;
        let windows = audio_windows(frames, 16_000, 1);
        assert_eq!(windows.len(), 4);
        assert_eq!(windows[0].0, 0);
        assert!(windows.iter().all(|(_, length)| *length == 480_000));
        assert_eq!(windows.last().map(|(start, len)| start + len), Some(frames));
    }

    #[test]
    fn windows_limit_decoded_samples_for_high_rate_multichannel_input() {
        // 60 s mono at 192 kHz is 11.52 M frames, which exceeds MAX_SOURCE_SAMPLES.
        let windows = audio_windows(60 * 192_000, 192_000, 1);
        assert_eq!(windows, vec![(0, 5_760_000), (5_760_000, 5_760_000)]);
    }

    #[test]
    fn windows_are_empty_for_degenerate_layouts() {
        assert!(audio_windows(0, 16_000, 1).is_empty());
        assert!(audio_windows(16_000, 0, 1).is_empty());
        assert!(audio_windows(16_000, 16_000, 0).is_empty());
    }

    #[test]
    fn inverted_stereo_falls_back_to_the_loudest_channel() {
        let left = tone(16_000, 16_000, 440.0);
        let interleaved: Vec<f32> = left.iter().flat_map(|sample| [*sample, -*sample]).collect();
        let stereo = prepare_samples(&interleaved, 2, 16_000).unwrap();
        let mono = prepare_samples(&left, 1, 16_000).unwrap();
        assert_eq!(stereo, mono);
    }

    #[test]
    fn stereo_mixdown_averages_channels_when_they_agree() {
        let left = tone(16_000, 16_000, 440.0);
        let right: Vec<f32> = left.iter().map(|sample| sample * 0.5).collect();
        let interleaved: Vec<f32> = left
            .iter()
            .zip(&right)
            .flat_map(|(l, r)| [*l, *r])
            .collect();
        let averaged: Vec<f32> = left
            .iter()
            .zip(&right)
            .map(|(l, r)| (l + r) / 2.0)
            .collect();
        assert_eq!(
            prepare_samples(&interleaved, 2, 16_000).unwrap(),
            prepare_samples(&averaged, 1, 16_000).unwrap()
        );
    }

    #[test]
    fn normalization_targets_rms_and_respects_peak() {
        let samples = tone(16_000, 16_000, 220.0);
        let out = prepare_samples(&samples, 1, 16_000).unwrap();
        let rms =
            (out.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / out.len() as f64).sqrt();
        let peak = out.iter().fold(0.0_f64, |p, s| p.max(f64::from(s.abs())));
        assert!((rms - 0.1).abs() < 1e-4, "rms {rms}");
        assert!(peak <= 0.98 + 1e-6, "peak {peak}");
    }

    #[test]
    fn quiet_input_gain_is_capped_at_24_db() {
        let samples: Vec<f32> = tone(16_000, 16_000, 220.0)
            .iter()
            .map(|s| s * 1e-4)
            .collect();
        let out = prepare_samples(&samples, 1, 16_000).unwrap();
        let input_peak = samples.iter().fold(0.0_f32, |p, s| p.max(s.abs()));
        let output_peak = out.iter().fold(0.0_f32, |p, s| p.max(s.abs()));
        let gain = output_peak / input_peak;
        assert!((gain - 10f32.powf(24.0 / 20.0)).abs() < 1e-2, "gain {gain}");
    }

    #[test]
    fn silent_input_is_rejected() {
        assert_eq!(
            prepare_samples(&[0.0; 1000], 1, 16_000),
            Err(PreprocessError::Silent)
        );
        assert_eq!(prepare_samples(&[], 1, 16_000), Err(PreprocessError::Empty));
    }

    #[test]
    fn non_finite_samples_are_rejected() {
        assert_eq!(
            prepare_samples(&[0.1, f32::NAN], 1, 16_000),
            Err(PreprocessError::NonFinite)
        );
        assert_eq!(
            prepare_samples(&[0.1, f32::INFINITY], 1, 16_000),
            Err(PreprocessError::NonFinite)
        );
    }

    #[test]
    fn unsupported_layouts_are_rejected() {
        assert!(matches!(
            prepare_samples(&[0.1; 9], 9, 16_000),
            Err(PreprocessError::Unsupported(_))
        ));
        assert!(matches!(
            prepare_samples(&[0.1; 4], 0, 16_000),
            Err(PreprocessError::Unsupported(_))
        ));
        assert!(matches!(
            prepare_samples(&[0.1; 3], 2, 16_000),
            Err(PreprocessError::Unsupported(_))
        ));
        assert!(matches!(
            prepare_samples(&[0.1; 4], 2, 0),
            Err(PreprocessError::Unsupported(_))
        ));
    }

    #[test]
    fn messages_do_not_contain_paths() {
        let error = PreprocessError::Unreadable("file not found".to_owned());
        assert_eq!(error.message(), "audio file cannot be read: file not found");
    }

    #[test]
    fn sixteen_bit_wav_matches_its_scaled_samples() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s16.wav");
        let raw: Vec<i16> = tone(16_000, 16_000, 330.0)
            .iter()
            .map(|s| (s * 32767.0) as i16)
            .collect();
        write_wav_i16(&path, 1, 16_000, &raw);
        let expected: Vec<f32> = raw.iter().map(|s| f32::from(*s) / 32768.0).collect();
        let prepared = prepare_file(&path).unwrap();
        assert_eq!(
            prepared.segments,
            vec![prepare_samples(&expected, 1, 16_000).unwrap()]
        );
    }

    #[test]
    fn twenty_four_bit_wav_matches_its_scaled_samples() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s24.wav");
        let raw: Vec<i32> = tone(16_000, 16_000, 330.0)
            .iter()
            .map(|s| (s * 8_388_607.0) as i32)
            .collect();
        let spec = WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 24,
            sample_format: SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for sample in &raw {
            writer.write_sample(*sample).unwrap();
        }
        writer.finalize().unwrap();
        let expected: Vec<f32> = raw.iter().map(|s| *s as f32 / 8_388_608.0).collect();
        let prepared = prepare_file(&path).unwrap();
        assert_eq!(
            prepared.segments,
            vec![prepare_samples(&expected, 1, 16_000).unwrap()]
        );
    }

    #[test]
    fn eight_bit_wav_matches_its_scaled_samples() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s8.wav");
        let raw: Vec<i32> = tone(16_000, 16_000, 330.0)
            .iter()
            .map(|s| (s * 127.0) as i32)
            .collect();
        let spec = WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 8,
            sample_format: SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for sample in &raw {
            writer.write_sample(*sample).unwrap();
        }
        writer.finalize().unwrap();
        let expected: Vec<f32> = raw.iter().map(|s| *s as f32 / 128.0).collect();
        let prepared = prepare_file(&path).unwrap();
        assert_eq!(
            prepared.segments,
            vec![prepare_samples(&expected, 1, 16_000).unwrap()]
        );
    }

    #[test]
    fn float_wav_is_read_without_scaling() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f32.wav");
        let raw = tone(16_000, 16_000, 330.0);
        let spec = WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 32,
            sample_format: SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for sample in &raw {
            writer.write_sample(*sample).unwrap();
        }
        writer.finalize().unwrap();
        let prepared = prepare_file(&path).unwrap();
        assert_eq!(
            prepared.segments,
            vec![prepare_samples(&raw, 1, 16_000).unwrap()]
        );
    }

    #[test]
    fn non_finite_float_wav_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nan.wav");
        let spec = WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 32,
            sample_format: SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for sample in [0.1_f32, f32::NAN, 0.2] {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
        assert_eq!(prepare_file(&path), Err(PreprocessError::NonFinite));
    }

    #[test]
    fn silent_windows_are_skipped_and_all_silent_files_fail() {
        let dir = tempfile::tempdir().unwrap();
        // 70 s at 8 kHz: windows start at 0 s, 20 s and 40 s, each 30 s long.
        // Only the last 30 s carry signal, so the first window is silent and skipped.
        let rate = 8_000_u32;
        let mut raw = vec![0_i16; 70 * rate as usize];
        for (index, sample) in raw.iter_mut().enumerate().skip(40 * rate as usize) {
            *sample = if index % 2 == 0 { 8000 } else { -8000 };
        }
        let path = dir.path().join("intro_silence.wav");
        write_wav_i16(&path, 1, rate, &raw);
        let prepared = prepare_file(&path).unwrap();
        assert_eq!(prepared.segments.len(), 2);

        let silent_path = dir.path().join("silent.wav");
        write_wav_i16(&silent_path, 1, rate, &vec![0_i16; 1000]);
        assert_eq!(prepare_file(&silent_path), Err(PreprocessError::Silent));
    }

    #[test]
    fn missing_file_reports_without_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.wav");
        let error = prepare_file(&path).unwrap_err();
        assert!(matches!(error, PreprocessError::Unreadable(_)));
        assert!(
            !error
                .message()
                .contains(dir.path().to_string_lossy().as_ref())
        );
    }

    #[test]
    fn resampling_produces_the_soxr_length_rule() {
        // soxr output length is round-half-up of n * 16000 / rate.
        let out = resample(&vec![0.1; 96_017], 32_000).unwrap();
        assert_eq!(out.len(), 48_009);
        let out = resample(&vec![0.1; 44_101], 44_100).unwrap();
        assert_eq!(out.len(), 16_000);
        let out = resample(&vec![0.1; 44_099], 44_100).unwrap();
        assert_eq!(out.len(), 16_000);
    }

    /// Writes `a00.f32`..`a23.f32` (first window of each Python-reference file) into
    /// `PREPROCESS_PARITY_DIR`.
    #[test]
    #[ignore = "needs tmp/candle-spike reference data and PREPROCESS_PARITY_DIR"]
    fn write_parity_segments() {
        let out_dir =
            std::env::var("PREPROCESS_PARITY_DIR").expect("PREPROCESS_PARITY_DIR must be set");
        let meta_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tmp/candle-spike/ref/data/meta.json");
        let meta: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&meta_path).unwrap()).unwrap();
        let files = meta["files"].as_array().unwrap();
        assert_eq!(files.len(), 24);
        fs::create_dir_all(&out_dir).unwrap();
        for (index, file) in files.iter().enumerate() {
            let path = Path::new(file.as_str().unwrap());
            let prepared = prepare_file(path).unwrap();
            let bytes: Vec<u8> = prepared.segments[0]
                .iter()
                .flat_map(|s| s.to_le_bytes())
                .collect();
            fs::write(Path::new(&out_dir).join(format!("a{index:02}.f32")), bytes).unwrap();
        }
    }

    /// Times `prepare_file` on a 10 s stereo 44.1 kHz WAV (run with --release).
    #[test]
    #[ignore = "timing measurement; run with --release --ignored --nocapture"]
    fn time_prepare_file_ten_second_stereo() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stereo.wav");
        let frames = 10 * 44_100;
        let left = tone(frames, 44_100, 440.0);
        let spec = WavSpec {
            channels: 2,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for (index, sample) in left.iter().enumerate() {
            let value = (sample * 32767.0) as i16;
            writer.write_sample(value).unwrap();
            writer.write_sample(value / 2 + (index % 7) as i16).unwrap();
        }
        writer.finalize().unwrap();
        let mut best = f64::MAX;
        let mut total = 0.0;
        let runs = 20;
        for _ in 0..runs {
            let start = std::time::Instant::now();
            prepare_file(&path).unwrap();
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            best = best.min(elapsed);
            total += elapsed;
        }
        println!(
            "prepare_file 10 s stereo 44.1 kHz: best {best:.2} ms, mean {:.2} ms over {runs} runs",
            total / f64::from(runs)
        );
    }
}
