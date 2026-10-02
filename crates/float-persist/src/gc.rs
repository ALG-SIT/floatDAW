//! v3.1 §F.3 delayed GC: retired refs enter a ledger and are deleted only after a
//! grace period, a subsequent successful save, and a liveness check against the
//! current manifest and every autosave generation.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{CurrentManifest, SaveError, deserialize_project_json, list_autosaves};

/// Project-relative ledger path.
pub const GC_LEDGER: &str = "gc/ledger.jsonl";
/// Project-relative ledger for plugin-state blobs captured only by recovery autosaves.
pub const RECOVERY_GC_CANDIDATES: &str = "gc/recovery-plugin-candidates.jsonl";

/// Default grace period before a retired ref may be deleted (seconds).
pub const DEFAULT_GC_GRACE_SECONDS: i64 = 7 * 24 * 60 * 60;

/// One retired-reference ledger entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcEntry {
    /// Project-relative file reference (proxy or blob).
    pub reference: String,
    /// Revision whose save retired the reference.
    pub retired_revision: u64,
    /// Caller-supplied retirement timestamp (seconds).
    pub retired_at: i64,
}

/// A content-addressed plugin blob that may only be referenced by a recovery save.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoveryGcCandidate {
    /// Canonical project-relative plugin-state blob reference.
    pub reference: String,
    /// Revision at which this candidate was captured.
    pub revision: u64,
    /// Caller-supplied capture timestamp (seconds).
    pub recorded_at: i64,
}

/// Result of one GC sweep.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GcReport {
    /// Files actually deleted.
    pub deleted: Vec<String>,
    /// Entries kept because they are still inside the grace period.
    pub kept_in_grace: Vec<String>,
    /// Entries kept because a manifest or autosave still references them.
    pub kept_live: Vec<String>,
    /// Entries kept until a later committed manifest proves a post-retirement save.
    pub kept_pending_save: Vec<String>,
}

/// Durably records recovery-only plugin blobs before the caller writes their contents.
///
/// Candidates stay protected while referenced by the current manifest, any autosave,
/// or the project backup. An unreferenced candidate is collectible only after the
/// grace period and a committed manifest revision newer than `revision`.
pub fn record_recovery_plugin_state_candidates(
    project_dir: impl AsRef<Path>,
    revision: u64,
    hashes: &[String],
    recorded_at: i64,
) -> Result<(), SaveError> {
    if hashes.is_empty() {
        return Ok(());
    }
    let project_dir = project_dir.as_ref();
    let mut entries = read_recovery_candidates_strict(project_dir)?;
    for hash in hashes {
        if !is_plugin_state_hash(hash) {
            return Err(invalid_gc_reference(
                project_dir,
                &plugin_blob_reference(hash),
            ));
        }
        let reference = plugin_blob_reference(hash);
        if let Some(entry) = entries
            .iter_mut()
            .find(|entry| entry.reference == reference)
        {
            entry.revision = entry.revision.max(revision);
            entry.recorded_at = entry.recorded_at.max(recorded_at);
        } else {
            entries.push(RecoveryGcCandidate {
                reference,
                revision,
                recorded_at,
            });
        }
    }
    rewrite_recovery_candidates(project_dir, &entries)
}

pub(crate) fn record_retired_refs(
    project_dir: &Path,
    previous: &CurrentManifest,
    current: &CurrentManifest,
    retired_at: i64,
) -> Result<(), SaveError> {
    let live: HashSet<&str> = current
        .required_media()
        .iter()
        .map(|requirement| requirement.proxy_ref.as_str())
        .chain(current.required_blobs().iter().map(String::as_str))
        .collect();
    let mut retired = Vec::new();
    for requirement in previous.required_media() {
        if !live.contains(requirement.proxy_ref.as_str()) {
            retired.push(GcEntry {
                reference: requirement.proxy_ref.clone(),
                retired_revision: current.project_revision().get(),
                retired_at,
            });
        }
    }
    for blob in previous.required_blobs() {
        if !live.contains(blob.as_str()) {
            retired.push(GcEntry {
                reference: plugin_blob_reference(blob),
                retired_revision: current.project_revision().get(),
                retired_at,
            });
        }
    }
    if retired.is_empty() {
        return Ok(());
    }

    let path = ledger_path(project_dir);
    if let Some(parent) = path.parent() {
        crate::create_dir(parent)?;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|source| SaveError::Io {
            operation: "open gc ledger",
            path: path.clone(),
            source,
        })?;
    for entry in retired {
        let json = serde_json::to_string(&entry).map_err(crate::SchemaError::from)?;
        file.write_all(json.as_bytes())
            .and_then(|()| file.write_all(b"\n"))
            .map_err(|source| SaveError::Io {
                operation: "append gc ledger entry",
                path: path.clone(),
                source,
            })?;
    }
    file.sync_all().map_err(|source| SaveError::Io {
        operation: "fsync gc ledger",
        path,
        source,
    })
}

/// Reads all parsable ledger entries. This inspection helper omits corrupt lines;
/// [`run_gc`] is stricter and fails closed when any line is corrupt.
pub fn read_gc_ledger(project_dir: impl AsRef<Path>) -> Vec<GcEntry> {
    let path = ledger_path(project_dir.as_ref());
    let Ok(text) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// Deletes retired refs that are out of grace and not referenced by the current
/// manifest or any autosave generation. Live or in-grace entries are rewritten back.
pub fn run_gc(
    project_dir: impl AsRef<Path>,
    grace_seconds: i64,
    now: i64,
) -> Result<GcReport, SaveError> {
    let project_dir = project_dir.as_ref();
    ensure_no_live_session(project_dir)?;
    sweep(project_dir, grace_seconds, now)
}

// The SessionGuard owner calls this only during boot, before opening any engine
// or Undo history. The exclusive lease remains held throughout the sweep.
pub(crate) fn sweep(
    project_dir: &Path,
    grace_seconds: i64,
    now: i64,
) -> Result<GcReport, SaveError> {
    let entries = read_gc_ledger_strict(project_dir)?;
    let candidates = read_recovery_candidates_strict(project_dir)?;
    if entries.is_empty() && candidates.is_empty() {
        return Ok(GcReport::default());
    }

    let (current_live, recovery_live, committed_revision) = live_references(project_dir)?;
    let mut report = GcReport::default();
    let mut survivors = Vec::new();
    for entry in entries {
        if current_live.contains(entry.reference.as_str()) {
            report.kept_live.push(entry.reference.clone());
            // A ref that became live again leaves the ledger.
            continue;
        }
        if recovery_live.contains(entry.reference.as_str()) {
            report.kept_live.push(entry.reference.clone());
            survivors.push(entry);
            continue;
        }
        if now.saturating_sub(entry.retired_at) < grace_seconds {
            report.kept_in_grace.push(entry.reference.clone());
            survivors.push(entry);
            continue;
        }
        if committed_revision <= entry.retired_revision {
            report.kept_pending_save.push(entry.reference.clone());
            survivors.push(entry);
            continue;
        }
        let target = validated_gc_target(project_dir, &entry.reference)?;
        match fs::remove_file(&target) {
            Ok(()) => report.deleted.push(entry.reference.clone()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                report.deleted.push(entry.reference.clone());
            }
            Err(source) => {
                return Err(SaveError::Io {
                    operation: "delete retired media",
                    path: target,
                    source,
                });
            }
        }
    }

    let mut candidate_survivors = Vec::new();
    for candidate in candidates {
        if current_live.contains(candidate.reference.as_str()) {
            report.kept_live.push(candidate.reference.clone());
            continue;
        }
        if recovery_live.contains(candidate.reference.as_str()) {
            report.kept_live.push(candidate.reference.clone());
            candidate_survivors.push(candidate);
            continue;
        }
        if now.saturating_sub(candidate.recorded_at) < grace_seconds {
            report.kept_in_grace.push(candidate.reference.clone());
            candidate_survivors.push(candidate);
            continue;
        }
        if committed_revision <= candidate.revision {
            report.kept_pending_save.push(candidate.reference.clone());
            candidate_survivors.push(candidate);
            continue;
        }
        let target = validated_gc_target(project_dir, &candidate.reference)?;
        match fs::remove_file(&target) {
            Ok(()) => report.deleted.push(candidate.reference),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                report.deleted.push(candidate.reference);
            }
            Err(source) => {
                return Err(SaveError::Io {
                    operation: "delete recovery plugin state candidate",
                    path: target,
                    source,
                });
            }
        }
    }

    rewrite_ledger(project_dir, &survivors)?;
    rewrite_recovery_candidates(project_dir, &candidate_survivors)?;
    Ok(report)
}

fn ensure_no_live_session(project_dir: &Path) -> Result<(), SaveError> {
    let path = project_dir.join("recovery/session.lock");
    let file = match OpenOptions::new().read(true).open(&path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(SaveError::Io {
                operation: "open session lock for gc",
                path,
                source,
            });
        }
    };
    file.try_lock_shared().map_err(|source| SaveError::Io {
        operation: "refuse gc while project session is active",
        path: path.clone(),
        source: source.into(),
    })?;
    File::unlock(&file).map_err(|source| SaveError::Io {
        operation: "release gc session check",
        path,
        source,
    })
}

fn live_references(
    project_dir: &Path,
) -> Result<(HashSet<String>, HashSet<String>, u64), SaveError> {
    let mut current_live = HashSet::new();
    let mut recovery_live = HashSet::new();
    let manifest_path = project_dir.join(crate::MANIFESTS_DIR).join("current.json");
    let bytes = fs::read(&manifest_path).map_err(|source| SaveError::Io {
        operation: "read current manifest for gc",
        path: manifest_path.clone(),
        source,
    })?;
    let manifest =
        serde_json::from_slice::<CurrentManifest>(&bytes).map_err(|source| SaveError::Io {
            operation: "parse current manifest for gc",
            path: manifest_path,
            source: std::io::Error::new(std::io::ErrorKind::InvalidData, source),
        })?;
    for requirement in manifest.required_media() {
        current_live.insert(requirement.proxy_ref.clone());
    }
    for blob in manifest.required_blobs() {
        current_live.insert(plugin_blob_reference(blob));
    }
    // v3.1 §F.3: autosave generations keep their referenced media alive.
    for autosave in list_autosaves(project_dir) {
        if let Ok(bytes) = fs::read(&autosave)
            && let Ok(loaded) = deserialize_project_json(&bytes)
        {
            for asset in loaded.project().pool() {
                recovery_live.insert(asset.proxy_ref().to_owned());
            }
            add_project_plugin_refs(&mut recovery_live, loaded.project());
        }
    }
    // A validated one-generation backup is an advertised recovery source and must
    // retain every asset it needs.
    let backup = project_dir.join(crate::PROJECT_JSON_BAK);
    if let Ok(bytes) = fs::read(backup)
        && let Ok(loaded) = deserialize_project_json(&bytes)
    {
        for asset in loaded.project().pool() {
            recovery_live.insert(asset.proxy_ref().to_owned());
        }
        add_project_plugin_refs(&mut recovery_live, loaded.project());
    }
    Ok((
        current_live,
        recovery_live,
        manifest.project_revision().get(),
    ))
}

fn add_project_plugin_refs(live: &mut HashSet<String>, project: &float_core::Project) {
    live.extend(
        project
            .tracks()
            .iter()
            .flat_map(float_core::Track::chain)
            .filter_map(|effect| effect.state_ref())
            .map(|state| plugin_blob_reference(&state.hash)),
    );
}

fn plugin_blob_reference(hash: &str) -> String {
    format!("{}/{hash}", crate::PLUGIN_STATE_DIR)
}

fn read_gc_ledger_strict(project_dir: &Path) -> Result<Vec<GcEntry>, SaveError> {
    let path = ledger_path(project_dir);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(SaveError::Io {
                operation: "read gc ledger",
                path,
                source,
            });
        }
    };
    text.lines()
        .enumerate()
        .map(|(index, line)| {
            serde_json::from_str(line).map_err(|source| SaveError::Io {
                operation: "parse gc ledger",
                path: path.clone(),
                source: std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("line {}: {source}", index + 1),
                ),
            })
        })
        .collect()
}

fn read_recovery_candidates_strict(
    project_dir: &Path,
) -> Result<Vec<RecoveryGcCandidate>, SaveError> {
    let path = recovery_candidates_path(project_dir);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(SaveError::Io {
                operation: "read recovery plugin state candidates",
                path,
                source,
            });
        }
    };
    text.lines()
        .enumerate()
        .map(|(index, line)| {
            let entry: RecoveryGcCandidate =
                serde_json::from_str(line).map_err(|source| SaveError::Io {
                    operation: "parse recovery plugin state candidates",
                    path: path.clone(),
                    source: std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("line {}: {source}", index + 1),
                    ),
                })?;
            if !entry
                .reference
                .starts_with(&format!("{}/", crate::PLUGIN_STATE_DIR))
                || !is_plugin_state_hash(
                    entry
                        .reference
                        .strip_prefix(&format!("{}/", crate::PLUGIN_STATE_DIR))
                        .unwrap_or_default(),
                )
            {
                return Err(invalid_gc_reference(project_dir, &entry.reference));
            }
            Ok(entry)
        })
        .collect()
}

fn is_plugin_state_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn rewrite_recovery_candidates(
    project_dir: &Path,
    candidates: &[RecoveryGcCandidate],
) -> Result<(), SaveError> {
    let path = recovery_candidates_path(project_dir);
    if candidates.is_empty() {
        match fs::remove_file(&path) {
            Ok(()) | Err(_) => return Ok(()),
        }
    }
    let mut text = String::new();
    for candidate in candidates {
        text.push_str(&serde_json::to_string(candidate).map_err(crate::SchemaError::from)?);
        text.push('\n');
    }
    if let Some(parent) = path.parent() {
        crate::create_dir(parent)?;
    }
    let temporary = path.with_extension("jsonl.tmp");
    crate::write_and_sync(&temporary, text.as_bytes())?;
    crate::replace_and_sync(&temporary, &path)
}

fn validated_gc_target(project_dir: &Path, reference: &str) -> Result<PathBuf, SaveError> {
    let relative = Path::new(reference);
    let mut components = relative.components();
    let allowed = matches!(
        components.next(),
        Some(Component::Normal(root)) if root == "media" || root == "blobs"
    );
    if !allowed
        || relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(invalid_gc_reference(project_dir, reference));
    }
    if reference.starts_with("blobs/") && !reference.starts_with("blobs/plugin_state/") {
        return Err(invalid_gc_reference(project_dir, reference));
    }

    let mut cursor = project_dir.to_path_buf();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err(invalid_gc_reference(project_dir, reference));
        };
        cursor.push(part);
        if let Ok(metadata) = fs::symlink_metadata(&cursor)
            && metadata.file_type().is_symlink()
        {
            return Err(invalid_gc_reference(project_dir, reference));
        }
    }
    Ok(project_dir.join(relative))
}

fn invalid_gc_reference(project_dir: &Path, reference: &str) -> SaveError {
    SaveError::Io {
        operation: "validate gc reference",
        path: project_dir.join(reference),
        source: std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "reference escapes the managed media/blob roots",
        ),
    }
}

fn rewrite_ledger(project_dir: &Path, survivors: &[GcEntry]) -> Result<(), SaveError> {
    let path = ledger_path(project_dir);
    if survivors.is_empty() {
        match fs::remove_file(&path) {
            Ok(()) | Err(_) => return Ok(()),
        }
    }
    let mut text = String::new();
    for entry in survivors {
        text.push_str(&serde_json::to_string(entry).map_err(crate::SchemaError::from)?);
        text.push('\n');
    }
    crate::write_and_sync(&path, text.as_bytes())
}

fn ledger_path(project_dir: &Path) -> PathBuf {
    project_dir.join(GC_LEDGER)
}

fn recovery_candidates_path(project_dir: &Path) -> PathBuf {
    project_dir.join(RECOVERY_GC_CANDIDATES)
}
