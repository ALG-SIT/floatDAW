//! v3.1 §F.3 delayed GC: retired refs enter a ledger and are deleted only after a
//! grace period, a subsequent successful save, and a liveness check against the
//! current manifest and every autosave generation.

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{CurrentManifest, SaveError, deserialize_project_json, list_autosaves};

/// Project-relative ledger path.
pub const GC_LEDGER: &str = "gc/ledger.jsonl";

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

/// Result of one GC sweep.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GcReport {
    /// Files actually deleted.
    pub deleted: Vec<String>,
    /// Entries kept because they are still inside the grace period.
    pub kept_in_grace: Vec<String>,
    /// Entries kept because a manifest or autosave still references them.
    pub kept_live: Vec<String>,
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
                reference: blob.clone(),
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

/// Reads all parsable ledger entries (unparsable lines are skipped, never deleted on).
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
    let entries = read_gc_ledger(project_dir);
    if entries.is_empty() {
        return Ok(GcReport::default());
    }

    let live = live_references(project_dir);
    let mut report = GcReport::default();
    let mut survivors = Vec::new();
    for entry in entries {
        if live.contains(entry.reference.as_str()) {
            report.kept_live.push(entry.reference.clone());
            // A ref that became live again leaves the ledger.
            continue;
        }
        if now.saturating_sub(entry.retired_at) < grace_seconds {
            report.kept_in_grace.push(entry.reference.clone());
            survivors.push(entry);
            continue;
        }
        let target = project_dir.join(&entry.reference);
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

    rewrite_ledger(project_dir, &survivors)?;
    Ok(report)
}

fn live_references(project_dir: &Path) -> HashSet<String> {
    let mut live = HashSet::new();
    let manifest_path = project_dir.join(crate::MANIFESTS_DIR).join("current.json");
    if let Ok(bytes) = fs::read(&manifest_path)
        && let Ok(manifest) = serde_json::from_slice::<CurrentManifest>(&bytes)
    {
        for requirement in manifest.required_media() {
            live.insert(requirement.proxy_ref.clone());
        }
        for blob in manifest.required_blobs() {
            live.insert(blob.clone());
        }
    }
    // v3.1 §F.3: autosave generations keep their referenced media alive.
    for autosave in list_autosaves(project_dir) {
        if let Ok(bytes) = fs::read(&autosave)
            && let Ok(loaded) = deserialize_project_json(&bytes)
        {
            for asset in loaded.project().pool() {
                live.insert(asset.proxy_ref().to_owned());
            }
        }
    }
    live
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
