//! Content-addressed captured plug-in sounds and their audition artifacts.
//!
//! Manifest publication uses Rust's `std::fs::rename`, which replaces existing
//! destination files on Windows too: <https://doc.rust-lang.org/std/fs/fn.rename.html>.

use crate::sound_embedding::SoundEmbedding;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(crate) const CAPTURED_DIR: &str = "sound-library/captured";
const MANIFEST_VERSION: u32 = 1;
const MAX_STATE_BYTES: usize = 64 * 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 3 * 1024 * 1024;
const MAX_PREVIEW_BYTES: u64 = 16 * 1024 * 1024;
const MAX_AUDIO_FRAMES: usize = 48_000 * 30;
const MAX_RESOLVED_ALIAS_HOPS: usize = 8;

/// Conditions used to generate the standard MIDI audition and its analysis.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct ProbeInfo {
    /// Version of the deterministic audition probe contract.
    pub version: String,
    /// Probe configuration such as MIDI notes, sample rate, tempo and block size.
    pub conditions: Value,
    /// Probe outcome: `ready`, `needs_probe`, or a terminal failure label.
    pub status: String,
    /// Stable error class, without local paths or vendor error text.
    pub error_class: Option<String>,
}

/// Immutable input supplied by the isolated sound-capture path.
#[derive(Clone, Debug)]
pub(crate) struct CaptureInput {
    /// Canonical backend-qualified identifier, such as `vst3:<class>` or `au:<id>`.
    pub plugin_id: String,
    /// Installed plug-in display name.
    pub plugin_name: String,
    /// Plug-in vendor when available.
    pub vendor: Option<String>,
    /// Plug-in format, normally `vst3` or `au`.
    pub format: String,
    /// Plug-in version when available.
    pub plugin_version: Option<String>,
    /// Sound label when known.
    pub sound_name: Option<String>,
    /// Opaque state bytes captured from the hosted plug-in.
    pub state: Vec<u8>,
    /// Interleaved, full-precision preview audio.
    pub audio: Vec<f32>,
    /// Preview sample rate.
    pub sample_rate: u32,
    /// Preview channel count.
    pub channels: u16,
    /// Probe version and conditions.
    pub probe: ProbeInfo,
    /// Precomputed numeric and descriptive audio analysis.
    pub analysis: Value,
    /// Optional model vector and its identity.
    pub embedding: Option<SoundEmbedding>,
}

/// Public metadata returned after publishing a captured sound.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct StoredSound {
    /// Stable identifier used by sound Agent operations.
    pub sound_id: String,
    /// Human-readable label.
    pub name: String,
    /// Canonical backend-qualified plug-in identifier.
    pub plugin_id: String,
    /// Plug-in display name.
    pub plugin_name: String,
    /// Whether the artifact passed ready-to-use validation.
    pub ready: bool,
    /// Probe and measurement conditions.
    pub probe: ProbeInfo,
    /// Numeric analysis.
    pub analysis: Value,
    /// Preview content hash.
    pub preview_hash: Option<String>,
    /// State content hash.
    pub state_hash: String,
}

/// Manifest persisted alongside opaque state and its preview.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct SoundManifest {
    /// Manifest schema version.
    pub version: u32,
    /// Stable ID derived from backend, canonical plug-in ID, state and probe version.
    pub sound_id: String,
    /// Display name.
    pub name: String,
    /// Canonical backend-qualified plug-in ID.
    pub plugin_id: String,
    /// Plug-in display name.
    pub plugin_name: String,
    /// Vendor metadata.
    pub vendor: Option<String>,
    /// Plug-in format.
    pub format: String,
    /// Plug-in version metadata.
    pub plugin_version: Option<String>,
    /// BLAKE3 state hash.
    pub state_hash: String,
    /// BLAKE3 preview WAV hash, absent until valid audio is available.
    pub preview_hash: Option<String>,
    /// Preview filename, absent for sounds that still need a successful probe.
    pub preview_file: Option<String>,
    /// Audio metadata.
    pub sample_rate: u32,
    /// Audio metadata.
    pub channels: u16,
    /// Preview frame count.
    pub frames: usize,
    /// Probe conditions and version.
    pub probe: ProbeInfo,
    /// Precomputed numeric and descriptive analysis.
    pub analysis: Value,
    /// Optional embedded audio vector.
    pub embedding: Option<SoundEmbedding>,
    /// Readiness status. Invalid/silent previews are rejected before publishing.
    pub status: String,
}

/// Errors returned while validating or publishing a captured sound.
#[derive(Debug, thiserror::Error)]
pub(crate) enum CaptureError {
    /// Metadata or audio failed validation.
    #[error("captured sound is invalid: {0}")]
    Invalid(&'static str),
    /// A filesystem operation failed.
    #[error("captured sound could not be stored")]
    Io(#[from] std::io::Error),
    /// Manifest serialization failed.
    #[error("captured sound metadata could not be encoded")]
    Json(#[from] serde_json::Error),
    /// WAV serialization failed.
    #[error("captured sound preview could not be encoded")]
    Wav(#[from] hound::Error),
}

/// Stores a captured sound atomically under `sound-library/captured`.
pub(crate) fn store_captured_sound(
    config_dir: &Path,
    mut input: CaptureInput,
) -> Result<StoredSound, CaptureError> {
    if input
        .embedding
        .as_ref()
        .is_some_and(|embedding| validate_embedding(embedding).is_err())
    {
        input.embedding = None;
    }
    validate(&input)?;
    let state_hash = blake3::hash(&input.state).to_hex().to_string();
    let sound_id = capture_id(&input.plugin_id, &state_hash, &input.probe.version);
    let root = config_dir.join(CAPTURED_DIR);
    std::fs::create_dir_all(&root)?;
    let _lock = sound_lock(&root, &sound_id)?;
    let directory = root.join(&sound_id);
    if directory.is_dir() {
        let existing =
            read_manifest(&directory).map_err(|_| CaptureError::Invalid("existing manifest"))?;
        if existing.state_hash != state_hash {
            return Err(CaptureError::Invalid("content key collision"));
        }
        let old_state = read_state(&directory, &existing.state_hash)?;
        if old_state != input.state {
            return Err(CaptureError::Invalid("content key collision"));
        }
        if existing.status == "ready" && is_ready(config_dir, &sound_id) {
            if let Some(name) = input
                .sound_name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                && existing.name != name
            {
                let mut updated = existing;
                updated.name = name.to_owned();
                let pending = directory.join("manifest.pending.json");
                write_synced(&pending, &serde_json::to_vec_pretty(&updated)?)?;
                std::fs::rename(&pending, directory.join("manifest.json"))?;
                sync_dir(&directory)?;
                return stored_from_manifest(updated);
            }
            return stored_from_manifest(existing);
        }
        return upsert_preview(directory, existing, input, state_hash);
    }

    let temporary = root.join(format!(".{sound_id}.{}.tmp", uuid::Uuid::new_v4()));
    std::fs::create_dir(&temporary)?;
    let result = (|| {
        let state_path = temporary.join("state.bin");
        write_synced(&state_path, &input.state)?;

        let (preview_hash, preview_file, status) = write_preview(&temporary, &input)?;
        let name = input
            .sound_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map_or_else(
                || format!("{} sound {}", input.plugin_name, &sound_id[..8]),
                str::to_owned,
            );
        let manifest = SoundManifest {
            version: MANIFEST_VERSION,
            sound_id: sound_id.clone(),
            name,
            plugin_id: input.plugin_id.clone(),
            plugin_name: input.plugin_name.clone(),
            vendor: input.vendor.clone(),
            format: input.format.clone(),
            plugin_version: input.plugin_version.clone(),
            state_hash: state_hash.clone(),
            preview_hash: preview_hash.clone(),
            preview_file,
            sample_rate: input.sample_rate,
            channels: input.channels,
            frames: input.audio.len() / usize::from(input.channels.max(1)),
            probe: normalized_probe(input.probe.clone(), status),
            analysis: input.analysis.clone(),
            embedding: input.embedding.clone(),
            status: status.to_owned(),
        };
        let manifest_path = temporary.join("manifest.json");
        write_synced(&manifest_path, &serde_json::to_vec_pretty(&manifest)?)?;
        sync_dir(&temporary)?;
        match std::fs::rename(&temporary, &directory) {
            Ok(()) => {}
            Err(error) if directory.is_dir() => {
                let _ = std::fs::remove_dir_all(&temporary);
                return read_stored(&directory).map_err(|_| CaptureError::Io(error));
            }
            Err(error) => return Err(CaptureError::Io(error)),
        }
        sync_dir(&root)?;
        stored_from_manifest(manifest)
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&temporary);
    }
    result
}

/// Derives the stable sound key without reading or writing the library.
pub(crate) fn capture_id(plugin_id: &str, state_hash: &str, probe_version: &str) -> String {
    let mut key = blake3::Hasher::new();
    let canonical_id = match plugin_id.split_once(':') {
        Some((backend, _)) if backend.eq_ignore_ascii_case("vst3") => {
            plugin_id.to_ascii_lowercase()
        }
        _ => plugin_id.to_owned(),
    };
    key.update(canonical_id.as_bytes());
    key.update(&[0]);
    key.update(state_hash.as_bytes());
    key.update(&[0]);
    key.update(probe_version.as_bytes());
    key.finalize().to_hex().to_string()
}

/// Reports whether a sound with this content key has a complete ready preview.
pub(crate) fn is_ready(config_dir: &Path, sound_id: &str) -> bool {
    if sound_id.len() != 64 || !sound_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return false;
    }
    let directory = config_dir.join(CAPTURED_DIR).join(sound_id);
    read_manifest(&directory).is_ok_and(|manifest| {
        manifest.sound_id == sound_id
            && manifest.status == "ready"
            && manifest.preview_file.is_some()
            && manifest.preview_hash.is_some()
            && preview_path(config_dir, sound_id).is_some()
            && read_state(&directory, &manifest.state_hash).is_ok()
    })
}

/// Loads the immutable state already published for a captured sound.
pub(crate) fn load_captured_state(
    config_dir: &Path,
    sound_id: &str,
    expected_state_hash: &str,
) -> Result<Vec<u8>, CaptureError> {
    if !valid_hash(sound_id) || !valid_hash(expected_state_hash) {
        return Err(CaptureError::Invalid("sound state identifier"));
    }
    let directory = config_dir.join(CAPTURED_DIR).join(sound_id);
    let manifest = read_manifest(&directory)?;
    if manifest.sound_id != sound_id || manifest.state_hash != expected_state_hash {
        return Err(CaptureError::Invalid("captured state changed"));
    }
    read_state(&directory, expected_state_hash)
}

/// Reports whether a ready captured sound already has an embedding in `space`.
pub(crate) fn has_embedding_for_space(
    config_dir: &Path,
    sound_id: &str,
    space: &crate::sound_embedding::SoundEmbeddingSpace,
) -> bool {
    if !valid_hash(sound_id) {
        return false;
    }
    let directory = config_dir.join(CAPTURED_DIR).join(sound_id);
    read_manifest(&directory).is_ok_and(|manifest| {
        manifest.sound_id == sound_id
            && manifest.status == "ready"
            && manifest
                .embedding
                .is_some_and(|embedding| embedding.matches_space(space))
    })
}

/// Returns a verified preview path and its content hash as one snapshot.
pub(crate) fn preview_snapshot(config_dir: &Path, sound_id: &str) -> Option<(PathBuf, String)> {
    if !valid_hash(sound_id) {
        return None;
    }
    let directory = config_dir.join(CAPTURED_DIR).join(sound_id);
    let manifest = read_manifest(&directory).ok()?;
    if manifest.sound_id != sound_id || manifest.status != "ready" {
        return None;
    }
    let hash = manifest.preview_hash.as_ref()?;
    let file = manifest.preview_file.as_ref()?;
    if file != &format!("preview-{hash}.wav") {
        return None;
    }
    let path = directory.join(file);
    let metadata = std::fs::metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_PREVIEW_BYTES {
        return None;
    }
    let wav = read_bounded(&path, MAX_PREVIEW_BYTES).ok()?;
    (blake3::hash(&wav).to_hex().as_str() == hash).then(|| (path, hash.clone()))
}

/// Returns the private local WAV path for an already ready captured sound.
pub(crate) fn preview_path(config_dir: &Path, sound_id: &str) -> Option<PathBuf> {
    preview_snapshot(config_dir, sound_id).map(|(path, _)| path)
}

/// Attaches a validated audio vector if its source preview has not changed.
pub(crate) fn update_embedding(
    config_dir: &Path,
    sound_id: &str,
    source_preview_hash: &str,
    embedding: SoundEmbedding,
) -> Result<(), CaptureError> {
    validate_embedding(&embedding)?;
    if !valid_hash(sound_id) || !valid_hash(source_preview_hash) {
        return Err(CaptureError::Invalid("sound or preview identifier"));
    }
    let directory = config_dir.join(CAPTURED_DIR).join(sound_id);
    let root = config_dir.join(CAPTURED_DIR);
    std::fs::create_dir_all(root.join(".locks"))?;
    let _lock = sound_lock(&root, sound_id)?;
    let mut manifest = read_manifest(&directory)?;
    if manifest.sound_id != sound_id || manifest.status != "ready" {
        return Err(CaptureError::Invalid("sound is not ready for embedding"));
    }
    if manifest.preview_hash.as_deref() != Some(source_preview_hash) {
        return Err(CaptureError::Invalid("preview changed during embedding"));
    }
    let state = read_state(&directory, &manifest.state_hash)?;
    if state.is_empty() {
        return Err(CaptureError::Invalid("state is empty"));
    }
    let path = preview_path(config_dir, sound_id)
        .ok_or(CaptureError::Invalid("preview WAV is unavailable"))?;
    let wav = read_bounded(&path, MAX_PREVIEW_BYTES)?;
    if blake3::hash(&wav).to_hex().as_str() != source_preview_hash {
        return Err(CaptureError::Invalid("preview WAV digest mismatch"));
    }
    manifest.embedding = Some(embedding);
    if let Some(conditions) = manifest.probe.conditions.as_object_mut()
        && conditions.contains_key("capture_pending")
    {
        conditions.insert("capture_pending".to_owned(), serde_json::Value::Bool(false));
    }
    let pending = directory.join(format!(".manifest.{}.tmp", uuid::Uuid::new_v4()));
    write_synced(&pending, &serde_json::to_vec_pretty(&manifest)?)?;
    std::fs::rename(&pending, directory.join("manifest.json"))?;
    sync_dir(&directory)?;
    Ok(())
}

fn validate_embedding(embedding: &SoundEmbedding) -> Result<(), CaptureError> {
    if embedding.model_id.trim().is_empty()
        || embedding.revision.trim().is_empty()
        || embedding.space_profile.trim().is_empty()
        || embedding.normalization != "l2"
        || embedding.dimensions == 0
        || embedding.dimensions != embedding.vector.len()
        || embedding.vector.iter().any(|value| !value.is_finite())
    {
        return Err(CaptureError::Invalid("embedding metadata"));
    }
    let norm = embedding
        .vector
        .iter()
        .map(|value| f64::from(*value).powi(2))
        .sum::<f64>()
        .sqrt();
    if !norm.is_finite() || (norm - 1.0).abs() > 1e-3 {
        return Err(CaptureError::Invalid("embedding is not normalized"));
    }
    Ok(())
}

/// Reads and validates one stored manifest from its private directory.
pub(crate) fn read_stored(directory: &Path) -> Result<StoredSound, CaptureError> {
    let manifest = read_manifest(directory)?;
    stored_from_manifest(manifest)
}

/// Updates a known preset label without replacing its captured state or preview.
pub(crate) fn set_captured_sound_name(
    config_dir: &Path,
    sound_id: &str,
    name: &str,
) -> Result<(), CaptureError> {
    let name = name.trim();
    if !valid_hash(sound_id) || name.is_empty() || name.len() > 1024 {
        return Err(CaptureError::Invalid("sound identifier or name"));
    }
    let root = config_dir.join(CAPTURED_DIR);
    let _lock = sound_lock(&root, sound_id)?;
    let directory = root.join(sound_id);
    let mut manifest = read_manifest(&directory)?;
    read_state(&directory, &manifest.state_hash)?;
    if manifest.name == name {
        return Ok(());
    }
    manifest.name = name.to_owned();
    let pending = directory.join(format!(".manifest.{}.tmp", uuid::Uuid::new_v4()));
    write_synced(&pending, &serde_json::to_vec_pretty(&manifest)?)?;
    std::fs::rename(&pending, directory.join("manifest.json"))?;
    sync_dir(&directory)?;
    Ok(())
}

fn stored_from_manifest(manifest: SoundManifest) -> Result<StoredSound, CaptureError> {
    let plugin_id = if manifest.probe.conditions["needs_catalog"] == true
        && manifest.plugin_id.contains(['/', '\\'])
    {
        "vst3:pending-catalog".to_owned()
    } else {
        manifest.plugin_id.clone()
    };
    Ok(StoredSound {
        sound_id: manifest.sound_id,
        name: manifest.name,
        plugin_id,
        plugin_name: manifest.plugin_name,
        ready: manifest.status == "ready",
        probe: manifest.probe,
        analysis: manifest.analysis,
        preview_hash: manifest.preview_hash,
        state_hash: manifest.state_hash,
    })
}

/// Loads the private manifest for Agent metadata or internal matching.
pub(crate) fn read_manifest(directory: &Path) -> Result<SoundManifest, CaptureError> {
    let bytes = read_bounded(&directory.join("manifest.json"), MAX_MANIFEST_BYTES)?;
    let manifest: SoundManifest = serde_json::from_slice(&bytes)?;
    validate_manifest(directory, &manifest)?;
    Ok(manifest)
}

/// Looks up a sound by its stable ID, following validated catalog-alias markers.
///
/// Search omits resolved aliases, but callers may still hold an ID returned
/// before catalog resolution. Such IDs resolve to the canonical manifest only
/// when each alias and target contain the same verified state.
pub(crate) fn captured_sound_by_id(
    config_dir: &Path,
    sound_id: &str,
) -> Option<(SoundManifest, PathBuf)> {
    if !valid_hash(sound_id) {
        return None;
    }
    let root = config_dir.join(CAPTURED_DIR);
    let mut current_id = sound_id.to_owned();
    let mut visited = std::collections::HashSet::new();

    for hop in 0..=MAX_RESOLVED_ALIAS_HOPS {
        if !visited.insert(current_id.clone()) {
            return None;
        }
        let directory = root.join(&current_id);
        let manifest = read_manifest(&directory).ok()?;
        if manifest.sound_id != current_id {
            return None;
        }

        let condition_target = manifest.probe.conditions["resolved_to"]
            .as_str()
            .map(str::to_owned);
        let marker_path = directory.join("resolved-to");
        let marker_target = match read_bounded(&marker_path, 64) {
            Ok(bytes) => Some(String::from_utf8(bytes).ok()?),
            Err(CaptureError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return None,
        };
        if let (Some(condition), Some(marker)) = (&condition_target, &marker_target)
            && condition != marker
        {
            return None;
        }
        let Some(target_id) = marker_target.or(condition_target) else {
            return Some((manifest, directory));
        };
        if hop == MAX_RESOLVED_ALIAS_HOPS
            || manifest.format != "vst3"
            || manifest.probe.conditions["needs_catalog"] != true
            || !valid_hash(&target_id)
            || target_id == current_id
        {
            return None;
        }

        // IDs from a marker are syntax-checked before they become a path. Verify
        // the alias and destination blobs at each hop so a forged marker cannot
        // redirect an old ID to another state.
        let target_directory = root.join(&target_id);
        let target_manifest = read_manifest(&target_directory).ok()?;
        if target_manifest.sound_id != target_id
            || manifest.state_hash != target_manifest.state_hash
            || read_state(&directory, &manifest.state_hash).ok()?
                != read_state(&target_directory, &target_manifest.state_hash).ok()?
        {
            return None;
        }
        current_id = target_id;
    }
    None
}

/// Lists valid, ready captured sounds without exposing their local paths.
pub(crate) fn list_captured_sounds(config_dir: &Path) -> Vec<(SoundManifest, PathBuf)> {
    let root = config_dir.join(CAPTURED_DIR);
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            if !entry.file_type().ok()?.is_dir() {
                return None;
            }
            let directory = entry.path();
            let manifest = read_manifest(&directory).ok()?;
            if manifest.probe.conditions["resolved_to"].is_string() {
                return None;
            }
            if read_bounded(&directory.join("resolved-to"), 64)
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .is_some_and(|id| valid_hash(&id))
            {
                return None;
            }
            (directory.file_name()?.to_string_lossy() == manifest.sound_id)
                .then_some((manifest, directory))
        })
        .collect()
}

/// Marks a retained state-only catalog alias as resolved after its canonical sound is ready.
pub(crate) fn mark_capture_resolved(
    config_dir: &Path,
    sound_id: &str,
    canonical_sound_id: &str,
) -> Result<(), CaptureError> {
    if !valid_hash(sound_id) || !valid_hash(canonical_sound_id) {
        return Err(CaptureError::Invalid("sound identifier"));
    }
    if sound_id == canonical_sound_id {
        return Ok(());
    }
    let root = config_dir.join(CAPTURED_DIR);
    let _lock = sound_lock(&root, sound_id)?;
    let directory = root.join(sound_id);
    let manifest = read_manifest(&directory)?;
    let marker = directory.join("resolved-to");
    if marker.exists() {
        let resolved = read_bounded(&marker, 64)?;
        return if resolved == canonical_sound_id.as_bytes() {
            Ok(())
        } else {
            Err(CaptureError::Invalid("capture alias already resolved"))
        };
    }
    if manifest.probe.conditions["needs_catalog"] != true {
        return Err(CaptureError::Invalid(
            "source is not a pending catalog alias",
        ));
    }
    if manifest.state_hash != read_manifest(&root.join(canonical_sound_id))?.state_hash
        || !is_ready(config_dir, canonical_sound_id)
        || read_state(&directory, &manifest.state_hash)?
            != read_state(&root.join(canonical_sound_id), &manifest.state_hash)?
    {
        return Err(CaptureError::Invalid(
            "canonical capture does not match state",
        ));
    }
    let pending = directory.join("resolved-to.pending");
    write_synced(&pending, canonical_sound_id.as_bytes())?;
    std::fs::rename(&pending, marker)?;
    sync_dir(&directory)?;
    Ok(())
}

/// Clears native capture retry status when a matching active-space vector already exists.
pub(crate) fn mark_capture_embedding_present(
    config_dir: &Path,
    sound_id: &str,
) -> Result<(), CaptureError> {
    if !valid_hash(sound_id) {
        return Err(CaptureError::Invalid("sound identifier"));
    }
    let root = config_dir.join(CAPTURED_DIR);
    let _lock = sound_lock(&root, sound_id)?;
    let directory = root.join(sound_id);
    let mut manifest = read_manifest(&directory)?;
    if manifest.status != "ready" || !is_ready(config_dir, sound_id) || manifest.embedding.is_none()
    {
        return Err(CaptureError::Invalid("capture embedding is not ready"));
    }
    if manifest.probe.conditions["capture_pending"] != true {
        return Ok(());
    }
    let Some(conditions) = manifest.probe.conditions.as_object_mut() else {
        return Err(CaptureError::Invalid("capture conditions are invalid"));
    };
    conditions.insert("capture_pending".to_owned(), serde_json::Value::Bool(false));
    let pending = directory.join(format!(".manifest.{}.tmp", uuid::Uuid::new_v4()));
    write_synced(&pending, &serde_json::to_vec_pretty(&manifest)?)?;
    std::fs::rename(&pending, directory.join("manifest.json"))?;
    sync_dir(&directory)?;
    Ok(())
}

/// Reads opaque state and verifies its declared digest.
pub(crate) fn read_state(directory: &Path, expected_hash: &str) -> Result<Vec<u8>, CaptureError> {
    if !valid_hash(expected_hash) {
        return Err(CaptureError::Invalid("state digest format"));
    }
    let bytes = read_bounded(&directory.join("state.bin"), MAX_STATE_BYTES as u64 + 1)?;
    if bytes.is_empty()
        || bytes.len() > MAX_STATE_BYTES
        || blake3::hash(&bytes).to_hex().as_str() != expected_hash
    {
        return Err(CaptureError::Invalid("state digest mismatch"));
    }
    Ok(bytes)
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, CaptureError> {
    use std::io::Read;
    let file = std::fs::File::open(path)?;
    let metadata = file.metadata()?;
    if metadata.len() > limit {
        return Err(CaptureError::Invalid("file exceeds size limit"));
    }
    let mut bytes = Vec::with_capacity(metadata.len().min(limit) as usize);
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(CaptureError::Invalid("file exceeds size limit"));
    }
    Ok(bytes)
}

fn valid_hash(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn validate_manifest(directory: &Path, manifest: &SoundManifest) -> Result<(), CaptureError> {
    let pending_vst3_alias = manifest.format == "vst3"
        && manifest.probe.status == "needs_probe"
        && manifest.probe.conditions["needs_catalog"] == true;
    let identity_ok = matches!(manifest.format.as_str(), "vst3" | "au")
        && (manifest.format == "vst3") == manifest.plugin_id.starts_with("vst3:")
        && (manifest.format == "au") == manifest.plugin_id.starts_with("au:")
        && manifest.plugin_id.len() <= 256
        && !manifest
            .plugin_id
            .bytes()
            .any(|byte| byte.is_ascii_control())
        && (!manifest.plugin_id.contains(['/', '\\']) || pending_vst3_alias);
    let canonical_vst3 = manifest.format != "vst3"
        || (pending_vst3_alias
            && manifest
                .plugin_id
                .strip_prefix("vst3:")
                .is_some_and(|alias| {
                    !alias.is_empty()
                        && alias.len() <= 250
                        && !alias.bytes().any(|byte| byte.is_ascii_control())
                }))
        || manifest
            .plugin_id
            .strip_prefix("vst3:")
            .is_some_and(|class| {
                class.len() == 32 && class.bytes().all(|byte| byte.is_ascii_hexdigit())
            });
    if manifest.version != MANIFEST_VERSION
        || directory
            .file_name()
            .is_none_or(|name| name != manifest.sound_id.as_str())
        || !valid_hash(&manifest.sound_id)
        || !valid_hash(&manifest.state_hash)
        || !identity_ok
        || !canonical_vst3
        || manifest.name.trim().is_empty()
        || manifest.name.len() > 1024
        || manifest.plugin_name.trim().is_empty()
        || manifest.plugin_name.len() > 512
        || manifest.probe.version.trim().is_empty()
        || manifest.probe.version.len() > 128
        || manifest.probe.status != manifest.status
        || capture_id(
            &manifest.plugin_id,
            &manifest.state_hash,
            &manifest.probe.version,
        ) != manifest.sound_id
        || serde_json::to_vec(&manifest.analysis)?.len() > 1024 * 1024
        || serde_json::to_vec(&manifest.probe.conditions)?.len() > 1024 * 1024
    {
        return Err(CaptureError::Invalid("manifest metadata"));
    }
    match manifest.status.as_str() {
        "ready" => {
            let (Some(hash), Some(file)) = (&manifest.preview_hash, &manifest.preview_file) else {
                return Err(CaptureError::Invalid("ready manifest has no preview"));
            };
            if !valid_hash(hash)
                || file != &format!("preview-{hash}.wav")
                || !(1..=2).contains(&manifest.channels)
                || manifest.sample_rate == 0
                || manifest.frames == 0
                || manifest.frames > MAX_AUDIO_FRAMES
            {
                return Err(CaptureError::Invalid("preview metadata"));
            }
        }
        "needs_probe" | "silent" | "unavailable" => {
            if manifest.status != "silent"
                && (manifest.preview_hash.is_some() || manifest.preview_file.is_some())
            {
                return Err(CaptureError::Invalid("state-only preview metadata"));
            }
            if manifest.status == "silent"
                && (manifest.preview_hash.is_some() || manifest.preview_file.is_some())
            {
                return Err(CaptureError::Invalid("silent preview metadata"));
            }
        }
        _ => return Err(CaptureError::Invalid("manifest status")),
    }
    if let Some(embedding) = &manifest.embedding {
        validate_embedding(embedding)?;
    }
    Ok(())
}

fn sound_lock(root: &Path, sound_id: &str) -> Result<std::fs::File, CaptureError> {
    if !valid_hash(sound_id) {
        return Err(CaptureError::Invalid("sound identifier"));
    }
    let lock_dir = root.join(".locks");
    std::fs::create_dir_all(&lock_dir)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(lock_dir.join(format!("{sound_id}.lock")))?;
    for _ in 0..100 {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(CaptureError::Io(error)),
        }
    }
    Err(CaptureError::Io(std::io::Error::new(
        std::io::ErrorKind::WouldBlock,
        "captured sound is being updated",
    )))
}

fn validate(input: &CaptureInput) -> Result<(), CaptureError> {
    if input.plugin_id.trim().is_empty()
        || input.plugin_name.trim().is_empty()
        || input.plugin_id.len() > 256
        || input.plugin_name.len() > 512
        || input
            .sound_name
            .as_deref()
            .is_some_and(|name| name.trim().len() > 1024)
        || input.probe.version.trim().is_empty()
        || input.probe.version.len() > 128
        || input.state.is_empty()
        || input.state.len() > MAX_STATE_BYTES
    {
        return Err(CaptureError::Invalid(
            "plugin identity, probe version, or state",
        ));
    }
    let pending_vst3_alias = input.format == "vst3"
        && input.probe.status == "needs_probe"
        && input.probe.conditions["needs_catalog"] == true;
    if !matches!(input.format.as_str(), "vst3" | "au")
        || !(input.plugin_id.starts_with("vst3:") || input.plugin_id.starts_with("au:"))
        || (input.format == "vst3") != input.plugin_id.starts_with("vst3:")
        || (input.plugin_id.bytes().any(|byte| byte.is_ascii_control())
            || (input.plugin_id.contains(['/', '\\']) && !pending_vst3_alias))
    {
        return Err(CaptureError::Invalid("backend-qualified plugin identity"));
    }
    if input.format == "vst3"
        && !pending_vst3_alias
        && !input.plugin_id.strip_prefix("vst3:").is_some_and(|class| {
            class.len() == 32 && class.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
    {
        return Err(CaptureError::Invalid("canonical VST3 class ID"));
    }
    if input.probe.status.trim().is_empty() || input.probe.status.len() > 64 {
        return Err(CaptureError::Invalid("probe status"));
    }
    if serde_json::to_vec(&input.probe.conditions)?.len() > 1024 * 1024
        || serde_json::to_vec(&input.analysis)?.len() > 1024 * 1024
    {
        return Err(CaptureError::Invalid(
            "analysis or probe metadata is too large",
        ));
    }
    if !input.audio.is_empty()
        && (!(1..=2).contains(&input.channels)
            || input.sample_rate == 0
            || !input
                .audio
                .len()
                .is_multiple_of(usize::from(input.channels))
            || input.audio.len() / usize::from(input.channels) > MAX_AUDIO_FRAMES)
    {
        return Err(CaptureError::Invalid("preview audio format"));
    }
    Ok(())
}

fn write_synced(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn write_preview(
    directory: &Path,
    input: &CaptureInput,
) -> Result<(Option<String>, Option<String>, &'static str), CaptureError> {
    if !input.probe.status.eq_ignore_ascii_case("ready") {
        return Ok((
            None,
            None,
            if input.probe.status == "needs_probe" {
                "needs_probe"
            } else {
                "unavailable"
            },
        ));
    }
    if input.audio.iter().any(|sample| !sample.is_finite()) {
        return Ok((None, None, "unavailable"));
    }
    // Match float-dsp's -60 dBFS full-span silence threshold. A plug-in that
    // returns only idle noise at or below this level must not become a ready
    // audition preview.
    const SILENCE_PEAK_THRESHOLD: f32 = 0.001;
    if input.audio.is_empty()
        || input
            .audio
            .iter()
            .all(|sample| sample.abs() <= SILENCE_PEAK_THRESHOLD)
    {
        return Ok((None, None, "silent"));
    }
    let spec = hound::WavSpec {
        channels: input.channels,
        sample_rate: input.sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let staging = directory.join(format!(".{}.pending.wav", uuid::Uuid::new_v4()));
    let mut writer = hound::WavWriter::create(&staging, spec)?;
    for sample in &input.audio {
        writer.write_sample(*sample)?;
    }
    writer.finalize()?;
    sync_file(&staging)?;
    let hash = blake3::hash(&std::fs::read(&staging)?).to_hex().to_string();
    let file = format!("preview-{hash}.wav");
    publish_preview(&staging, &directory.join(&file), &hash)?;
    Ok((Some(hash), Some(file), "ready"))
}

fn publish_preview(staging: &Path, destination: &Path, expected_hash: &str) -> std::io::Result<()> {
    if destination.exists() {
        let existing_matches = read_bounded(destination, MAX_PREVIEW_BYTES)
            .is_ok_and(|bytes| blake3::hash(&bytes).to_hex().as_str() == expected_hash);
        if existing_matches {
            return std::fs::remove_file(staging);
        }

        let backup = destination.with_file_name(format!(
            ".{}.{}.damaged",
            destination
                .file_name()
                .unwrap_or_default()
                .to_string_lossy(),
            uuid::Uuid::new_v4()
        ));
        std::fs::rename(destination, &backup)?;
        if let Err(error) = std::fs::rename(staging, destination) {
            let _ = std::fs::rename(&backup, destination);
            return Err(error);
        }
        std::fs::remove_file(backup)?;
        return Ok(());
    }
    std::fs::rename(staging, destination)
}

fn normalized_probe(mut probe: ProbeInfo, status: &str) -> ProbeInfo {
    probe.status = status.to_owned();
    if status == "silent" && probe.error_class.is_none() {
        probe.error_class = Some("silent_audio".to_owned());
    } else if status == "unavailable" && probe.error_class.is_none() {
        probe.error_class = Some("preview_unavailable".to_owned());
    }
    probe
}

fn upsert_preview(
    directory: PathBuf,
    mut old: SoundManifest,
    input: CaptureInput,
    state_hash: String,
) -> Result<StoredSound, CaptureError> {
    let (preview_hash, preview_file, status) = write_preview(&directory, &input)?;
    let name = input
        .sound_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map_or_else(|| old.name.clone(), str::to_owned);
    old.name = name;
    old.preview_hash = preview_hash;
    old.preview_file = preview_file;
    old.sample_rate = input.sample_rate;
    old.channels = input.channels;
    old.frames = input.audio.len() / usize::from(input.channels.max(1));
    old.probe = normalized_probe(input.probe, status);
    old.analysis = input.analysis;
    old.embedding = input.embedding;
    old.status = status.to_owned();
    old.state_hash = state_hash;
    let pending = directory.join("manifest.pending.json");
    write_synced(&pending, &serde_json::to_vec_pretty(&old)?)?;
    std::fs::rename(&pending, directory.join("manifest.json"))?;
    sync_dir(&directory)?;
    stored_from_manifest(old)
}

fn sync_file(path: &Path) -> std::io::Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)?
        .sync_all()
}

fn sync_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        std::fs::File::open(path)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn input() -> CaptureInput {
        CaptureInput {
            plugin_id: "au:aufx:test:vend".into(),
            plugin_name: "Test AU".into(),
            vendor: Some("Vendor".into()),
            format: "au".into(),
            plugin_version: Some("1.2".into()),
            sound_name: Some("Warm Pad".into()),
            state: vec![1, 2, 3, 4],
            audio: vec![0.1, -0.1, 0.2, -0.2],
            sample_rate: 48_000,
            channels: 2,
            probe: ProbeInfo {
                version: "probe-1".into(),
                conditions: json!({"notes":[60]}),
                status: "ready".into(),
                error_class: None,
            },
            analysis: json!({"peak":0.2,"rms":0.158}),
            embedding: Some(SoundEmbedding {
                model_id: "m".into(),
                revision: "1".into(),
                normalization: "l2".into(),
                prompt: None,
                preprocessing: Some("audio16kmono".into()),
                dimensions: 768,
                space_profile: "float-sound-search-v1".into(),
                vector: vec![1.0 / 768.0_f32.sqrt(); 768],
            }),
        }
    }

    fn directory(config_dir: &Path, sound_id: &str) -> PathBuf {
        config_dir.join(CAPTURED_DIR).join(sound_id)
    }

    #[test]
    fn sync_file_uses_write_access_without_changing_existing_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("already-written.bin");
        let expected = b"keep these captured bytes intact";
        std::fs::write(&path, expected).unwrap();

        sync_file(&path).unwrap();

        assert_eq!(std::fs::read(path).unwrap(), expected);
    }

    #[test]
    fn stores_deduplicates_and_verifies_captured_sound() {
        let dir = tempfile::tempdir().unwrap();
        let first = store_captured_sound(dir.path(), input()).unwrap();
        let second = store_captured_sound(dir.path(), input()).unwrap();
        assert_eq!(first.sound_id, second.sound_id);
        assert_eq!(first.preview_hash, second.preview_hash);
        let sound_dir = directory(dir.path(), &first.sound_id);
        let state = read_state(&sound_dir, &first.state_hash).unwrap();
        assert_eq!(state, [1, 2, 3, 4]);
        let manifest = read_manifest(&sound_dir).unwrap();
        assert_eq!(manifest.plugin_id, "au:aufx:test:vend");
        assert_eq!(manifest.status, "ready");
    }

    #[test]
    fn retains_state_but_does_not_publish_silent_or_nonfinite_preview() {
        let mut silent = input();
        silent.audio.fill(0.0);
        let dir = tempfile::tempdir().unwrap();
        let stored = store_captured_sound(dir.path(), silent).unwrap();
        assert!(!stored.ready);
        let sound_dir = directory(dir.path(), &stored.sound_id);
        assert_eq!(read_manifest(&sound_dir).unwrap().status, "silent");
        let mut nonfinite = input();
        nonfinite.audio[0] = f32::NAN;
        let dir = tempfile::tempdir().unwrap();
        let stored = store_captured_sound(dir.path(), nonfinite).unwrap();
        assert!(!stored.ready);
        assert!(
            read_manifest(&directory(dir.path(), &stored.sound_id))
                .unwrap()
                .preview_file
                .is_none()
        );
        let mut mismatch = input();
        mismatch.format = "vst3".into();
        assert!(matches!(validate(&mismatch), Err(CaptureError::Invalid(_))));
    }

    #[test]
    fn rejects_full_span_idle_noise_at_minus_sixty_dbfs_but_accepts_audible_audio() {
        let dir = tempfile::tempdir().unwrap();
        let mut idle_noise = input();
        idle_noise.audio = (0..4_800)
            .map(|sample| if sample % 2 == 0 { 0.001 } else { -0.001 })
            .collect();
        idle_noise.sample_rate = 48_000;
        idle_noise.channels = 1;
        let silent = store_captured_sound(dir.path(), idle_noise).unwrap();
        assert!(!silent.ready);
        assert_eq!(silent.probe.status, "silent");
        assert!(silent.preview_hash.is_none());

        let audible = store_captured_sound(dir.path(), input()).unwrap();
        assert!(audible.ready);
        assert_eq!(audible.probe.status, "ready");
        assert!(audible.preview_hash.is_some());
    }

    #[test]
    fn explicit_name_updates_ready_sound_and_background_probe_preserves_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut initial = input();
        initial.sound_name = None;
        let stored = store_captured_sound(dir.path(), initial.clone()).unwrap();
        assert!(stored.ready);

        let mut named = initial.clone();
        named.sound_name = Some("User Preset Name".into());
        let updated = store_captured_sound(dir.path(), named).unwrap();
        assert_eq!(updated.name, "User Preset Name");

        let mut oversized = initial.clone();
        oversized.sound_name = Some("x".repeat(1025));
        assert!(store_captured_sound(dir.path(), oversized).is_err());

        let background = store_captured_sound(dir.path(), initial).unwrap();
        assert_eq!(background.name, "User Preset Name");
        let manifest = read_manifest(&directory(dir.path(), &stored.sound_id)).unwrap();
        assert_eq!(manifest.name, "User Preset Name");
    }

    #[test]
    fn retries_a_failed_probe_without_replacing_opaque_state() {
        let dir = tempfile::tempdir().unwrap();
        let mut failed = input();
        failed.audio.clear();
        failed.probe.status = "needs_probe".into();
        let initial = store_captured_sound(dir.path(), failed).unwrap();
        assert!(!initial.ready);
        let ready = store_captured_sound(dir.path(), input()).unwrap();
        assert_eq!(initial.sound_id, ready.sound_id);
        assert!(ready.ready);
        assert_eq!(
            read_state(&directory(dir.path(), &ready.sound_id), &ready.state_hash).unwrap(),
            [1, 2, 3, 4]
        );
    }

    #[test]
    fn embedding_update_preserves_state_and_verifies_preview_hash() {
        let dir = tempfile::tempdir().unwrap();
        let mut sound = input();
        sound.embedding = None;
        sound.probe.conditions["capture_pending"] = serde_json::Value::Bool(true);
        let stored = store_captured_sound(dir.path(), sound).unwrap();
        let (path, source_preview_hash) = preview_snapshot(dir.path(), &stored.sound_id).unwrap();
        let embedding = input().embedding.unwrap();
        update_embedding(
            dir.path(),
            &stored.sound_id,
            &source_preview_hash,
            embedding.clone(),
        )
        .unwrap();
        let sound_dir = directory(dir.path(), &stored.sound_id);
        let manifest = read_manifest(&sound_dir).unwrap();
        assert_eq!(manifest.embedding, Some(embedding));
        assert_eq!(manifest.probe.conditions["capture_pending"], false);
        assert!(std::fs::read(path).unwrap().len() > 44);
        assert_eq!(
            read_state(&sound_dir, &stored.state_hash).unwrap(),
            [1, 2, 3, 4]
        );
        assert!(is_ready(dir.path(), &stored.sound_id));
    }

    #[test]
    fn embedding_from_old_preview_is_rejected_after_preview_recapture() {
        let dir = tempfile::tempdir().unwrap();
        let mut original = input();
        original.embedding = None;
        let stored = store_captured_sound(dir.path(), original).unwrap();
        let (old_preview, old_hash) = preview_snapshot(dir.path(), &stored.sound_id).unwrap();
        std::fs::remove_file(old_preview).unwrap();

        let mut recaptured_audio = input();
        recaptured_audio.embedding = None;
        recaptured_audio.audio = vec![0.4, -0.4, 0.5, -0.5];
        let recaptured = store_captured_sound(dir.path(), recaptured_audio).unwrap();
        assert_eq!(recaptured.sound_id, stored.sound_id);
        assert_ne!(recaptured.preview_hash.as_deref(), Some(old_hash.as_str()));

        let sound_dir = directory(dir.path(), &stored.sound_id);
        assert!(
            update_embedding(
                dir.path(),
                &stored.sound_id,
                &old_hash,
                input().embedding.clone().unwrap(),
            )
            .is_err()
        );
        let mut manifest = read_manifest(&sound_dir).unwrap();
        assert_eq!(manifest.preview_hash, recaptured.preview_hash);
        assert!(manifest.embedding.is_none());

        let (new_preview, new_hash) = preview_snapshot(dir.path(), &stored.sound_id).unwrap();
        assert_eq!(new_hash, recaptured.preview_hash.unwrap());
        assert!(new_preview.exists());
        let embedding = input().embedding.unwrap();
        update_embedding(dir.path(), &stored.sound_id, &new_hash, embedding.clone()).unwrap();
        manifest = read_manifest(&sound_dir).unwrap();
        assert_eq!(manifest.embedding, Some(embedding));
    }

    #[test]
    fn cached_embedding_only_matches_the_full_active_space_identity() {
        let dir = tempfile::tempdir().unwrap();
        let stored = store_captured_sound(dir.path(), input()).unwrap();
        let expected = crate::sound_embedding::SoundEmbeddingSpace {
            model_id: "m".into(),
            revision: "1".into(),
            profile: "float-sound-search-v1".into(),
            dimensions: 768,
            normalization: "l2".into(),
        };
        assert!(has_embedding_for_space(
            dir.path(),
            &stored.sound_id,
            &expected
        ));

        let mut stale_revision = expected.clone();
        stale_revision.revision = "2".into();
        assert!(!has_embedding_for_space(
            dir.path(),
            &stored.sound_id,
            &stale_revision
        ));

        let mut stale_model = expected.clone();
        stale_model.model_id = "other-model".into();
        assert!(!has_embedding_for_space(
            dir.path(),
            &stored.sound_id,
            &stale_model
        ));

        let mut stale_profile = expected.clone();
        stale_profile.profile = "future-profile".into();
        assert!(!has_embedding_for_space(
            dir.path(),
            &stored.sound_id,
            &stale_profile
        ));

        let mut stale_dimensions = expected.clone();
        stale_dimensions.dimensions = 384;
        assert!(!has_embedding_for_space(
            dir.path(),
            &stored.sound_id,
            &stale_dimensions
        ));

        let mut stale_normalization = expected;
        stale_normalization.normalization = "none".into();
        assert!(!has_embedding_for_space(
            dir.path(),
            &stored.sound_id,
            &stale_normalization
        ));
    }

    #[test]
    fn state_only_sounds_remain_readable_and_have_no_preview() {
        let dir = tempfile::tempdir().unwrap();
        let mut input = input();
        input.audio.clear();
        input.probe.status = "needs_probe".into();
        let stored = store_captured_sound(dir.path(), input).unwrap();
        let sound_dir = directory(dir.path(), &stored.sound_id);
        assert_eq!(read_manifest(&sound_dir).unwrap().status, "needs_probe");
        assert_eq!(
            read_state(&sound_dir, &stored.state_hash).unwrap(),
            [1, 2, 3, 4]
        );
        assert!(preview_path(dir.path(), &stored.sound_id).is_none());
    }

    #[test]
    fn oversized_state_and_tampered_manifest_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let sound_dir = dir.path().join("oversized");
        std::fs::create_dir_all(&sound_dir).unwrap();
        let state = std::fs::File::create(sound_dir.join("state.bin")).unwrap();
        state.set_len(MAX_STATE_BYTES as u64 + 1).unwrap();
        assert!(read_state(&sound_dir, &"0".repeat(64)).is_err());

        let stored = store_captured_sound(dir.path(), input()).unwrap();
        let sound_dir = directory(dir.path(), &stored.sound_id);
        let path = sound_dir.join("manifest.json");
        let mut manifest = read_manifest(&sound_dir).unwrap();
        manifest.name = "tampered".into();
        manifest.sound_id = "0".repeat(64);
        std::fs::write(path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert!(read_manifest(&sound_dir).is_err());
        assert!(preview_path(dir.path(), &stored.sound_id).is_none());
    }

    #[test]
    fn invalid_optional_embedding_does_not_discard_captured_state() {
        let dir = tempfile::tempdir().unwrap();
        let mut input = input();
        input.embedding.as_mut().unwrap().vector[0] = f32::NAN;
        let stored = store_captured_sound(dir.path(), input).unwrap();
        assert!(stored.ready);
        let manifest = read_manifest(&directory(dir.path(), &stored.sound_id)).unwrap();
        assert!(manifest.embedding.is_none());
        assert_eq!(
            read_state(&directory(dir.path(), &stored.sound_id), &stored.state_hash).unwrap(),
            [1, 2, 3, 4]
        );
    }

    #[test]
    fn windows_pending_alias_survives_reads_without_exposing_its_path() {
        let config_dir = tempfile::tempdir().unwrap();
        let mut pending = input();
        pending.plugin_id = r"vst3:C:\Program Files\Common Files\VST3\Test.vst3".into();
        pending.format = "vst3".into();
        pending.probe.status = "needs_probe".into();
        pending.probe.conditions = serde_json::json!({
            "capture_pending": true, "needs_catalog": true
        });
        pending.audio.clear();
        let stored = store_captured_sound(config_dir.path(), pending.clone()).unwrap();
        assert_eq!(stored.plugin_id, "vst3:pending-catalog");
        let listed = list_captured_sounds(config_dir.path());
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].0.plugin_id, pending.plugin_id);
        assert_eq!(
            read_state(&listed[0].1, &stored.state_hash).unwrap(),
            pending.state
        );

        pending.plugin_id.push('\n');
        assert!(store_captured_sound(config_dir.path(), pending).is_err());
    }

    #[test]
    fn pending_vst3_bundle_alias_stays_private_and_resolves_to_canonical_sound() {
        let config_dir = tempfile::tempdir().unwrap();
        let mut pending = input();
        pending.plugin_id = "vst3:/Library/Audio/Plug-Ins/VST3/Test.vst3".into();
        pending.format = "vst3".into();
        pending.probe.status = "needs_probe".into();
        pending.probe.conditions = serde_json::json!({
            "capture_pending": true,
            "needs_catalog": true
        });
        pending.audio.clear();
        pending.analysis = Value::Null;
        let alias = store_captured_sound(config_dir.path(), pending.clone()).unwrap();
        assert!(!alias.ready);
        assert_eq!(
            read_stored(&config_dir.path().join(CAPTURED_DIR).join(&alias.sound_id))
                .unwrap()
                .plugin_id,
            "vst3:pending-catalog"
        );

        let mut canonical = input();
        canonical.plugin_id = "vst3:0123456789abcdef0123456789abcdef".into();
        canonical.format = "vst3".into();
        canonical.state = pending.state.clone();
        let canonical = store_captured_sound(config_dir.path(), canonical).unwrap();
        mark_capture_resolved(config_dir.path(), &alias.sound_id, &canonical.sound_id).unwrap();

        let listed = list_captured_sounds(config_dir.path());
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].0.sound_id, canonical.sound_id);
        let (resolved, resolved_dir) =
            captured_sound_by_id(config_dir.path(), &alias.sound_id).unwrap();
        assert_eq!(resolved.sound_id, canonical.sound_id);
        assert_eq!(
            resolved_dir,
            directory(config_dir.path(), &canonical.sound_id)
        );
        assert_eq!(
            read_state(&resolved_dir, &resolved.state_hash).unwrap(),
            pending.state
        );
        let alias_dir = config_dir.path().join(CAPTURED_DIR).join(&alias.sound_id);
        assert_eq!(
            read_bounded(&alias_dir.join("resolved-to"), 64).unwrap(),
            canonical.sound_id.as_bytes()
        );
        assert_eq!(
            read_state(&alias_dir, &alias.state_hash).unwrap(),
            pending.state
        );
    }

    #[test]
    fn resolved_alias_lookup_fails_closed_for_bad_paths_and_cycles() {
        let config_dir = tempfile::tempdir().unwrap();
        let mut pending = input();
        pending.plugin_id = "vst3:/Library/Audio/Plug-Ins/VST3/Pending.vst3".into();
        pending.format = "vst3".into();
        pending.probe.status = "needs_probe".into();
        pending.probe.conditions = json!({"capture_pending":true,"needs_catalog":true});
        pending.audio.clear();
        pending.analysis = Value::Null;
        let first = store_captured_sound(config_dir.path(), pending.clone()).unwrap();
        pending.plugin_id = "vst3:/Library/Audio/Plug-Ins/VST3/PendingOther.vst3".into();
        let second = store_captured_sound(config_dir.path(), pending).unwrap();
        assert_ne!(first.sound_id, second.sound_id);

        let first_dir = directory(config_dir.path(), &first.sound_id);
        std::fs::write(first_dir.join("resolved-to"), b"../../outside").unwrap();
        assert!(captured_sound_by_id(config_dir.path(), &first.sound_id).is_none());

        std::fs::write(first_dir.join("resolved-to"), second.sound_id.as_bytes()).unwrap();
        std::fs::write(
            directory(config_dir.path(), &second.sound_id).join("resolved-to"),
            first.sound_id.as_bytes(),
        )
        .unwrap();
        assert!(captured_sound_by_id(config_dir.path(), &first.sound_id).is_none());
    }

    #[test]
    fn resolved_alias_lookup_rejects_chains_over_the_hop_limit() {
        let config_dir = tempfile::tempdir().unwrap();
        let mut aliases = Vec::new();
        for index in 0..=MAX_RESOLVED_ALIAS_HOPS {
            let mut pending = input();
            pending.plugin_id = format!("vst3:/Library/Audio/Plug-Ins/VST3/Pending{index}.vst3");
            pending.format = "vst3".into();
            pending.probe.status = "needs_probe".into();
            pending.probe.conditions = json!({"capture_pending":true,"needs_catalog":true});
            pending.audio.clear();
            pending.analysis = Value::Null;
            aliases.push(store_captured_sound(config_dir.path(), pending).unwrap());
        }
        let mut canonical_input = input();
        canonical_input.plugin_id = "vst3:0123456789abcdef0123456789abcdef".into();
        canonical_input.format = "vst3".into();
        let canonical = store_captured_sound(config_dir.path(), canonical_input).unwrap();
        for pair in aliases.windows(2) {
            std::fs::write(
                directory(config_dir.path(), &pair[0].sound_id).join("resolved-to"),
                pair[1].sound_id.as_bytes(),
            )
            .unwrap();
        }
        std::fs::write(
            directory(
                config_dir.path(),
                &aliases[MAX_RESOLVED_ALIAS_HOPS].sound_id,
            )
            .join("resolved-to"),
            canonical.sound_id.as_bytes(),
        )
        .unwrap();
        assert!(captured_sound_by_id(config_dir.path(), &aliases[0].sound_id).is_none());
    }

    #[test]
    fn resolving_a_canonical_sound_to_itself_does_not_hide_it() {
        let config_dir = tempfile::tempdir().unwrap();
        let stored = store_captured_sound(config_dir.path(), input()).unwrap();
        mark_capture_resolved(config_dir.path(), &stored.sound_id, &stored.sound_id).unwrap();
        let listed = list_captured_sounds(config_dir.path());
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].0.sound_id, stored.sound_id);
    }

    #[test]
    fn content_key_case_folds_vst3_but_preserves_au_identity_case() {
        let state = blake3::hash(&[1, 2, 3]).to_hex().to_string();
        assert_eq!(
            capture_id("vst3:ABCDEF", &state, "probe-v1"),
            capture_id("VST3:abcdef", &state, "probe-v1")
        );
        assert_ne!(
            capture_id("au:aufx:Test:vend", &state, "probe-v1"),
            capture_id("au:aufx:test:vend", &state, "probe-v1")
        );
    }

    #[test]
    fn same_state_from_case_distinct_au_components_is_stored_separately() {
        let dir = tempfile::tempdir().unwrap();
        let first = store_captured_sound(dir.path(), input()).unwrap();
        let mut other_au = input();
        other_au.plugin_id = "au:aufx:Test:vend".into();
        let second = store_captured_sound(dir.path(), other_au).unwrap();

        assert_ne!(first.sound_id, second.sound_id);
        assert_eq!(first.state_hash, second.state_hash);
        assert!(is_ready(dir.path(), &first.sound_id));
        assert!(is_ready(dir.path(), &second.sound_id));
    }

    #[test]
    fn re_registering_ready_sound_repairs_missing_or_damaged_preview() {
        for damage in ["missing", "truncated", "corrupt"] {
            let dir = tempfile::tempdir().unwrap();
            let original = store_captured_sound(dir.path(), input()).unwrap();
            let path = preview_path(dir.path(), &original.sound_id).unwrap();
            match damage {
                "missing" => std::fs::remove_file(&path).unwrap(),
                "truncated" => std::fs::write(&path, b"RIFF").unwrap(),
                "corrupt" => std::fs::write(&path, b"not a wav file").unwrap(),
                _ => unreachable!(),
            }
            assert!(!is_ready(dir.path(), &original.sound_id), "{damage}");

            let repaired = store_captured_sound(dir.path(), input()).unwrap();
            assert_eq!(repaired.sound_id, original.sound_id, "{damage}");
            assert!(repaired.ready, "{damage}");
            assert!(is_ready(dir.path(), &repaired.sound_id), "{damage}");
            let repaired_path = preview_path(dir.path(), &repaired.sound_id).unwrap();
            assert_eq!(
                blake3::hash(&std::fs::read(repaired_path).unwrap())
                    .to_hex()
                    .as_str(),
                repaired.preview_hash.as_deref().unwrap(),
                "{damage}"
            );
        }
    }

    #[test]
    fn corrupt_state_is_not_treated_as_a_healthy_ready_capture() {
        let dir = tempfile::tempdir().unwrap();
        let original = store_captured_sound(dir.path(), input()).unwrap();
        let state_path = directory(dir.path(), &original.sound_id).join("state.bin");
        std::fs::write(state_path, b"corrupt state").unwrap();

        assert!(!is_ready(dir.path(), &original.sound_id));
        assert!(store_captured_sound(dir.path(), input()).is_err());
        assert!(!is_ready(dir.path(), &original.sound_id));
    }
}
