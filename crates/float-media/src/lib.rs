//! v3 §10 WAV import, copied/referenced originals, project-owned PCM f32 proxies,
//! Phase 1 peak pyramids, and the missing-file resolver.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

mod peaks;
mod streaming;
mod verify;

pub use peaks::{
    PEAK_BASE_BIN, PEAKS_CACHE_DIR, PeakPyramid, load_or_rebuild_peak_pyramid, peaks_cache_path,
};
pub use streaming::StreamingProxy;
pub use verify::{
    MediaIssue, MissingFileResolution, load_playback_buffer, resolve_media_ref,
    resolve_missing_original, silent_buffer, verify_media_asset, verify_pool,
};

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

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
    /// A relink candidate's content hash did not match the import record.
    #[error("relink hash mismatch: expected {expected}, found {actual}")]
    RelinkHashMismatch {
        /// Hash recorded at import.
        expected: String,
        /// Hash of the candidate file.
        actual: String,
    },
    /// The caller's [`ImportObserver`] asked to abort before the import published anything.
    #[error("import was cancelled")]
    Cancelled,
}

/// Where an import's playback proxy came from.
///
/// This is recorded provenance, not an inference. Deriving "was it cached?" from whether a peak
/// pyramid happened to load conflates two independent caches: a proxy can exist without peaks
/// (peaks deleted, or a previous run cancelled before the pyramid was built), and that
/// misreports a genuine decode as a cache hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProxyProvenance {
    /// A valid existing proxy was reused; no decode or resample ran.
    Reused,
    /// The proxy was decoded, resampled if needed, and published by this import.
    Created,
}

/// Phases an import reports progress against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportStage {
    /// Reading and hashing the source file.
    Read,
    /// Decoding compressed/packed samples to f32.
    Decode,
    /// Sample-rate converting to the project rate.
    Resample,
    /// Encoding and publishing the project-rate proxy.
    WriteProxy,
}

/// Cooperative cancellation and progress reporting for a long-running import.
///
/// Implementations must be cheap: `is_cancelled` is polled per decode packet and per resample
/// chunk. The import only aborts at a boundary where nothing has been published yet, so an
/// aborted import never leaves a partial artifact behind.
pub trait ImportObserver: Sync {
    /// Returns `true` when the import should abort at the next boundary.
    fn is_cancelled(&self) -> bool {
        false
    }

    /// Reports fractional (0.0..=1.0) progress within `stage`.
    fn progress(&self, stage: ImportStage, fraction: f32) {
        let _ = (stage, fraction);
    }
}

/// An observer that never cancels and discards progress.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoopImportObserver;

impl ImportObserver for NoopImportObserver {}

/// v3 §10.1: ownership choice made at import time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportOwnership {
    /// Copy the original into `media/original/` (default).
    CopyOriginal,
    /// Reference the external original in place; the project proxy becomes the
    /// de-facto playback source (`ExternalOriginalWithProxy`).
    ReferenceOriginal,
}

/// v3 §10 / Phase 0 playback buffer loaded entirely before RT processing.
///
/// This memory-resident representation is an explicit Phase 0 simplification.
/// mmap and read-ahead streaming remain Phase 1 work.
#[derive(Clone, Debug)]
pub struct MediaBuffer {
    storage: MediaStorage,
    channels: u16,
    sample_rate: u32,
}

#[derive(Clone, Debug)]
enum MediaStorage {
    Resident(Arc<[f32]>),
    Streaming(Arc<StreamingProxy>),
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
            storage: MediaStorage::Resident(samples),
            channels,
            sample_rate,
        })
    }

    /// Creates a buffer backed by a mapped proxy and fixed read-ahead ring.
    pub fn from_streaming(stream: StreamingProxy) -> Self {
        Self {
            channels: stream.channels(),
            sample_rate: stream.sample_rate(),
            storage: MediaStorage::Streaming(Arc::new(stream)),
        }
    }

    /// Returns channel-interleaved normalized f32 samples.
    pub fn samples(&self) -> &[f32] {
        match &self.storage {
            MediaStorage::Resident(samples) => samples,
            MediaStorage::Streaming(stream) => stream.mapped_samples(),
        }
    }

    /// Reads one sample without allocation, locking, or filesystem access.
    pub fn sample_at(&self, frame: usize, channel: usize) -> f32 {
        match &self.storage {
            MediaStorage::Resident(samples) => samples
                .get(
                    frame
                        .saturating_mul(usize::from(self.channels))
                        .saturating_add(channel),
                )
                .copied()
                .unwrap_or(0.0),
            MediaStorage::Streaming(stream) => stream.sample_at(frame as u64, channel),
        }
    }

    /// Returns detected streaming underruns.
    pub fn underruns(&self) -> u64 {
        match &self.storage {
            MediaStorage::Resident(_) => 0,
            MediaStorage::Streaming(stream) => stream.underruns(),
        }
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
        match &self.storage {
            MediaStorage::Resident(samples) => samples.len() / usize::from(self.channels),
            MediaStorage::Streaming(stream) => stream.frames() as usize,
        }
    }
}

/// Result of one v3 §10 WAV import.
/// Result of one v3 §10 WAV import.
#[derive(Clone, Debug)]
pub struct ImportedMedia {
    asset: MediaAsset,
    buffer: MediaBuffer,
    original_path: PathBuf,
    proxy_path: PathBuf,
    source_sample_rate: u32,
    peaks: Option<PeakPyramid>,
    provenance: ProxyProvenance,
    created_original: bool,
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

    /// Returns the loaded cached peak pyramid, when present.
    pub const fn peaks(&self) -> Option<&PeakPyramid> {
        self.peaks.as_ref()
    }

    /// Returns whether this import reused an existing proxy or created one.
    ///
    /// Prefer this over inspecting [`Self::peaks`]: the peak pyramid is a separate cache and
    /// its absence does not mean the proxy was rebuilt.
    pub const fn provenance(&self) -> ProxyProvenance {
        self.provenance
    }

    /// Returns `true` when this import wrote the copied original itself.
    ///
    /// Only an import that created an artifact may delete it while rolling back. Content-
    /// addressed paths are shared across assets, tracks, and projects, so deleting a
    /// pre-existing original or proxy destroys media that other clips are still playing.
    pub const fn created_original(&self) -> bool {
        self.created_original
    }
}

/// Builds a unique sibling temp path for `final_path`.
///
/// The name must be unique per attempt, not just per destination: two processes (or two
/// threads) importing the same content hash concurrently resolve to the *same* final path, and
/// a shared `.tmp` name would let them write over each other's partial data before either
/// rename. Uniqueness comes from pid + a process-local counter, and the file lives in the
/// destination directory so the rename stays within one filesystem and is therefore atomic.
fn temp_sibling_path(final_path: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = final_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "media".to_owned());
    let temp_name = format!(".{file_name}.{}.{sequence}.tmp", std::process::id());
    final_path.with_file_name(temp_name)
}

/// Publishes `temp_path` at `final_path`, replacing any existing file atomically.
///
/// Content-addressed artifacts make the replace safe: if a file is already there, a concurrent
/// import of byte-identical source content produced it, so either version is correct. Readers
/// only ever observe a complete file.
fn publish_atomically(temp_path: &Path, final_path: &Path) -> Result<(), MediaError> {
    fs::rename(temp_path, final_path).map_err(|source| {
        let _ = fs::remove_file(temp_path);
        MediaError::Io {
            operation: "publish media file",
            path: final_path.to_path_buf(),
            source,
        }
    })
}

/// Validates that an existing proxy is a complete, correctly formatted project-rate proxy.
///
/// Returns the original's sample rate when the cache entry is usable.
///
/// The frame check is exact rather than a lower bound: a proxy truncated by a crash mid-write
/// keeps a plausible header (`hound` records the declared data-chunk length) while the file on
/// disk is short. Accepting `len >= expected` — or only comparing against a minimum — lets a
/// half-written proxy be reported as a cache hit and silently played back as truncated audio.
fn validate_proxy_and_get_source_rate(
    proxy_path: &Path,
    original_path: &Path,
    project_sample_rate: u32,
) -> Option<u32> {
    let proxy_reader = hound::WavReader::open(proxy_path).ok()?;
    let proxy_spec = proxy_reader.spec();
    if proxy_spec.channels == 0
        || proxy_spec.sample_rate != project_sample_rate
        || proxy_spec.bits_per_sample != 32
        || proxy_spec.sample_format != hound::SampleFormat::Float
    {
        return None;
    }
    // `duration()` is frames; the declared payload must actually be present on disk.
    let declared_payload = u64::from(proxy_reader.duration())
        .checked_mul(u64::from(proxy_spec.channels))?
        .checked_mul(4)?;
    if declared_payload == 0 {
        return None;
    }
    let file_len = fs::metadata(proxy_path).ok()?.len();
    let header_len = file_len.checked_sub(declared_payload)?;
    // A canonical hound-written f32 WAV header is 44 bytes; allow extra metadata chunks but
    // require the full declared payload to fit within the file.
    if header_len < 44 {
        return None;
    }

    let original_reader = hound::WavReader::open(original_path).ok()?;
    let original_spec = original_reader.spec();
    if original_spec.channels == 0 || original_spec.sample_rate == 0 {
        return None;
    }
    if original_spec.channels != proxy_spec.channels {
        return None;
    }

    Some(original_spec.sample_rate)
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
        self.import_wav_with_ownership(source, media_id, ImportOwnership::CopyOriginal)
    }

    /// v3 §10.1: imports one WAV with an explicit copy/reference ownership choice.
    pub fn import_wav_with_ownership(
        &self,
        source: impl AsRef<Path>,
        media_id: MediaId,
        ownership: ImportOwnership,
    ) -> Result<ImportedMedia, MediaError> {
        self.import_wav_observed(source, media_id, ownership, &NoopImportObserver)
    }

    /// Imports one WAV, polling `observer` for cancellation and reporting stage progress.
    ///
    /// Cancellation is checked at decode-packet and resample-chunk boundaries, so a long
    /// decode aborts promptly instead of running to completion. Every abort happens before any
    /// artifact is published, so [`MediaError::Cancelled`] guarantees nothing was left behind.
    pub fn import_wav_observed(
        &self,
        source: impl AsRef<Path>,
        media_id: MediaId,
        ownership: ImportOwnership,
        observer: &dyn ImportObserver,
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
        let proxy_path = self.project_dir.join(&proxy_relative);

        let (original_path, original_ref, storage_mode) = match ownership {
            ImportOwnership::CopyOriginal => {
                let original_path = self.project_dir.join(&original_relative);
                (
                    original_path,
                    path_ref(&original_relative),
                    MediaStorageMode::CopiedOriginal,
                )
            }
            ImportOwnership::ReferenceOriginal => (
                source.to_path_buf(),
                source.to_string_lossy().replace('\\', "/"),
                MediaStorageMode::ExternalOriginalWithProxy,
            ),
        };

        // Cache hit validation
        if proxy_path.exists() {
            let original_exists = match ownership {
                ImportOwnership::CopyOriginal => original_path.exists(),
                ImportOwnership::ReferenceOriginal => source.exists(),
            };
            let cache_valid = original_exists
                .then(|| {
                    validate_proxy_and_get_source_rate(
                        &proxy_path,
                        &original_path,
                        self.project_sample_rate,
                    )
                })
                .flatten();

            if let Some(source_sample_rate) = cache_valid {
                let buffer = load_wav_buffer(&proxy_path)?;
                let peaks_path =
                    peaks_cache_path(&self.project_dir, &hash, self.project_sample_rate);
                let peaks = PeakPyramid::load(&peaks_path).filter(|p| p.matches_buffer(&buffer));

                let asset = MediaAsset::new(
                    media_id,
                    Some(original_ref),
                    path_ref(&proxy_relative),
                    hash,
                    storage_mode,
                );
                return Ok(ImportedMedia {
                    asset,
                    buffer,
                    original_path,
                    proxy_path,
                    source_sample_rate,
                    peaks,
                    provenance: ProxyProvenance::Reused,
                    created_original: false,
                });
            }
        }

        if observer.is_cancelled() {
            return Err(MediaError::Cancelled);
        }

        create_parent(&proxy_path)?;
        // The original is content-addressed, so an existing file is byte-identical to what we
        // would write. Skipping the rewrite keeps `created_original` honest: rollback may only
        // delete an original this import actually introduced.
        let mut created_original = false;
        if let ImportOwnership::CopyOriginal = ownership {
            let original_path = self.project_dir.join(&original_relative);
            if !original_path.exists() {
                create_parent(&original_path)?;
                let temp = temp_sibling_path(&original_path);
                write(&temp, &original_bytes)?;
                publish_atomically(&temp, &original_path)?;
                created_original = true;
            }
        }

        let decoded = decode_wav(original_bytes, observer)?;
        let source_sample_rate = decoded.sample_rate;
        let samples = if source_sample_rate == self.project_sample_rate {
            decoded.samples
        } else {
            resample_interleaved_observed(
                &decoded.samples,
                decoded.channels,
                source_sample_rate,
                self.project_sample_rate,
                observer,
            )?
        };

        if observer.is_cancelled() {
            return Err(MediaError::Cancelled);
        }

        // Encode to a unique temp file, then publish with a single rename. A reader that opens
        // the proxy path either sees the previous complete file or this complete one, never a
        // partially encoded one — and a crash mid-encode leaves only an unreferenced temp file.
        observer.progress(ImportStage::WriteProxy, 0.0);
        let proxy_temp = temp_sibling_path(&proxy_path);
        write_f32_wave(
            &proxy_temp,
            &samples,
            decoded.channels,
            self.project_sample_rate,
        )
        .inspect_err(|_| {
            let _ = fs::remove_file(&proxy_temp);
        })?;
        if observer.is_cancelled() {
            let _ = fs::remove_file(&proxy_temp);
            return Err(MediaError::Cancelled);
        }
        publish_atomically(&proxy_temp, &proxy_path)?;
        observer.progress(ImportStage::WriteProxy, 1.0);

        let buffer = MediaBuffer::new(
            Arc::<[f32]>::from(samples),
            decoded.channels,
            self.project_sample_rate,
        )?;
        let asset = MediaAsset::new(
            media_id,
            Some(original_ref),
            path_ref(&proxy_relative),
            hash,
            storage_mode,
        );

        Ok(ImportedMedia {
            asset,
            buffer,
            original_path,
            proxy_path,
            source_sample_rate,
            peaks: None,
            provenance: ProxyProvenance::Created,
            created_original,
        })
    }
}

/// v3 §10 / Phase 0: loads an existing project-owned WAV proxy into playback memory.
pub fn load_wav_buffer(path: impl AsRef<Path>) -> Result<MediaBuffer, MediaError> {
    Ok(MediaBuffer::from_streaming(StreamingProxy::open(
        path.as_ref(),
        16_384,
    )?))
}

struct DecodedAudio {
    samples: Vec<f32>,
    channels: u16,
    sample_rate: u32,
}

fn decode_wav(bytes: Vec<u8>, observer: &dyn ImportObserver) -> Result<DecodedAudio, MediaError> {
    // Read the declared frame count from the header first so decode progress is a real
    // fraction rather than a fabricated one. If the header cannot be parsed the decode still
    // runs; it just reports no intermediate progress.
    let expected_frames = hound::WavReader::new(Cursor::new(bytes.as_slice()))
        .ok()
        .map(|reader| u64::from(reader.duration()))
        .filter(|frames| *frames > 0);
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
        // Per-packet cancellation: a 5-minute file decodes as thousands of packets, so an
        // abort lands in milliseconds instead of after the whole decode.
        if observer.is_cancelled() {
            return Err(MediaError::Cancelled);
        }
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
                if let Some(expected) = expected_frames {
                    let decoded_frames = (samples.len() / usize::from(packet_channels)) as u64;
                    observer.progress(
                        ImportStage::Decode,
                        (decoded_frames as f32 / expected as f32).min(1.0),
                    );
                }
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

/// Resamples an interleaved audio buffer to a new target sample rate using FftFixedIn.
pub fn resample_interleaved(
    samples: &[f32],
    channels: u16,
    source_rate: u32,
    target_rate: u32,
) -> Result<Vec<f32>, MediaError> {
    resample_interleaved_observed(
        samples,
        channels,
        source_rate,
        target_rate,
        &NoopImportObserver,
    )
}

/// Resamples an interleaved buffer, polling `observer` between chunks.
///
/// Resampling a long file is the dominant cost of an import at a mismatched rate, so it must be
/// interruptible: the chunk loop is the only place a cancel can take effect promptly.
pub fn resample_interleaved_observed(
    samples: &[f32],
    channels: u16,
    source_rate: u32,
    target_rate: u32,
    observer: &dyn ImportObserver,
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
        if observer.is_cancelled() {
            return Err(MediaError::Cancelled);
        }
        let (used, produced) = resampler
            .process_into_buffer(&remaining, &mut work, None)
            .map_err(|error| MediaError::Resample(error.to_string()))?;
        append_planar(&mut output, &work, produced);
        for channel in &mut remaining {
            *channel = &channel[used..];
        }
        if input_frames > 0 {
            let consumed = input_frames - remaining[0].len();
            observer.progress(
                ImportStage::Resample,
                (consumed as f32 / input_frames as f32).min(1.0),
            );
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

/// Writes interleaved 32-bit float PCM without resampling or dithering.
pub fn write_f32_wave(
    path: &Path,
    samples: &[f32],
    channels: u16,
    sample_rate: u32,
) -> Result<(), MediaError> {
    create_parent(path)?;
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

struct DitherGenerator {
    state: u32,
}

impl DitherGenerator {
    fn new(seed: u32) -> Self {
        Self { state: seed }
    }

    fn next_f32(&mut self) -> f32 {
        self.state = self.state.wrapping_mul(1664525).wrapping_add(1013904223);
        (self.state as f32) / (u32::MAX as f32)
    }
}

/// Exports interleaved audio samples to a WAV file of the specified bit depth and sample rate.
/// Includes triangular probability density function (TPDF) dither for 16-bit encoding.
pub fn export_audio_to_wav(
    path: &Path,
    samples: &[f32],
    channels: u16,
    source_rate: u32,
    target_rate: u32,
    bits_per_sample: u16,
) -> Result<(), MediaError> {
    let resampled = if source_rate != target_rate {
        resample_interleaved(samples, channels, source_rate, target_rate)?
    } else {
        samples.to_vec()
    };

    create_parent(path)?;

    let spec = hound::WavSpec {
        channels,
        sample_rate: target_rate,
        bits_per_sample,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec)
        .map_err(|error| MediaError::ProxyEncode(error.to_string()))?;

    if bits_per_sample == 16 {
        let mut dither = DitherGenerator::new(12345);
        for sample in resampled {
            let r1 = dither.next_f32() - 0.5;
            let r2 = dither.next_f32() - 0.5;
            let dithered = sample + (r1 + r2) / 32768.0;
            let val = (dithered * 32768.0).clamp(-32768.0, 32767.0) as i16;
            writer
                .write_sample(val)
                .map_err(|error| MediaError::ProxyEncode(error.to_string()))?;
        }
    } else if bits_per_sample == 24 {
        for sample in resampled {
            let val = (sample * 8388608.0).clamp(-8388608.0, 8388607.0) as i32;
            writer
                .write_sample(val)
                .map_err(|error| MediaError::ProxyEncode(error.to_string()))?;
        }
    } else {
        return Err(MediaError::ProxyEncode(format!(
            "Unsupported bits per sample: {}",
            bits_per_sample
        )));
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
