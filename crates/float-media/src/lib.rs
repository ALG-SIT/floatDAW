//! v3 §10 WAV import, copied/referenced originals, project-owned PCM f32 proxies,
//! Phase 1 peak pyramids, and the missing-file resolver.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

mod mp4_edit;
mod peaks;
mod streaming;
mod verify;

pub use peaks::{
    PEAK_BASE_BIN, PEAKS_CACHE_DIR, PeakPyramid, load_or_rebuild_peak_pyramid, peaks_cache_path,
};
pub use streaming::{StreamingCursor, StreamingProxy};
pub use verify::{
    MediaIssue, MissingFileResolution, load_playback_buffer, resolve_media_ref,
    resolve_missing_original, silent_buffer, verify_media_asset, verify_pool,
};

use std::collections::HashMap;
use std::fs;
use std::io::Cursor;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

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
    /// The input extension is not one of the supported audio containers.
    #[error("unsupported audio format: {0}")]
    UnsupportedFormat(PathBuf),
    /// The decoded stream did not contain a usable audio track.
    #[error("audio file contains no decodable audio track")]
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
    /// The requested export format needs an external encoder that is unavailable.
    #[error("bundled FFmpeg is unavailable for {format} export; reinstall Float DAW or choose WAV")]
    ExportEncoderUnavailable {
        /// Output format name.
        format: String,
    },
    /// The output extension does not name a supported audio export format.
    #[error("unsupported export format '{extension}'; choose WAV, FLAC, MP3, M4A, or AAC")]
    UnsupportedExportFormat {
        /// Lowercase unsupported extension.
        extension: String,
    },
    /// The external audio encoder failed while writing or finalizing the output.
    #[error("audio export encoder failed: {0}")]
    ExportEncode(String),
    /// A proxy needs recovery, but no original media is available to rebuild it.
    #[error("proxy cannot be recovered because its original is unavailable: {proxy_path}")]
    ProxyRecoveryUnavailable {
        /// Proxy path that failed validation.
        proxy_path: PathBuf,
    },
    /// A recovery source does not match the source hash recorded in the project.
    #[error("proxy recovery source hash mismatch: expected {expected}, found {actual}")]
    ProxyRecoveryHashMismatch {
        /// Hash recorded when the media was imported.
        expected: String,
        /// Hash of the candidate original file.
        actual: String,
    },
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

/// Per-clip playback reader with independent streaming read-ahead state.
#[derive(Clone, Debug)]
pub struct MediaCursor {
    buffer: MediaBuffer,
    streaming: Option<StreamingCursor>,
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

    /// Checks whether two buffers refer to the same immutable source storage.
    pub fn shares_storage_with(&self, other: &Self) -> bool {
        match (&self.storage, &other.storage) {
            (MediaStorage::Resident(left), MediaStorage::Resident(right)) => {
                Arc::ptr_eq(left, right)
            }
            (MediaStorage::Streaming(left), MediaStorage::Streaming(right)) => {
                Arc::ptr_eq(left, right)
            }
            _ => false,
        }
    }

    /// Creates a playback cursor for one clip.
    pub fn cursor(&self, initial_frame: usize, reversed: bool) -> Result<MediaCursor, MediaError> {
        let streaming = match &self.storage {
            MediaStorage::Resident(_) => None,
            MediaStorage::Streaming(stream) => Some(stream.cursor(initial_frame as u64, reversed)?),
        };
        Ok(MediaCursor {
            buffer: self.clone(),
            streaming,
        })
    }

    /// Returns whether every sample is already in memory.
    ///
    /// ADR-0090: a sampling instrument may only play a resident buffer, because
    /// a streaming proxy can under-run inside the audio callback.
    pub const fn is_resident(&self) -> bool {
        matches!(self.storage, MediaStorage::Resident(_))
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

impl MediaCursor {
    /// Reads one sample without locking or allocating.
    pub fn sample_at(&self, frame: usize, channel: usize) -> f32 {
        self.streaming.as_ref().map_or_else(
            || self.buffer.sample_at(frame, channel),
            |cursor| cursor.sample_at(frame as u64, channel),
        )
    }
}

/// Names an imported asset after the file it came from.
///
/// The project stores media under content-addressed names, so the source file's
/// own name is the only human-readable one there will ever be; it is captured
/// here, at the one moment it is still known.
fn source_display_name(source: &Path) -> String {
    source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
        .to_owned()
}

/// Result of one v3 §10 audio import.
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
    artifact_lease: ArtifactLease,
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

    /// Keeps imported artifacts after a successful project commit.
    pub fn retain_artifacts(&self) {
        self.artifact_lease.retain();
    }
}

#[derive(Default)]
struct ArtifactUse {
    active: usize,
    created_by_attempt: bool,
    retained: bool,
    cleaning: bool,
    backing_up: bool,
    backup_path: Option<PathBuf>,
}

struct ArtifactRegistry {
    uses: Mutex<HashMap<PathBuf, ArtifactUse>>,
    changed: Condvar,
}

static ARTIFACT_USES: OnceLock<ArtifactRegistry> = OnceLock::new();

#[derive(Clone, Debug)]
struct ArtifactLease(Arc<ArtifactLeaseInner>);

#[derive(Debug)]
struct ArtifactLeaseInner {
    paths: Vec<PathBuf>,
    rollback_on_drop: bool,
    retained: std::sync::atomic::AtomicBool,
}

impl ArtifactLease {
    fn acquire(paths: Vec<PathBuf>, rollback_on_drop: bool) -> Self {
        let registry = ARTIFACT_USES.get_or_init(|| ArtifactRegistry {
            uses: Mutex::new(HashMap::new()),
            changed: Condvar::new(),
        });
        let mut paths = paths;
        paths.sort();
        paths.dedup();
        for path in &paths {
            let mut uses = registry
                .uses
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while uses
                .get(path)
                .is_some_and(|use_state| use_state.cleaning || use_state.backing_up)
            {
                uses = registry
                    .changed
                    .wait(uses)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            let use_state = uses.entry(path.clone()).or_default();
            use_state.active += 1;
            if !rollback_on_drop {
                use_state.retained = true;
            }
        }
        Self(Arc::new(ArtifactLeaseInner {
            paths,
            rollback_on_drop,
            retained: std::sync::atomic::AtomicBool::new(!rollback_on_drop),
        }))
    }

    fn mark_created(&self, path: &Path) {
        if let Some(registry) = ARTIFACT_USES.get()
            && let Ok(mut uses) = registry.uses.lock()
            && let Some(use_state) = uses.get_mut(path)
        {
            use_state.created_by_attempt = true;
        }
    }

    fn back_up_existing(&self, path: &Path) -> Result<(), MediaError> {
        let Some(registry) = ARTIFACT_USES.get() else {
            return Ok(());
        };
        let mut uses = registry
            .uses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while uses
            .get(path)
            .is_some_and(|use_state| use_state.cleaning || use_state.backing_up)
        {
            uses = registry
                .changed
                .wait(uses)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        let use_state = uses.entry(path.to_path_buf()).or_default();
        if use_state.backup_path.is_some() || use_state.created_by_attempt || use_state.retained {
            return Ok(());
        }
        use_state.backing_up = true;
        drop(uses);

        let backup_path = temp_sibling_path(path);
        let backed_up = path.exists();
        let backup_result = if backed_up {
            fs::copy(path, &backup_path).map(|_| ())
        } else {
            Ok(())
        };
        let mut uses = registry
            .uses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(use_state) = uses.get_mut(path) {
            use_state.backing_up = false;
            if backup_result.is_ok() && backed_up {
                use_state.backup_path = Some(backup_path.clone());
            }
        }
        registry.changed.notify_all();
        drop(uses);
        match backup_result {
            Ok(_) => Ok(()),
            Err(source) => {
                let _ = fs::remove_file(&backup_path);
                Err(MediaError::Io {
                    operation: "back up pre-existing media proxy",
                    path: path.to_path_buf(),
                    source,
                })
            }
        }
    }

    fn retain(&self) {
        if self.0.retained.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(registry) = ARTIFACT_USES.get()
            && let Ok(mut uses) = registry.uses.lock()
        {
            for path in &self.0.paths {
                if let Some(use_state) = uses.get_mut(path) {
                    use_state.retained = true;
                }
            }
        }
    }
}

impl Drop for ArtifactLeaseInner {
    fn drop(&mut self) {
        let Some(registry) = ARTIFACT_USES.get() else {
            return;
        };
        for path in &self.paths {
            let Ok(mut uses) = registry.uses.lock() else {
                return;
            };
            let Some(use_state) = uses.get_mut(path) else {
                continue;
            };
            use_state.active = use_state.active.saturating_sub(1);
            if use_state.active == 0 {
                let action = if let Some(backup_path) = use_state.backup_path.clone() {
                    if self.rollback_on_drop && !use_state.retained {
                        Some(ArtifactCleanup::Restore(backup_path))
                    } else {
                        Some(ArtifactCleanup::RemoveBackup(backup_path))
                    }
                } else if self.rollback_on_drop
                    && use_state.created_by_attempt
                    && !use_state.retained
                {
                    Some(ArtifactCleanup::RemoveArtifact)
                } else {
                    None
                };
                if let Some(action) = action {
                    use_state.cleaning = true;
                    drop(uses);
                    let cleanup_result = match &action {
                        ArtifactCleanup::Restore(backup_path) => restore_backup(backup_path, path),
                        ArtifactCleanup::RemoveBackup(backup_path) => fs::remove_file(backup_path),
                        ArtifactCleanup::RemoveArtifact => fs::remove_file(path),
                    };
                    let Ok(mut uses) = registry.uses.lock() else {
                        return;
                    };
                    if let Some(use_state) = uses.get_mut(path)
                        && use_state.cleaning
                    {
                        if matches!(action, ArtifactCleanup::Restore(_)) && cleanup_result.is_err()
                        {
                            // Preserve the recovery copy so a later lease can retry restoration.
                            use_state.cleaning = false;
                        } else {
                            uses.remove(path);
                        }
                    }
                    registry.changed.notify_all();
                } else {
                    uses.remove(path);
                }
            }
        }
    }
}

enum ArtifactCleanup {
    Restore(PathBuf),
    RemoveBackup(PathBuf),
    RemoveArtifact,
}

fn restore_backup(backup_path: &Path, artifact_path: &Path) -> std::io::Result<()> {
    match fs::rename(backup_path, artifact_path) {
        Ok(()) => Ok(()),
        Err(_rename_error) => {
            #[cfg(windows)]
            {
                fs::remove_file(artifact_path)?;
                fs::rename(backup_path, artifact_path)
            }
            #[cfg(not(windows))]
            {
                Err(_rename_error)
            }
        }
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

/// Publishes `temp_path` at `final_path` only if nothing exists there yet.
///
/// Returns `Ok(true)` when this call created `final_path` and `Ok(false)` when a file was already
/// present (the existing file is kept and `temp_path` is removed in both cases).
fn publish_if_absent(temp_path: &Path, final_path: &Path) -> Result<bool, MediaError> {
    publish_if_absent_with(temp_path, final_path, |from, to| fs::hard_link(from, to))
}

/// `publish_if_absent` with the hard-link step injected, so tests can simulate filesystems
/// (FAT/exFAT, some network shares) that do not support hard links.
///
/// When `link` fails for any reason other than `AlreadyExists`, the function falls back to
/// `rename_without_replacement`. Its error is returned only if the fallback also fails.
fn publish_if_absent_with(
    temp_path: &Path,
    final_path: &Path,
    link: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<bool, MediaError> {
    match link(temp_path, final_path) {
        Ok(()) => {
            let _ = fs::remove_file(temp_path);
            Ok(true)
        }
        Err(source) if source.kind() == std::io::ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(temp_path);
            Ok(false)
        }
        Err(_link_error) => match rename_without_replacement(temp_path, final_path) {
            Ok(created) => {
                let _ = fs::remove_file(temp_path);
                Ok(created)
            }
            Err(source) => {
                let _ = fs::remove_file(temp_path);
                Err(MediaError::Io {
                    operation: "publish media file without replacement",
                    path: final_path.to_path_buf(),
                    source,
                })
            }
        },
    }
}

/// Serializes the fallback publication within this process. Another process cannot open the
/// same project while this one holds its session lock.
static NO_LINK_PUBLISH: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Fallback for `publish_if_absent` on filesystems without hard links: checks for an existing
/// file and renames `temp_path` into place while holding a process-wide lock.
///
/// The rename is atomic, so a reader never sees a partly written file, and the lock keeps a
/// concurrent publisher of the same path from replacing a file created between the check and
/// the rename. Returns `Ok(false)` if `final_path` already exists.
fn rename_without_replacement(temp_path: &Path, final_path: &Path) -> std::io::Result<bool> {
    let _publishing = NO_LINK_PUBLISH
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if fs::symlink_metadata(final_path).is_ok() {
        return Ok(false);
    }
    fs::rename(temp_path, final_path)?;
    Ok(true)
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

    /// Imports one supported audio file, polling `observer` for cancellation and progress.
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
        self.import_wav_observed_with_rollback(source, media_id, ownership, observer, false)
    }

    /// Imports media whose newly published artifacts are rolled back unless retained.
    ///
    /// Use this for imports that will only become project-owned after a later revision-fenced
    /// commit. Concurrent imports lease the same content-addressed paths, so one failed attempt
    /// cannot remove artifacts still used by another attempt.
    pub fn import_wav_observed_revertible(
        &self,
        source: impl AsRef<Path>,
        media_id: MediaId,
        ownership: ImportOwnership,
        observer: &dyn ImportObserver,
    ) -> Result<ImportedMedia, MediaError> {
        self.import_wav_observed_with_rollback(source, media_id, ownership, observer, true)
    }

    fn import_wav_observed_with_rollback(
        &self,
        source: impl AsRef<Path>,
        media_id: MediaId,
        ownership: ImportOwnership,
        observer: &dyn ImportObserver,
        rollback_on_drop: bool,
    ) -> Result<ImportedMedia, MediaError> {
        let source = source.as_ref();
        let original_bytes = Arc::<[u8]>::from(read(source)?);
        let extension = source
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase)
            .filter(|value| {
                matches!(
                    value.as_str(),
                    "wav"
                        | "wave"
                        | "aif"
                        | "aiff"
                        | "flac"
                        | "mp3"
                        | "m4a"
                        | "mp4"
                        | "aac"
                        | "alac"
                )
            })
            .ok_or_else(|| MediaError::UnsupportedFormat(source.to_path_buf()))?;
        if original_bytes.is_empty() {
            return Err(MediaError::UnsupportedFormat(source.to_path_buf()));
        }

        let hash = blake3::hash(&original_bytes).to_hex().to_string();
        let original_relative = PathBuf::from(ORIGINAL_DIR).join(format!("{hash}.{extension}"));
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
        let artifact_lease = ArtifactLease::acquire(
            match ownership {
                ImportOwnership::CopyOriginal => vec![original_path.clone(), proxy_path.clone()],
                ImportOwnership::ReferenceOriginal => vec![proxy_path.clone()],
            },
            rollback_on_drop,
        );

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
                )
                .with_display_name(source_display_name(source));
                return Ok(ImportedMedia {
                    asset,
                    buffer,
                    original_path,
                    proxy_path,
                    source_sample_rate,
                    peaks,
                    provenance: ProxyProvenance::Reused,
                    created_original: false,
                    artifact_lease,
                });
            }
        }

        if observer.is_cancelled() {
            return Err(MediaError::Cancelled);
        }

        // Validate and decode before publishing the copied original. A corrupt supported-
        // extension file must fail without leaving durable project artifacts.
        let decoded = decode_audio(Arc::clone(&original_bytes), &extension, observer)?;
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
                created_original = if rollback_on_drop {
                    publish_if_absent(&temp, &original_path)?
                } else {
                    publish_atomically(&temp, &original_path)?;
                    true
                };
                if created_original {
                    artifact_lease.mark_created(&original_path);
                }
            }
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
        let created_proxy = if rollback_on_drop && proxy_path.exists() {
            if let Err(error) = artifact_lease.back_up_existing(&proxy_path) {
                let _ = fs::remove_file(&proxy_temp);
                return Err(error);
            }
            publish_atomically(&proxy_temp, &proxy_path)?;
            false
        } else if rollback_on_drop {
            publish_if_absent(&proxy_temp, &proxy_path)?
        } else {
            let created = !proxy_path.exists();
            publish_atomically(&proxy_temp, &proxy_path)?;
            created
        };
        if created_proxy {
            artifact_lease.mark_created(&proxy_path);
        }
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
        )
        .with_display_name(source_display_name(source));

        Ok(ImportedMedia {
            asset,
            buffer,
            original_path,
            proxy_path,
            source_sample_rate,
            peaks: None,
            provenance: ProxyProvenance::Created,
            created_original,
            artifact_lease,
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

/// Loads a WAV completely into memory for RT consumers that cannot tolerate a
/// streaming read-ahead miss, such as drum and sampler instrument voices.
pub fn load_resident_wav_buffer(path: impl AsRef<Path>) -> Result<MediaBuffer, MediaError> {
    let bytes = Arc::<[u8]>::from(read(path.as_ref())?);
    let decoded = decode_audio(bytes, "wav", &NoopImportObserver)?;
    MediaBuffer::new(decoded.samples, decoded.channels, decoded.sample_rate)
}

struct DecodedAudio {
    samples: Vec<f32>,
    channels: u16,
    sample_rate: u32,
}

fn decode_audio(
    bytes: Arc<[u8]>,
    extension: &str,
    observer: &dyn ImportObserver,
) -> Result<DecodedAudio, MediaError> {
    // Read the declared frame count from the header first so decode progress is a real
    // fraction rather than a fabricated one. If the header cannot be parsed the decode still
    // runs; it just reports no intermediate progress.
    let expected_frames = matches!(extension, "wav" | "wave")
        .then(|| hound::WavReader::new(Cursor::new(bytes.as_ref())).ok())
        .flatten()
        .map(|reader| u64::from(reader.duration()))
        .filter(|frames| *frames > 0);
    let container = Arc::clone(&bytes);
    let stream = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(extension);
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
    // Symphonia trims a delay it reports itself; only an unreported MP4 edit is ours.
    let container_reports_delay = track.delay.is_some();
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
    if matches!(extension, "m4a" | "mp4" | "aac")
        && !container_reports_delay
        && let Some(edit) = mp4_edit::audio_edit_range(&container, sample_rate)
    {
        trim_to_edit(&mut samples, usize::from(channels), edit);
    }
    if samples.is_empty() || samples.len() % usize::from(channels) != 0 {
        return Err(MediaError::InvalidAudioLayout);
    }
    Ok(DecodedAudio {
        samples,
        channels,
        sample_rate,
    })
}

/// Drops encoder priming and padding so the decoded audio covers exactly the edit's range.
fn trim_to_edit(samples: &mut Vec<f32>, channels: usize, edit: mp4_edit::EditRange) {
    let total = samples.len() / channels;
    let skip = usize::try_from(edit.skip).unwrap_or(usize::MAX).min(total);
    let keep = edit
        .frames
        .and_then(|frames| usize::try_from(frames).ok())
        .map_or(total - skip, |frames| frames.min(total - skip));
    if keep == 0 {
        return;
    }
    samples.drain(..skip * channels);
    samples.truncate(keep * channels);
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

/// Atomically writes interleaved 32-bit float PCM, replacing the destination only after the
/// complete WAV has been encoded in the same directory.
pub fn write_f32_wave_atomic(
    path: &Path,
    samples: &[f32],
    channels: u16,
    sample_rate: u32,
) -> Result<(), MediaError> {
    if channels == 0
        || sample_rate == 0
        || samples.is_empty()
        || !samples.len().is_multiple_of(usize::from(channels))
    {
        return Err(MediaError::InvalidAudioLayout);
    }

    create_parent(path)?;
    let temp_path = temp_sibling_path(path);
    if let Err(error) = write_f32_wave(&temp_path, samples, channels, sample_rate) {
        let _ = fs::remove_file(&temp_path);
        return Err(error);
    }
    publish_atomically(&temp_path, path)
}

/// Bounded-memory audio encoder for long offline renders.
///
/// Input arrives at the project sample rate in arbitrary interleaved blocks. When the target
/// rate differs, the encoder retains only one resampler window and writes converted frames as
/// soon as they are available. The output extension selects WAV, FLAC, MP3, M4A, or AAC;
/// compressed formats use an optional ffmpeg executable. Output remains hidden in a temporary
/// directory until `finalize` completes.
pub struct StreamingAudioExporter {
    sink: Option<StreamingExportSink>,
    output_path: PathBuf,
    temp_path: PathBuf,
    temp_directory: PathBuf,
    finalized: bool,
    format: ExportFormat,
    channels: usize,
    source_rate: u32,
    target_rate: u32,
    bits_per_sample: u16,
    resampler: Option<FftFixedIn<f32>>,
    pending: Vec<Vec<f32>>,
    work: Vec<Vec<f32>>,
    interleaved: Vec<f32>,
    encoded_bytes: Vec<u8>,
    output_delay: usize,
    output_skipped: usize,
    input_frames: usize,
    output_frames: usize,
    dither: DitherGenerator,
}

enum StreamingExportSink {
    Wav(hound::WavWriter<std::io::BufWriter<std::fs::File>>),
    Ffmpeg { child: Child, stdin: ChildStdin },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExportFormat {
    Wav,
    Flac,
    Mp3,
    M4a,
    Aac,
}

fn export_format(path: &Path) -> Result<ExportFormat, MediaError> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "" | "wav" | "wave" => Ok(ExportFormat::Wav),
        "flac" => Ok(ExportFormat::Flac),
        "mp3" => Ok(ExportFormat::Mp3),
        "m4a" => Ok(ExportFormat::M4a),
        "aac" => Ok(ExportFormat::Aac),
        _ => Err(MediaError::UnsupportedExportFormat {
            extension: if extension.is_empty() {
                "(none)".to_owned()
            } else {
                extension.clone()
            },
        }),
    }
}

fn format_name(format: ExportFormat) -> &'static str {
    match format {
        ExportFormat::Wav => "WAV",
        ExportFormat::Flac => "FLAC",
        ExportFormat::Mp3 => "MP3",
        ExportFormat::M4a => "M4A",
        ExportFormat::Aac => "AAC",
    }
}

fn ffmpeg_failure_message(format: ExportFormat, sample_rate: u32, channels: usize) -> String {
    let codec = match format {
        ExportFormat::Flac => "the FLAC encoder",
        ExportFormat::Mp3 => "the libmp3lame encoder",
        ExportFormat::M4a | ExportFormat::Aac => "an AAC encoder",
        ExportFormat::Wav => "the requested encoder",
    };
    format!(
        "ffmpeg could not encode {} at {sample_rate} Hz with {channels} channels; verify that this ffmpeg build includes {codec} support and choose a supported sample rate or channel layout",
        format_name(format),
    )
}

fn spawn_ffmpeg_exporter(
    temp_path: &Path,
    format: ExportFormat,
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
) -> Result<(Child, ChildStdin), MediaError> {
    let executable_path = std::env::current_exe().ok();
    let (development_override, development_fallbacks) = if cfg!(debug_assertions) {
        let override_path = std::env::var_os("FLOAT_FFMPEG_PATH").map(PathBuf::from);
        let fallbacks = [
            PathBuf::from("ffmpeg"),
            PathBuf::from("/opt/homebrew/bin/ffmpeg"),
            PathBuf::from("/usr/local/bin/ffmpeg"),
            PathBuf::from("/opt/local/bin/ffmpeg"),
        ];
        (override_path, fallbacks.to_vec())
    } else {
        (None, Vec::new())
    };
    let candidates = resolve_ffmpeg_candidates(
        executable_path.as_deref(),
        option_env!("FLOAT_MEDIA_TARGET_TRIPLE"),
        cfg!(windows),
        development_override,
        development_fallbacks,
    );
    spawn_ffmpeg_exporter_with_candidates(
        temp_path,
        format,
        channels,
        sample_rate,
        bits_per_sample,
        candidates,
    )
}

/// Selects a bundled executable first, then optional development-only fallbacks.
fn resolve_ffmpeg_candidates(
    executable_path: Option<&Path>,
    target_triple: Option<&str>,
    windows: bool,
    development_override: Option<PathBuf>,
    development_fallbacks: Vec<PathBuf>,
) -> Vec<PathBuf> {
    let executable_name = if windows { "ffmpeg.exe" } else { "ffmpeg" };
    let mut bundled = Vec::new();
    if let Some(directory) = executable_path.and_then(Path::parent) {
        bundled.push(directory.join(executable_name));
        if let Some(target_triple) = target_triple {
            bundled.push(directory.join(format!(
                "ffmpeg-{target_triple}{}",
                if windows { ".exe" } else { "" }
            )));
        }
    }
    if let Some(existing) = bundled.into_iter().find(|path| path.is_file()) {
        return vec![existing];
    }

    development_override
        .into_iter()
        .chain(development_fallbacks)
        .collect()
}

fn spawn_ffmpeg_exporter_with_candidates(
    temp_path: &Path,
    format: ExportFormat,
    channels: u16,
    sample_rate: u32,
    bits_per_sample: u16,
    candidates: impl IntoIterator<Item = PathBuf>,
) -> Result<(Child, ChildStdin), MediaError> {
    for binary in candidates {
        let mut command = Command::new(&binary);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        command
            .args(["-hide_banner", "-loglevel", "error", "-f", "f32le", "-ar"])
            .arg(sample_rate.to_string())
            .args(["-ac"])
            .arg(channels.to_string())
            .args(["-i", "pipe:0", "-map_metadata", "-1", "-vn"]);
        match format {
            ExportFormat::Flac => {
                if bits_per_sample == 16 {
                    command.args([
                        "-af",
                        "aresample=dither_method=triangular:output_sample_bits=16",
                    ]);
                }
                command.args([
                    "-c:a",
                    "flac",
                    "-sample_fmt",
                    if bits_per_sample <= 16 { "s16" } else { "s32" },
                ]);
                if bits_per_sample == 24 {
                    command.args(["-bits_per_raw_sample", "24"]);
                }
                command.args(["-f", "flac"]);
            }
            ExportFormat::Mp3 => {
                command.args(["-c:a", "libmp3lame", "-q:a", "2", "-f", "mp3"]);
            }
            ExportFormat::M4a => {
                command.args(["-c:a", "aac", "-b:a", "256k", "-f", "ipod"]);
            }
            ExportFormat::Aac => {
                command.args(["-c:a", "aac", "-b:a", "256k", "-f", "adts"]);
            }
            ExportFormat::Wav => unreachable!("WAV does not use ffmpeg"),
        }
        let child = command
            .arg(temp_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Ok(mut child) = child {
            let Some(stdin) = child.stdin.take() else {
                let _ = child.kill();
                let _ = child.wait();
                return Err(MediaError::ExportEncode(
                    "ffmpeg did not open its input pipe".to_owned(),
                ));
            };
            return Ok((child, stdin));
        }
    }
    Err(MediaError::ExportEncoderUnavailable {
        format: match format {
            ExportFormat::Flac => "FLAC",
            ExportFormat::Mp3 => "MP3",
            ExportFormat::M4a => "M4A",
            ExportFormat::Aac => "AAC",
            ExportFormat::Wav => "WAV",
        }
        .to_owned(),
    })
}

impl Drop for StreamingAudioExporter {
    fn drop(&mut self) {
        if self.finalized {
            return;
        }
        if let Some(sink) = self.sink.take() {
            match sink {
                StreamingExportSink::Wav(writer) => drop(writer),
                StreamingExportSink::Ffmpeg { mut child, stdin } => {
                    drop(stdin);
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
        let _ = fs::remove_dir_all(&self.temp_directory);
    }
}

impl StreamingAudioExporter {
    /// Creates an encoder and its output file without allocating for the full render duration.
    pub fn create(
        path: &Path,
        channels: u16,
        source_rate: u32,
        target_rate: u32,
        bits_per_sample: u16,
    ) -> Result<Self, MediaError> {
        if channels == 0 || source_rate == 0 || target_rate == 0 {
            return Err(MediaError::InvalidAudioLayout);
        }
        if !matches!(bits_per_sample, 16 | 24 | 32) {
            return Err(MediaError::ProxyEncode(format!(
                "Unsupported bits per sample: {bits_per_sample}"
            )));
        }
        let format = export_format(path)?;
        if format == ExportFormat::Flac && bits_per_sample == 32 {
            return Err(MediaError::ExportEncode(
                "FLAC supports 16-bit or 24-bit PCM; choose a lower bit depth".to_owned(),
            ));
        }
        if format == ExportFormat::Mp3 && target_rate > 48_000 {
            return Err(MediaError::ExportEncode(
                "MP3 export supports sample rates up to 48 kHz; choose 48 kHz or lower".to_owned(),
            ));
        }
        create_parent(path)?;
        let channel_count = usize::from(channels);
        let resampler = (source_rate != target_rate)
            .then(|| {
                FftFixedIn::<f32>::new(
                    source_rate as usize,
                    target_rate as usize,
                    RESAMPLE_CHUNK_FRAMES,
                    2,
                    channel_count,
                )
            })
            .transpose()
            .map_err(|error| MediaError::Resample(error.to_string()))?;
        let output_delay = resampler.as_ref().map_or(0, Resampler::output_delay);
        let work = resampler.as_ref().map_or_else(
            || vec![Vec::new(); channel_count],
            |resampler| resampler.output_buffer_allocate(true),
        );
        // Isolate encoder output in a directory created atomically beside the
        // destination so an existing symlink cannot redirect its writes.
        let temp_directory = temp_sibling_path(path);
        fs::create_dir(&temp_directory).map_err(|source| MediaError::Io {
            operation: "create audio export staging directory",
            path: temp_directory.clone(),
            source,
        })?;
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("wav");
        let temp_path = temp_directory.join(format!("render.{extension}"));
        let sink = match format {
            ExportFormat::Wav => StreamingExportSink::Wav(
                hound::WavWriter::create(
                    &temp_path,
                    hound::WavSpec {
                        channels,
                        sample_rate: target_rate,
                        bits_per_sample,
                        sample_format: if bits_per_sample == 32 {
                            hound::SampleFormat::Float
                        } else {
                            hound::SampleFormat::Int
                        },
                    },
                )
                .map_err(|error| {
                    let _ = fs::remove_dir_all(&temp_directory);
                    MediaError::ProxyEncode(error.to_string())
                })?,
            ),
            ExportFormat::Flac | ExportFormat::Mp3 | ExportFormat::M4a | ExportFormat::Aac => {
                let spawned = spawn_ffmpeg_exporter(
                    &temp_path,
                    format,
                    channels,
                    target_rate,
                    bits_per_sample,
                );
                let (child, stdin) = match spawned {
                    Ok(spawned) => spawned,
                    Err(error) => {
                        let _ = fs::remove_dir_all(&temp_directory);
                        return Err(error);
                    }
                };
                StreamingExportSink::Ffmpeg { child, stdin }
            }
        };
        Ok(Self {
            sink: Some(sink),
            output_path: path.to_path_buf(),
            temp_path,
            temp_directory,
            finalized: false,
            format,
            channels: channel_count,
            source_rate,
            target_rate,
            bits_per_sample,
            resampler,
            pending: vec![Vec::with_capacity(RESAMPLE_CHUNK_FRAMES * 2); channel_count],
            work,
            interleaved: Vec::with_capacity(RESAMPLE_CHUNK_FRAMES * channel_count),
            encoded_bytes: Vec::with_capacity(RESAMPLE_CHUNK_FRAMES * channel_count * 4),
            output_delay,
            output_skipped: 0,
            input_frames: 0,
            output_frames: 0,
            dither: DitherGenerator::new(12345),
        })
    }

    /// Converts and writes one interleaved project-rate block.
    pub fn write_interleaved(&mut self, samples: &[f32]) -> Result<(), MediaError> {
        if !samples.len().is_multiple_of(self.channels) {
            return Err(MediaError::InvalidAudioLayout);
        }
        let frames = samples.len() / self.channels;
        self.input_frames = self.input_frames.saturating_add(frames);
        if self.resampler.is_none() {
            self.write_samples(samples)?;
            self.output_frames = self.output_frames.saturating_add(frames);
            return Ok(());
        }
        for frame in samples.chunks_exact(self.channels) {
            for (channel, sample) in self.pending.iter_mut().zip(frame) {
                channel.push(*sample);
            }
        }
        self.process_full_windows()
    }

    /// Flushes the final partial resampler window and atomically publishes the encoded file.
    pub fn finalize(mut self) -> Result<(), MediaError> {
        if self.resampler.is_some() {
            if !self.pending[0].is_empty() {
                let input = self.pending.iter().map(Vec::as_slice).collect::<Vec<_>>();
                let (_, produced) = self
                    .resampler
                    .as_mut()
                    .expect("resampler checked")
                    .process_partial_into_buffer(Some(&input), &mut self.work, None)
                    .map_err(|error| MediaError::Resample(error.to_string()))?;
                self.write_resampled(produced)?;
                for channel in &mut self.pending {
                    channel.clear();
                }
            }
            let expected = ((self.input_frames as u128 * u128::from(self.target_rate))
                / u128::from(self.source_rate)) as usize;
            while self.output_frames < expected {
                let (_, produced) = self
                    .resampler
                    .as_mut()
                    .expect("resampler checked")
                    .process_partial_into_buffer::<&[f32], Vec<f32>>(None, &mut self.work, None)
                    .map_err(|error| MediaError::Resample(error.to_string()))?;
                if produced == 0 {
                    break;
                }
                self.write_resampled(produced)?;
            }
            if self.output_frames < expected {
                return Err(MediaError::Resample(
                    "resampler produced fewer frames than expected".to_owned(),
                ));
            }
        }
        match self
            .sink
            .take()
            .expect("sink remains available until finalize")
        {
            StreamingExportSink::Wav(writer) => writer
                .finalize()
                .map_err(|error| MediaError::ProxyEncode(error.to_string()))?,
            StreamingExportSink::Ffmpeg { mut child, stdin } => {
                drop(stdin);
                let status = match child.wait() {
                    Ok(status) => status,
                    Err(_error) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(MediaError::ExportEncode(ffmpeg_failure_message(
                            self.format,
                            self.target_rate,
                            self.channels,
                        )));
                    }
                };
                if !status.success() {
                    return Err(MediaError::ExportEncode(ffmpeg_failure_message(
                        self.format,
                        self.target_rate,
                        self.channels,
                    )));
                }
            }
        }
        publish_atomically(&self.temp_path, &self.output_path)?;
        self.finalized = true;
        let _ = fs::remove_dir_all(&self.temp_directory);
        Ok(())
    }

    fn process_full_windows(&mut self) -> Result<(), MediaError> {
        loop {
            let needed = self
                .resampler
                .as_ref()
                .expect("resampler checked")
                .input_frames_next();
            if self.pending[0].len() < needed {
                return Ok(());
            }
            let input = self.pending.iter().map(Vec::as_slice).collect::<Vec<_>>();
            let (used, produced) = self
                .resampler
                .as_mut()
                .expect("resampler checked")
                .process_into_buffer(&input, &mut self.work, None)
                .map_err(|error| MediaError::Resample(error.to_string()))?;
            self.write_resampled(produced)?;
            for channel in &mut self.pending {
                let remaining = channel.len() - used;
                channel.copy_within(used.., 0);
                channel.truncate(remaining);
            }
        }
    }

    fn write_resampled(&mut self, produced: usize) -> Result<(), MediaError> {
        let skip = (self.output_delay - self.output_skipped).min(produced);
        self.output_skipped += skip;
        let expected = ((self.input_frames as u128 * u128::from(self.target_rate))
            / u128::from(self.source_rate)) as usize;
        let frames = (produced - skip).min(expected.saturating_sub(self.output_frames));
        self.interleaved.clear();
        for frame in skip..skip + frames {
            for channel in 0..self.channels {
                self.interleaved.push(self.work[channel][frame]);
            }
        }
        let interleaved = std::mem::take(&mut self.interleaved);
        let result = self.write_audio_samples(&interleaved);
        self.interleaved = interleaved;
        result?;
        self.output_frames = self.output_frames.saturating_add(frames);
        Ok(())
    }

    fn write_samples(&mut self, samples: &[f32]) -> Result<(), MediaError> {
        self.write_audio_samples(samples)
    }

    fn write_audio_samples(&mut self, samples: &[f32]) -> Result<(), MediaError> {
        match self
            .sink
            .as_mut()
            .expect("sink remains available until finalize")
        {
            StreamingExportSink::Wav(writer) => {
                for sample in samples {
                    let result = match self.bits_per_sample {
                        16 => {
                            let dither =
                                (self.dither.next_f32() + self.dither.next_f32() - 1.0) / 32768.0;
                            writer.write_sample(
                                ((sample + dither) * 32768.0).clamp(-32768.0, 32767.0) as i16,
                            )
                        }
                        24 => writer.write_sample(
                            (sample * 8_388_608.0).clamp(-8_388_608.0, 8_388_607.0) as i32,
                        ),
                        32 => writer.write_sample(*sample),
                        _ => unreachable!("bit depth validated at construction"),
                    };
                    result.map_err(|error| MediaError::ProxyEncode(error.to_string()))?;
                }
            }
            StreamingExportSink::Ffmpeg { stdin, .. } => {
                let block_samples = RESAMPLE_CHUNK_FRAMES * self.channels;
                for chunk in samples.chunks(block_samples) {
                    self.encoded_bytes.clear();
                    for sample in chunk {
                        self.encoded_bytes.extend_from_slice(&sample.to_le_bytes());
                    }
                    stdin.write_all(&self.encoded_bytes).map_err(|_| {
                        MediaError::ExportEncode(ffmpeg_failure_message(
                            self.format,
                            self.target_rate,
                            self.channels,
                        ))
                    })?;
                }
            }
        }
        Ok(())
    }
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

#[cfg(test)]
mod publish_if_absent_tests {
    use super::*;
    use std::io::ErrorKind;

    fn unsupported_link(_: &Path, _: &Path) -> std::io::Result<()> {
        Err(std::io::Error::from(ErrorKind::Unsupported))
    }

    #[test]
    fn fallback_publishes_new_file_when_hard_links_are_unsupported() {
        let dir = tempfile::tempdir().unwrap();
        let temp = dir.path().join(".asset.wav.tmp");
        let final_path = dir.path().join("asset.wav");
        fs::write(&temp, b"proxy bytes").unwrap();

        let created = publish_if_absent_with(&temp, &final_path, unsupported_link).unwrap();

        assert!(created);
        assert_eq!(fs::read(&final_path).unwrap(), b"proxy bytes");
        assert!(!temp.exists());
    }

    #[test]
    fn fallback_keeps_existing_file_and_removes_temp() {
        let dir = tempfile::tempdir().unwrap();
        let temp = dir.path().join(".asset.wav.tmp");
        let final_path = dir.path().join("asset.wav");
        fs::write(&temp, b"new bytes").unwrap();
        fs::write(&final_path, b"existing bytes").unwrap();

        let created = publish_if_absent_with(&temp, &final_path, unsupported_link).unwrap();

        assert!(!created);
        assert_eq!(fs::read(&final_path).unwrap(), b"existing bytes");
        assert!(!temp.exists());
    }

    #[test]
    fn fallback_failure_returns_error_and_leaves_no_final_file() {
        let dir = tempfile::tempdir().unwrap();
        let temp = dir.path().join(".missing.wav.tmp");
        let final_path = dir.path().join("asset.wav");

        let result = publish_if_absent_with(&temp, &final_path, unsupported_link);

        assert!(matches!(result, Err(MediaError::Io { .. })));
        assert!(!final_path.exists());
    }
}

#[cfg(test)]
mod export_encoder_tests {
    use super::*;

    fn installed_ffmpeg_for_test() -> Option<PathBuf> {
        let executable_name = format!("ffmpeg{}", std::env::consts::EXE_SUFFIX);
        let mut candidates = std::env::var_os("FLOAT_FFMPEG_PATH")
            .map(PathBuf::from)
            .into_iter()
            .collect::<Vec<_>>();
        if let Some(path) = std::env::var_os("PATH") {
            candidates.extend(
                std::env::split_paths(&path).map(|directory| directory.join(&executable_name)),
            );
        }
        candidates.extend([
            PathBuf::from("/opt/homebrew/bin/ffmpeg"),
            PathBuf::from("/usr/local/bin/ffmpeg"),
            PathBuf::from("/opt/local/bin/ffmpeg"),
        ]);
        candidates.into_iter().find(|candidate| {
            candidate.is_file()
                && Command::new(candidate)
                    .arg("-version")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|status| status.success())
        })
    }

    #[test]
    fn bundled_ffmpeg_has_priority_over_development_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("float-daw");
        let bundled = dir.path().join("ffmpeg");
        let override_path = dir.path().join("developer-ffmpeg");
        fs::write(&bundled, b"bundled").unwrap();
        fs::write(&override_path, b"override").unwrap();

        let candidates = resolve_ffmpeg_candidates(
            Some(&executable),
            Some("aarch64-apple-darwin"),
            false,
            Some(override_path.clone()),
            vec![PathBuf::from("ffmpeg")],
        );

        assert_eq!(candidates, vec![bundled]);
    }

    #[test]
    fn resolver_accepts_tauri_target_suffixed_bundle_names() {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("float-daw");
        let suffixed = dir.path().join("ffmpeg-aarch64-apple-darwin");
        fs::write(&suffixed, b"bundled").unwrap();

        let candidates = resolve_ffmpeg_candidates(
            Some(&executable),
            Some("aarch64-apple-darwin"),
            false,
            None,
            vec![PathBuf::from("ffmpeg")],
        );

        assert_eq!(candidates, vec![suffixed]);
    }

    #[test]
    fn windows_resolver_uses_exe_names_for_plain_and_suffixed_binaries() {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("float-daw.exe");
        let suffixed = dir.path().join("ffmpeg-x86_64-pc-windows-msvc.exe");
        fs::write(&suffixed, b"bundled").unwrap();

        let candidates = resolve_ffmpeg_candidates(
            Some(&executable),
            Some("x86_64-pc-windows-msvc"),
            true,
            None,
            vec![PathBuf::from("ffmpeg.exe")],
        );

        assert_eq!(candidates, vec![suffixed]);
    }

    #[test]
    fn compressed_formats_export_using_an_explicit_binary_path() {
        let Some(ffmpeg) = installed_ffmpeg_for_test() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let formats: [(ExportFormat, &str, usize, &[u8]); 4] = [
            (ExportFormat::Flac, "flac", 0, b"fLaC"),
            (ExportFormat::Mp3, "mp3", 0, b"ID3"),
            (ExportFormat::M4a, "m4a", 4, b"ftyp"),
            (ExportFormat::Aac, "aac", 0, &[0xff, 0xf1]),
        ];
        let mut pcm = Vec::with_capacity(4_800 * 2 * std::mem::size_of::<f32>());
        for frame in 0..4_800 {
            let sample = (frame as f32 * 0.05).sin() * 0.4;
            pcm.extend_from_slice(&sample.to_le_bytes());
            pcm.extend_from_slice(&sample.to_le_bytes());
        }

        for (format, extension, signature_offset, signature) in formats {
            let output = dir.path().join(format!("render.{extension}"));
            let (mut child, mut stdin) = spawn_ffmpeg_exporter_with_candidates(
                &output,
                format,
                2,
                48_000,
                if format == ExportFormat::Flac { 24 } else { 16 },
                [ffmpeg.clone()],
            )
            .unwrap();
            stdin.write_all(&pcm).unwrap();
            drop(stdin);
            let status = child.wait().unwrap();
            assert!(status.success(), "{extension} ffmpeg export failed");
            let bytes = fs::read(output).unwrap();
            assert_eq!(
                &bytes[signature_offset..signature_offset + signature.len()],
                signature,
                "{extension} output signature"
            );
        }
    }

    #[test]
    fn development_fallbacks_are_used_only_when_no_bundled_binary_exists() {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("float-daw");
        let override_path = dir.path().join("developer-ffmpeg");
        let path_fallback = PathBuf::from("ffmpeg");

        let candidates = resolve_ffmpeg_candidates(
            Some(&executable),
            Some("aarch64-apple-darwin"),
            false,
            Some(override_path.clone()),
            vec![path_fallback.clone()],
        );

        assert_eq!(candidates, vec![override_path, path_fallback]);
    }

    #[test]
    fn reports_the_requested_format_when_ffmpeg_is_unavailable() {
        let result = spawn_ffmpeg_exporter_with_candidates(
            Path::new("/tmp/unused.flac"),
            ExportFormat::Flac,
            2,
            48_000,
            24,
            [PathBuf::from("/definitely/missing/ffmpeg")],
        );
        assert!(matches!(
            result,
            Err(MediaError::ExportEncoderUnavailable { ref format }) if format == "FLAC"
        ));
        let error = MediaError::ExportEncoderUnavailable {
            format: "FLAC".to_owned(),
        };
        assert!(error.to_string().contains("reinstall Float DAW"));
        assert!(!error.to_string().contains("install ffmpeg"));
    }

    #[test]
    fn rejects_unsupported_flac_bit_depth_before_starting_an_encoder() {
        let dir = tempfile::tempdir().unwrap();
        let result =
            StreamingAudioExporter::create(&dir.path().join("output.flac"), 2, 48_000, 48_000, 32);
        assert!(
            matches!(result, Err(MediaError::ExportEncode(message)) if message.contains("16-bit or 24-bit"))
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn unsupported_export_extensions_name_the_available_formats() {
        let error = export_format(Path::new("mix.ogg")).unwrap_err();
        assert!(
            matches!(error, MediaError::UnsupportedExportFormat { ref extension } if extension == "ogg")
        );
        assert!(
            error
                .to_string()
                .contains("choose WAV, FLAC, MP3, M4A, or AAC")
        );
    }

    #[test]
    fn mp3_rejects_sample_rates_above_48_khz_before_creating_output() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("mix.mp3");
        let error = match StreamingAudioExporter::create(&output, 2, 96_000, 96_000, 24) {
            Ok(_) => panic!("MP3 must reject sample rates above 48 kHz"),
            Err(error) => error,
        };
        assert!(
            error
                .to_string()
                .contains("MP3 export supports sample rates up to 48 kHz")
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn extensionless_exports_keep_the_legacy_wav_format() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("mixdown");
        let mut exporter = StreamingAudioExporter::create(&output, 2, 48_000, 48_000, 16).unwrap();
        exporter
            .write_interleaved(&[0.25, -0.25].repeat(32))
            .unwrap();
        exporter.finalize().unwrap();
        let bytes = fs::read(output).unwrap();
        assert_eq!(&bytes[..4], b"RIFF");
    }

    #[test]
    fn encoder_failure_messages_name_format_and_supported_requirements_without_paths() {
        let message = ffmpeg_failure_message(ExportFormat::Mp3, 48_000, 2);
        assert!(message.contains("MP3"));
        assert!(message.contains("libmp3lame"));
        assert!(!message.contains("/tmp/"));
    }
}
