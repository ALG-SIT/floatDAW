//! v3 §10.2 Phase 1 media integrity verification and the missing-file resolver.
//!
//! The resolver performs all file I/O on the Service side and reports state changes as
//! pure `SetMediaStorage` commands, keeping Core free of I/O (v3 §10 / §3.2).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use float_core::{MediaAsset, MediaId, MediaStorageMode, SetMediaStorage};

use crate::{MediaBuffer, MediaError, NoopImportObserver, decode_audio, load_wav_buffer};

/// One detected integrity problem for a pool asset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaIssue {
    /// The referenced original no longer exists on disk.
    OriginalMissing {
        /// Affected asset.
        media_id: MediaId,
        /// Reference that failed to resolve.
        original_ref: String,
    },
    /// The project proxy no longer exists on disk.
    ProxyMissing {
        /// Affected asset.
        media_id: MediaId,
        /// Project-relative proxy reference.
        proxy_ref: String,
    },
    /// The original exists but its BLAKE3 hash differs from the import record.
    OriginalHashMismatch {
        /// Affected asset.
        media_id: MediaId,
        /// Hash recorded at import.
        expected: String,
        /// Hash of the file currently on disk.
        actual: String,
    },
}

impl MediaIssue {
    /// Returns the affected media identifier.
    pub const fn media_id(&self) -> MediaId {
        match self {
            Self::OriginalMissing { media_id, .. }
            | Self::ProxyMissing { media_id, .. }
            | Self::OriginalHashMismatch { media_id, .. } => *media_id,
        }
    }
}

/// v3 §10.2: user-selectable resolution for a missing original.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MissingFileResolution {
    /// Point the asset at a relocated original (verified by hash).
    Relink {
        /// New original location.
        new_original: PathBuf,
    },
    /// Keep playing from the project proxy; the asset becomes `ProxyOnlyRecovered`.
    ContinueWithProxy,
    /// Detach the original reference entirely and keep the proxy as a placeholder
    /// source. Playback of regions without proxy data is silent.
    SilencePlaceholder,
}

/// Resolves an original/proxy reference to an on-disk path.
pub fn resolve_media_ref(project_dir: &Path, reference: &str) -> PathBuf {
    let as_path = Path::new(reference);
    if as_path.is_absolute() {
        as_path.to_path_buf()
    } else {
        project_dir.join(as_path)
    }
}

/// Verifies one asset. `check_hash` additionally re-hashes an existing original,
/// which costs a full file read.
pub fn verify_media_asset(
    project_dir: &Path,
    asset: &MediaAsset,
    check_hash: bool,
) -> Vec<MediaIssue> {
    let mut issues = Vec::new();
    let proxy_path = resolve_media_ref(project_dir, asset.proxy_ref());
    if !proxy_path.exists() {
        issues.push(MediaIssue::ProxyMissing {
            media_id: asset.id(),
            proxy_ref: asset.proxy_ref().to_owned(),
        });
    }
    if let Some(original_ref) = asset.original_ref() {
        let original_path = resolve_media_ref(project_dir, original_ref);
        if !original_path.exists() {
            issues.push(MediaIssue::OriginalMissing {
                media_id: asset.id(),
                original_ref: original_ref.to_owned(),
            });
        } else if check_hash && let Ok(bytes) = std::fs::read(&original_path) {
            let actual = blake3::hash(&bytes).to_hex().to_string();
            if actual != asset.hash() {
                issues.push(MediaIssue::OriginalHashMismatch {
                    media_id: asset.id(),
                    expected: asset.hash().to_owned(),
                    actual,
                });
            }
        }
    }
    issues
}

/// Verifies every pool asset of a project (existence only).
pub fn verify_pool(project_dir: &Path, pool: &[MediaAsset]) -> Vec<MediaIssue> {
    pool.iter()
        .flat_map(|asset| verify_media_asset(project_dir, asset, false))
        .collect()
}

/// v3 §10.2: applies one missing-original resolution.
///
/// Performs the required I/O (hash verification for relink) and returns the pure
/// `SetMediaStorage` command that records the transition through the CommandBus.
pub fn resolve_missing_original(
    project_dir: &Path,
    asset: &MediaAsset,
    resolution: &MissingFileResolution,
) -> Result<SetMediaStorage, MediaError> {
    match resolution {
        MissingFileResolution::Relink { new_original } => {
            let bytes = std::fs::read(new_original).map_err(|source| MediaError::Io {
                operation: "read relink candidate",
                path: new_original.clone(),
                source,
            })?;
            let actual = blake3::hash(&bytes).to_hex().to_string();
            if actual != asset.hash() {
                return Err(MediaError::RelinkHashMismatch {
                    expected: asset.hash().to_owned(),
                    actual,
                });
            }
            let storage_mode = if new_original.starts_with(project_dir) {
                MediaStorageMode::CopiedOriginal
            } else {
                MediaStorageMode::ExternalOriginalWithProxy
            };
            Ok(SetMediaStorage {
                media: asset.id(),
                storage_mode,
                original_ref: Some(new_original.to_string_lossy().replace('\\', "/")),
            })
        }
        MissingFileResolution::ContinueWithProxy | MissingFileResolution::SilencePlaceholder => {
            Ok(SetMediaStorage {
                media: asset.id(),
                storage_mode: MediaStorageMode::ProxyOnlyRecovered,
                original_ref: None,
            })
        }
    }
}

/// Loads the playback buffer for an asset whose original may be gone.
///
/// `ProxyOnlyRecovered` (and every other mode) plays from the proxy; when the proxy
/// itself is missing, a silent placeholder of `fallback_frames` keeps the timeline
/// playable instead of failing the whole project open.
pub fn load_playback_buffer(
    project_dir: &Path,
    asset: &MediaAsset,
    fallback_channels: u16,
    fallback_frames: usize,
    sample_rate: u32,
) -> Result<MediaBuffer, MediaError> {
    let proxy_path = resolve_media_ref(project_dir, asset.proxy_ref());
    if !proxy_path.exists() {
        return silent_buffer(fallback_channels, fallback_frames, sample_rate);
    }

    if let Some(is_streamable_float_proxy) = proxy_matches_project_rate(&proxy_path, sample_rate) {
        let loaded = if is_streamable_float_proxy {
            load_wav_buffer(&proxy_path)
        } else {
            super::load_resident_wav_buffer(&proxy_path)
        };
        if let Ok(buffer) = loaded {
            return Ok(buffer);
        }
    }

    recover_project_proxy(project_dir, asset, &proxy_path, sample_rate)
}

/// Checks WAV metadata needed before memory-mapping or decoding a playback proxy.
///
/// Returns whether the file is a streamable IEEE f32 proxy. Other supported PCM WAV formats
/// retain the resident-decoding path. The declared data chunk must fit inside both the RIFF
/// extent and the physical file, including files with metadata chunks before audio data.
fn proxy_matches_project_rate(path: &Path, project_sample_rate: u32) -> Option<bool> {
    let reader = hound::WavReader::open(path).ok()?;
    let data_bytes = wav_data_chunk_bytes(path)?;
    let file_len = std::fs::metadata(path).ok()?.len();
    let spec = reader.spec();
    let bytes_per_sample = match spec.sample_format {
        hound::SampleFormat::Int if matches!(spec.bits_per_sample, 8 | 16 | 24 | 32) => {
            u64::from(spec.bits_per_sample.div_ceil(8))
        }
        hound::SampleFormat::Float if spec.bits_per_sample == 32 => 4,
        _ => return None,
    };
    let frames = u64::from(reader.duration());
    let bytes_per_frame = u64::from(spec.channels).checked_mul(bytes_per_sample)?;
    if spec.channels == 0
        || spec.sample_rate != project_sample_rate
        || frames == 0
        || bytes_per_frame == 0
        || data_bytes != frames.checked_mul(bytes_per_frame)?
        || file_len < 12
    {
        return None;
    }
    Some(spec.sample_format == hound::SampleFormat::Float)
}

/// Reads RIFF chunk boundaries without touching the audio payload.
fn wav_data_chunk_bytes(path: &Path) -> Option<u64> {
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    let mut header = [0_u8; 12];
    file.read_exact(&mut header).ok()?;
    if &header[..4] != b"RIFF" || &header[8..] != b"WAVE" {
        return None;
    }
    let riff_end = u64::from(u32::from_le_bytes(header[4..8].try_into().ok()?)).checked_add(8)?;
    if riff_end > file_len || riff_end < 12 {
        return None;
    }

    let mut cursor = 12_u64;
    while cursor.checked_add(8)? <= riff_end {
        file.seek(SeekFrom::Start(cursor)).ok()?;
        let mut chunk_header = [0_u8; 8];
        file.read_exact(&mut chunk_header).ok()?;
        let chunk_len = u64::from(u32::from_le_bytes(chunk_header[4..8].try_into().ok()?));
        let data_start = cursor.checked_add(8)?;
        let data_end = data_start.checked_add(chunk_len)?;
        let next_chunk = data_end.checked_add(chunk_len % 2)?;
        if data_end > riff_end || data_end > file_len || next_chunk > riff_end {
            return None;
        }
        if &chunk_header[..4] == b"data" {
            return Some(chunk_len);
        }
        cursor = next_chunk;
    }
    None
}

/// Rebuilds only the derived project-rate proxy, after verifying its immutable original.
fn recover_project_proxy(
    project_dir: &Path,
    asset: &MediaAsset,
    proxy_path: &Path,
    project_sample_rate: u32,
) -> Result<MediaBuffer, MediaError> {
    let unavailable = || MediaError::ProxyRecoveryUnavailable {
        proxy_path: proxy_path.to_path_buf(),
    };
    let original_ref = asset.original_ref().ok_or_else(unavailable)?;
    let original_path = resolve_media_ref(project_dir, original_ref);
    if !original_path.is_file() {
        return Err(unavailable());
    }
    // A proxy reference must never be allowed to overwrite the only copy of its source.
    if let (Ok(original_canonical), Ok(proxy_canonical)) =
        (original_path.canonicalize(), proxy_path.canonicalize())
        && original_canonical == proxy_canonical
    {
        return Err(unavailable());
    }

    let original_bytes = std::fs::read(&original_path).map_err(|source| MediaError::Io {
        operation: "read proxy recovery original",
        path: original_path.clone(),
        source,
    })?;
    let actual_hash = blake3::hash(&original_bytes).to_hex().to_string();
    if actual_hash != asset.hash() {
        return Err(MediaError::ProxyRecoveryHashMismatch {
            expected: asset.hash().to_owned(),
            actual: actual_hash,
        });
    }

    let extension = original_path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let decoded = decode_audio(
        Arc::<[u8]>::from(original_bytes),
        &extension,
        &NoopImportObserver,
    )?;
    let samples = if decoded.sample_rate == project_sample_rate {
        decoded.samples
    } else {
        super::resample_interleaved(
            &decoded.samples,
            decoded.channels,
            decoded.sample_rate,
            project_sample_rate,
        )?
    };
    super::write_f32_wave_atomic(proxy_path, &samples, decoded.channels, project_sample_rate)?;
    load_wav_buffer(proxy_path)
}

/// Creates a silent placeholder buffer.
pub fn silent_buffer(
    channels: u16,
    frames: usize,
    sample_rate: u32,
) -> Result<MediaBuffer, MediaError> {
    let channels = channels.max(1);
    let frames = frames.max(1);
    MediaBuffer::new(
        Arc::<[f32]>::from(vec![0.0f32; frames * usize::from(channels)]),
        channels,
        sample_rate,
    )
}
