//! v3 §10.2 Phase 1 media integrity verification and the missing-file resolver.
//!
//! The resolver performs all file I/O on the Service side and reports state changes as
//! pure `SetMediaStorage` commands, keeping Core free of I/O (v3 §10 / §3.2).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use float_core::{MediaAsset, MediaId, MediaStorageMode, SetMediaStorage};

use crate::{MediaBuffer, MediaError, load_wav_buffer};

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
    if proxy_path.exists() {
        return load_wav_buffer(&proxy_path);
    }
    silent_buffer(fallback_channels, fallback_frames, sample_rate)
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
