//! v3 §10 Phase 0 WAV import, copied originals, and project-owned PCM f32 proxies.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use float_core::{MediaAsset, MediaId, MediaStorageMode};
use rubato::{FftFixedIn, Resampler};
use symphonia::core::audio::sample::Sample;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use thiserror::Error;

const ORIGINAL_DIR: &str = "media/original";
const PROXY_DIR: &str = "media/proxy";
const RESAMPLE_CHUNK_FRAMES: usize = 1024;

/// Errors from the v3 §10 Phase 0 media Service.
#[derive(Debug, Error)]
pub enum MediaError {
    /// The input was not a RIFF/RF64 WAVE file.
    #[error("Phase 0 import supports WAV only: {0}")]
    UnsupportedFormat(PathBuf),
    /// The decoded stream did not contain a usable audio track.
    #[error("WAV contains no decodable audio track")]
    MissingAudioTrack,
    /// The decoded stream had no samples or invalid channel metadata.
    #[error("decoded WAV has invalid audio layout")]
    InvalidAudioLayout,
    /// A filesystem operation failed.
    #[error("{operation} failed for {path}: {source}")]
    Io {
        /// Operation being attempted.
        operation: &'static str,
        /// Path involved in the failure.
        path: PathBuf,
        /// Operating-system error.
        #[source]
        source: std::io::Error,
    },
    /// Symphonia could not probe or decode the WAV.
    #[error("WAV decode failed: {0}")]
    Decode(String),
    /// Rubato could not construct or run the sample-rate converter.
    #[error("sample-rate conversion failed: {0}")]
    Resample(String),
    /// The f32 WAV proxy could not be encoded.
    #[error("proxy WAV encode failed: {0}")]
    ProxyEncode(String),
}

/// v3 §10 / Phase 0 playback buffer loaded entirely before RT processing.
///
/// This memory-resident representation is an explicit Phase 0 simplification.
/// mmap and read-ahead streaming remain Phase 1 work.
#[derive(Clone, Debug)]
pub struct MediaBuffer {
    samples: Arc<[f32]>,
    channels: u16,
    sample_rate: u32,
}

impl MediaBuffer {
    /// Creates a validated interleaved f32 playback buffer.
    pub fn new(
        samples: impl Into<Arc<[f32]>>,
        channels: u16,
        sample_rate: u32,
    ) -> Result<Self, MediaError> {
        let samples = samples.into();
        if channels == 0
            || sample_rate == 0
            || samples.is_empty()
            || samples.len() % usize::from(channels) != 0
        {
            return Err(MediaError::InvalidAudioLayout);
        }
        Ok(Self {
            samples,
            channels,
            sample_rate,
        })
    }

    /// Returns channel-interleaved normalized f32 samples.
    pub fn samples(&self) -> &[f32] {
        &self.samples
    }

    /// Clones the shared sample allocation for direct embedding in a compiled graph.
    pub fn shared_samples(&self) -> Arc<[f32]> {
        Arc::clone(&self.samples)
    }

    /// Returns the channel count stored in the proxy.
    pub const fn channels(&self) -> u16 {
        self.channels
    }

    /// Returns the proxy sample rate.
    pub const fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Returns the number of sample frames.
    pub fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.channels)
    }
}

/// Result of one v3 §10 WAV import.
#[derive(Clone, Debug)]
pub struct ImportedMedia {
    asset: MediaAsset,
    buffer: MediaBuffer,
    original_path: PathBuf,
    proxy_path: PathBuf,
    source_sample_rate: u32,
}

impl ImportedMedia {
    /// Returns the pure Core record to register through `AddMediaAsset`.
    pub const fn asset(&self) -> &MediaAsset {
        &self.asset
    }

    /// Returns the memory-resident Phase 0 playback proxy.
    pub const fn buffer(&self) -> &MediaBuffer {
        &self.buffer
    }

    /// Returns the copied original path.
    pub fn original_path(&self) -> &Path {
        &self.original_path
    }

    /// Returns the generated PCM f32 WAV proxy path.
    pub fn proxy_path(&self) -> &Path {
        &self.proxy_path
    }

    /// Returns the decoded source sample rate before optional SRC.
    pub const fn source_sample_rate(&self) -> u32 {
        self.source_sample_rate
    }
}

/// v3 §10 Service-side WAV importer. All file I/O remains outside RT and Float Core.
#[derive(Clone, Debug)]
pub struct MediaImportService {
    project_dir: PathBuf,
    project_sample_rate: u32,
}

impl MediaImportService {
    /// Creates an importer rooted at one directory-form project.
    pub fn new(project_dir: impl Into<PathBuf>, project_sample_rate: u32) -> Self {
        Self {
            project_dir: project_dir.into(),
            project_sample_rate,
        }
    }

    /// Copies one WAV original, hashes it, creates a project-rate f32 proxy, and loads it.
    pub fn import_wav(
        &self,
        source: impl AsRef<Path>,
        media_id: MediaId,
    ) -> Result<ImportedMedia, MediaError> {
        let source = source.as_ref();
        let original_bytes = read(source)?;
        if !is_wave_file(&original_bytes) {
            return Err(MediaError::UnsupportedFormat(source.to_path_buf()));
        }

        let hash = blake3::hash(&original_bytes).to_hex().to_string();
        let original_relative = PathBuf::from(ORIGINAL_DIR).join(format!("{hash}.wav"));
        let proxy_relative =
            PathBuf::from(PROXY_DIR).join(format!("{hash}-{}.wav", self.project_sample_rate));
        let original_path = self.project_dir.join(&original_relative);
        let proxy_path = self.project_dir.join(&proxy_relative);

        create_parent(&original_path)?;
        create_parent(&proxy_path)?;
        write(&original_path, &original_bytes)?;

        let decoded = decode_wav(original_bytes)?;
        let source_sample_rate = decoded.sample_rate;
        let samples = if source_sample_rate == self.project_sample_rate {
            decoded.samples
        } else {
            resample_interleaved(
                &decoded.samples,
                decoded.channels,
                source_sample_rate,
                self.project_sample_rate,
            )?
        };

        write_f32_wave(
            &proxy_path,
            &samples,
            decoded.channels,
            self.project_sample_rate,
        )?;
        let buffer = MediaBuffer::new(
            Arc::<[f32]>::from(samples),
            decoded.channels,
            self.project_sample_rate,
        )?;
        let asset = MediaAsset::new(
            media_id,
            Some(path_ref(&original_relative)),
            path_ref(&proxy_relative),
            hash,
            MediaStorageMode::CopiedOriginal,
        );

        Ok(ImportedMedia {
            asset,
            buffer,
            original_path,
            proxy_path,
            source_sample_rate,
        })
    }
}

/// v3 §10 / Phase 0: loads an existing project-owned WAV proxy into playback memory.
pub fn load_wav_buffer(path: impl AsRef<Path>) -> Result<MediaBuffer, MediaError> {
    let decoded = decode_wav(read(path.as_ref())?)?;
    MediaBuffer::new(
        Arc::<[f32]>::from(decoded.samples),
        decoded.channels,
        decoded.sample_rate,
    )
}

struct DecodedAudio {
    samples: Vec<f32>,
    channels: u16,
    sample_rate: u32,
}

fn decode_wav(bytes: Vec<u8>) -> Result<DecodedAudio, MediaError> {
    let stream = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("wav");
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(decode_error)?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or(MediaError::MissingAudioTrack)?;
    let codec_params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or(MediaError::MissingAudioTrack)?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(codec_params, &AudioDecoderOptions::default())
        .map_err(decode_error)?;
    let track_id = track.id;
    let mut samples = Vec::new();
    let mut channels = None;
    let mut sample_rate = None;

    while let Some(packet) = format.next_packet().map_err(decode_error)? {
        if packet.track_id != track_id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(audio) => {
                let spec = audio.spec();
                let packet_channels = u16::try_from(spec.channels().count())
                    .map_err(|_| MediaError::InvalidAudioLayout)?;
                if channels.is_some_and(|value| value != packet_channels)
                    || sample_rate.is_some_and(|value| value != spec.rate())
                {
                    return Err(MediaError::InvalidAudioLayout);
                }
                channels = Some(packet_channels);
                sample_rate = Some(spec.rate());
                let old_len = samples.len();
                samples.resize(old_len + audio.samples_interleaved(), f32::MID);
                audio.copy_to_slice_interleaved(&mut samples[old_len..]);
            }
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(error) => return Err(decode_error(error)),
        }
    }

    let channels = channels.ok_or(MediaError::InvalidAudioLayout)?;
    let sample_rate = sample_rate.ok_or(MediaError::InvalidAudioLayout)?;
    if samples.is_empty() || samples.len() % usize::from(channels) != 0 {
        return Err(MediaError::InvalidAudioLayout);
    }
    Ok(DecodedAudio {
        samples,
        channels,
        sample_rate,
    })
}

fn resample_interleaved(
    samples: &[f32],
    channels: u16,
    source_rate: u32,
    target_rate: u32,
) -> Result<Vec<f32>, MediaError> {
    let channel_count = usize::from(channels);
    let input_frames = samples.len() / channel_count;
    let mut planar = vec![Vec::with_capacity(input_frames); channel_count];
    for frame in samples.chunks_exact(channel_count) {
        for (channel, sample) in frame.iter().enumerate() {
            planar[channel].push(*sample);
        }
    }

    let mut resampler = FftFixedIn::<f32>::new(
        source_rate as usize,
        target_rate as usize,
        RESAMPLE_CHUNK_FRAMES,
        2,
        channel_count,
    )
    .map_err(|error| MediaError::Resample(error.to_string()))?;
    let delay = resampler.output_delay();
    let expected_frames =
        ((input_frames as u128 * u128::from(target_rate)) / u128::from(source_rate)) as usize;
    let mut output = vec![Vec::<f32>::new(); channel_count];
    let mut remaining: Vec<&[f32]> = planar.iter().map(Vec::as_slice).collect();
    let mut work = resampler.output_buffer_allocate(true);

    while remaining[0].len() >= resampler.input_frames_next() {
        let (used, produced) = resampler
            .process_into_buffer(&remaining, &mut work, None)
            .map_err(|error| MediaError::Resample(error.to_string()))?;
        append_planar(&mut output, &work, produced);
        for channel in &mut remaining {
            *channel = &channel[used..];
        }
    }
    if !remaining[0].is_empty() {
        let (_, produced) = resampler
            .process_partial_into_buffer(Some(&remaining), &mut work, None)
            .map_err(|error| MediaError::Resample(error.to_string()))?;
        append_planar(&mut output, &work, produced);
    }
    while output[0].len() < delay.saturating_add(expected_frames) {
        let (_, produced) = resampler
            .process_partial_into_buffer::<&[f32], Vec<f32>>(None, &mut work, None)
            .map_err(|error| MediaError::Resample(error.to_string()))?;
        if produced == 0 {
            break;
        }
        append_planar(&mut output, &work, produced);
    }
    if output[0].len() < delay.saturating_add(expected_frames) {
        return Err(MediaError::Resample(
            "resampler produced fewer frames than expected".to_owned(),
        ));
    }

    let mut interleaved = Vec::with_capacity(expected_frames.saturating_mul(channel_count));
    for frame in delay..delay.saturating_add(expected_frames) {
        for channel in &output {
            interleaved.push(channel[frame]);
        }
    }
    Ok(interleaved)
}

fn append_planar(output: &mut [Vec<f32>], work: &[Vec<f32>], frames: usize) {
    for (destination, source) in output.iter_mut().zip(work) {
        destination.extend_from_slice(&source[..frames]);
    }
}

fn write_f32_wave(
    path: &Path,
    samples: &[f32],
    channels: u16,
    sample_rate: u32,
) -> Result<(), MediaError> {
    let spec = hound::WavSpec {
        channels,
        sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec)
        .map_err(|error| MediaError::ProxyEncode(error.to_string()))?;
    for sample in samples {
        writer
            .write_sample(*sample)
            .map_err(|error| MediaError::ProxyEncode(error.to_string()))?;
    }
    writer
        .finalize()
        .map_err(|error| MediaError::ProxyEncode(error.to_string()))
}

fn is_wave_file(bytes: &[u8]) -> bool {
    bytes.len() >= 12
        && (&bytes[..4] == b"RIFF" || &bytes[..4] == b"RF64")
        && &bytes[8..12] == b"WAVE"
}

fn path_ref(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn decode_error(error: SymphoniaError) -> MediaError {
    MediaError::Decode(error.to_string())
}

fn read(path: &Path) -> Result<Vec<u8>, MediaError> {
    fs::read(path).map_err(|source| MediaError::Io {
        operation: "read source media",
        path: path.to_path_buf(),
        source,
    })
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), MediaError> {
    fs::write(path, bytes).map_err(|source| MediaError::Io {
        operation: "write copied original",
        path: path.to_path_buf(),
        source,
    })
}

fn create_parent(path: &Path) -> Result<(), MediaError> {
    let parent = path.parent().ok_or_else(|| MediaError::Io {
        operation: "resolve media directory",
        path: path.to_path_buf(),
        source: std::io::Error::other("path has no parent"),
    })?;
    fs::create_dir_all(parent).map_err(|source| MediaError::Io {
        operation: "create media directory",
        path: parent.to_path_buf(),
        source,
    })
}
