//! v3 §8 autosave generations: periodic snapshots independent of explicit saves.

use std::fs;
use std::path::{Path, PathBuf};

use float_core::{Project, ProjectRevision};

use crate::schema::LoadedProject;
use crate::{SaveError, create_dir, deserialize_project_json};

/// Directory holding rotating autosave generations.
pub const AUTOSAVE_DIR: &str = "autosave";
/// v3 §8: default generation count (2-minute cadence x 10 generations).
pub const DEFAULT_AUTOSAVE_GENERATIONS: usize = 10;

/// One validated on-disk autosave generation.
#[derive(Clone, Debug, PartialEq)]
pub struct AutosaveCandidate {
    /// Full path of the autosave file.
    pub path: PathBuf,
    /// Revision parsed from the validated envelope.
    pub revision: ProjectRevision,
    /// Validated project snapshot.
    pub loaded: LoadedProject,
    /// Digest of the committed manifest this autosave extends, when written by a
    /// version that records same-revision recovery lineage.
    pub base_manifest_hash: Option<String>,
}

/// Writes one autosave generation and prunes the oldest beyond `max_generations`.
///
/// Autosaves are whole-envelope snapshots written with the same fsync discipline as
/// `project.json.tmp`. They are never the commit point; the manifest stays untouched.
/// If the newest valid generation already contains this exact serialized envelope,
/// its path is returned without consuming another recovery slot.
pub fn write_autosave(
    project_dir: impl AsRef<Path>,
    project: &Project,
    revision: ProjectRevision,
    app_version: impl Into<String>,
    sequence: u64,
    max_generations: usize,
) -> Result<PathBuf, SaveError> {
    write_autosave_with_base_manifest(
        project_dir,
        project,
        revision,
        app_version,
        sequence,
        max_generations,
        None,
    )
}

/// Writes an autosave linked to the exact current manifest digest observed by its caller.
///
/// The optional digest lives inside the same atomically replaced envelope as the snapshot,
/// so recovery never accepts an unpaired sidecar. Existing callers can use [`write_autosave`]
/// when they do not have a committed manifest to bind.
pub fn write_autosave_with_base_manifest(
    project_dir: impl AsRef<Path>,
    project: &Project,
    revision: ProjectRevision,
    app_version: impl Into<String>,
    sequence: u64,
    max_generations: usize,
    base_manifest_hash: Option<String>,
) -> Result<PathBuf, SaveError> {
    let project_dir = project_dir.as_ref();
    let autosave_dir = project_dir.join(AUTOSAVE_DIR);
    create_dir(&autosave_dir)?;

    let envelope = crate::ProjectEnvelope::from_project_with_recovery_base(
        project,
        revision,
        app_version,
        base_manifest_hash,
    )?;
    let bytes = crate::schema::encode(&envelope)?;
    // Only reuse the newest generation when it is itself valid and byte-identical.
    // This includes the revision and envelope metadata (such as app version), while
    // also ensuring a corrupt or stale-schema latest file is repaired by a new write.
    if let Some(latest_path) = list_autosaves(project_dir).first()
        && let Ok(existing_bytes) = fs::read(latest_path)
        && existing_bytes == bytes
        && let Ok(loaded) = deserialize_project_json(&existing_bytes)
        && loaded.revision() == revision
    {
        return Ok(latest_path.clone());
    }

    // Callers keep an in-memory counter, which restarts with the process. Advance it
    // from durable generations so a restart can never make the newest snapshot sort
    // behind (and be pruned before) an older session's files.
    let sequence = next_sequence(&autosave_dir, sequence);
    let file_name = format!("autosave-{sequence:020}-r{:020}.json", revision.get());
    let tmp = autosave_dir.join(format!("{file_name}.tmp"));
    let path = autosave_dir.join(file_name);
    crate::write_and_sync(&tmp, &bytes)?;
    crate::replace_and_sync(&tmp, &path)?;

    prune(&autosave_dir, max_generations)?;
    Ok(path)
}

/// Returns the BLAKE3 digest of the current manifest's exact on-disk bytes.
///
/// Callers should obtain this immediately before writing an autosave so recovery can reject
/// same-revision snapshots that were captured against a superseded committed state.
pub fn current_manifest_fingerprint(
    project_dir: impl AsRef<Path>,
) -> Result<Option<String>, SaveError> {
    let path = project_dir.as_ref().join("manifests").join("current.json");
    match fs::read(&path) {
        Ok(bytes) => Ok(Some(blake3::hash(&bytes).to_hex().to_string())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(SaveError::Io {
            operation: "read current manifest for autosave lineage",
            path,
            source,
        }),
    }
}

fn next_sequence(autosave_dir: &Path, requested: u64) -> u64 {
    let durable_next = fs::read_dir(autosave_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_prefix("autosave-"))
                .and_then(|rest| rest.split_once("-r"))
                .and_then(|(sequence, _)| sequence.parse::<u64>().ok())
        })
        .max()
        .map_or(0, |sequence| sequence.saturating_add(1));
    requested.max(durable_next)
}

/// Lists autosave files newest-first without validating their contents.
pub fn list_autosaves(project_dir: impl AsRef<Path>) -> Vec<PathBuf> {
    let autosave_dir = project_dir.as_ref().join(AUTOSAVE_DIR);
    let Ok(entries) = fs::read_dir(&autosave_dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("autosave-"))
        })
        .collect();
    files.sort();
    files.reverse();
    files
}

/// Returns the newest autosave that parses and passes core validation.
///
/// Corrupt or stale-schema generations are skipped, never silently loaded.
pub fn latest_valid_autosave(project_dir: impl AsRef<Path>) -> Option<AutosaveCandidate> {
    for path in list_autosaves(project_dir.as_ref()) {
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if let Ok(loaded) = deserialize_project_json(&bytes) {
            return Some(AutosaveCandidate {
                path,
                revision: loaded.revision(),
                base_manifest_hash: loaded.recovery_base_manifest_hash().map(str::to_owned),
                loaded,
            });
        }
    }
    None
}

fn prune(autosave_dir: &Path, max_generations: usize) -> Result<(), SaveError> {
    let mut files: Vec<PathBuf> = fs::read_dir(autosave_dir)
        .map_err(|source| SaveError::Io {
            operation: "read autosave directory",
            path: autosave_dir.to_path_buf(),
            source,
        })?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    files.sort();
    while files.len() > max_generations.max(1) {
        let oldest = files.remove(0);
        fs::remove_file(&oldest).map_err(|source| SaveError::Io {
            operation: "prune autosave generation",
            path: oldest.clone(),
            source,
        })?;
    }
    Ok(())
}
