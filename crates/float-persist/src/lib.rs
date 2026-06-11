//! v3 §8 and v3.3 §6 Phase 0 project save/load transactions.

#![deny(missing_docs)]
#![deny(unsafe_code)]

mod platform;
mod schema;

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use float_core::{Project, ProjectRevision};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use schema::{LoadedProject, ProjectEnvelope, SCHEMA_VERSION, SchemaError};

const PROJECT_JSON: &str = "project.json";
const PROJECT_JSON_TMP: &str = "project.json.tmp";
const PROJECT_JSON_BAK: &str = "project.json.bak";
const PROJECT_JSON_BAK_TMP: &str = "project.json.bak.tmp";
const MANIFESTS_DIR: &str = "manifests";
const CURRENT_MANIFEST: &str = "current.json";
const CURRENT_MANIFEST_TMP: &str = "current.json.tmp";

/// v3 §8.2 save transaction errors.
#[derive(Debug, Error)]
pub enum SaveError {
    /// Project schema encoding failed.
    #[error(transparent)]
    Schema(#[from] SchemaError),
    /// A filesystem step failed.
    #[error("{operation} failed for {path}: {source}")]
    Io {
        /// Save step being attempted.
        operation: &'static str,
        /// Path involved in the failed operation.
        path: PathBuf,
        /// Operating-system error.
        #[source]
        source: io::Error,
    },
}

/// v3.3 §6 manifest committed after `project.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrentManifest {
    project_json_hash: String,
    project_revision: u64,
    schema_version: u32,
}

impl CurrentManifest {
    /// Returns the lowercase BLAKE3 hash of the exact `project.json` bytes.
    pub fn project_json_hash(&self) -> &str {
        &self.project_json_hash
    }

    /// Returns the revision committed by this manifest.
    pub const fn project_revision(&self) -> ProjectRevision {
        ProjectRevision::new(self.project_revision)
    }

    /// Returns the project schema committed by this manifest.
    pub const fn schema_version(&self) -> u32 {
        self.schema_version
    }
}

/// v3.3 §6 successful save metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaveResult {
    manifest: CurrentManifest,
}

impl SaveResult {
    /// Returns the manifest atomically committed by the save.
    pub const fn manifest(&self) -> &CurrentManifest {
        &self.manifest
    }
}

/// v3.2 §4 reason why the current manifest/project pair could not be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CurrentFailureReason {
    /// `manifests/current.json` did not exist.
    ManifestMissing,
    /// The manifest could not be read or parsed.
    ManifestInvalid(String),
    /// `project.json` did not exist.
    ProjectMissing,
    /// `project.json` could not be read.
    ProjectUnreadable(String),
    /// The exact BLAKE3 hash differed from the manifest.
    ProjectHashMismatch {
        /// Hash committed in the manifest.
        expected: String,
        /// Hash calculated from the current file.
        actual: String,
    },
    /// The hash matched, but the project JSON failed parsing or core validation.
    ProjectInvalid(String),
    /// Manifest revision/schema metadata disagreed with the decoded project root.
    ManifestMetadataMismatch,
}

/// v3.2 §4 reason why the backup candidate could not be selected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackupFailureReason {
    /// `project.json.bak` did not exist.
    Missing,
    /// The backup could not be read.
    Unreadable(String),
    /// The backup failed JSON parsing or core validation.
    Invalid(String),
}

/// v3.2 §4 Phase 0 recovery reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecoveryReason {
    /// A candidate uses a schema for which Phase 0 has no migration chain.
    SchemaMismatch {
        /// Version found in the candidate.
        found: u32,
        /// Version supported by this build.
        supported: u32,
    },
    /// Neither the committed current pair nor the one-generation backup was usable.
    NoValidProject {
        /// Why `UseCurrent` was rejected.
        current: CurrentFailureReason,
        /// Why `UseProjectBak` was rejected.
        backup: BackupFailureReason,
    },
}

/// v3.2 §4 load decision exposed to the caller; fallback is never silent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadDecision {
    /// The current manifest and project hash matched and validated.
    UseCurrent,
    /// The current pair failed and the validated one-generation backup was selected.
    UseProjectBak {
        /// Explicit reason current state was not selected.
        reason: CurrentFailureReason,
    },
    /// No Phase 0 candidate can be loaded without recovery UI.
    EnterRecovery {
        /// Explicit reason automatic loading stopped.
        reason: RecoveryReason,
    },
}

/// v3.2 §4 decision plus the validated project selected by that decision.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadOutcome {
    decision: LoadDecision,
    loaded: Option<LoadedProject>,
}

impl LoadOutcome {
    /// Returns the mandatory caller-visible load decision.
    pub const fn decision(&self) -> &LoadDecision {
        &self.decision
    }

    /// Returns validated state for `UseCurrent` or `UseProjectBak`.
    pub const fn loaded(&self) -> Option<&LoadedProject> {
        self.loaded.as_ref()
    }

    /// Consumes the outcome and returns validated selected state, if any.
    pub fn into_loaded(self) -> Option<LoadedProject> {
        self.loaded
    }
}

/// v3 §8.1: serializes a project with production exact-f64 parsing compatibility.
pub fn serialize_project_json(
    project: &Project,
    revision: ProjectRevision,
    app_version: impl Into<String>,
) -> Result<Vec<u8>, SchemaError> {
    let envelope = ProjectEnvelope::from_project(project, revision, app_version)?;
    schema::encode(&envelope)
}

/// v3 §8.1: decodes and validates one project JSON candidate without file I/O.
pub fn deserialize_project_json(bytes: &[u8]) -> Result<LoadedProject, SchemaError> {
    schema::decode(bytes)
}

/// v3.3 §6 Phase 0 minimum: atomically saves current project and manifest with one backup.
pub fn save_project(
    project_dir: impl AsRef<Path>,
    project: &Project,
    revision: ProjectRevision,
    app_version: impl Into<String>,
) -> Result<SaveResult, SaveError> {
    let project_dir = project_dir.as_ref();
    let manifest_dir = project_dir.join(MANIFESTS_DIR);
    create_dir(project_dir)?;
    create_dir(&manifest_dir)?;

    let project_bytes = serialize_project_json(project, revision, app_version)?;
    let project_hash = blake3::hash(&project_bytes).to_hex().to_string();
    let project_tmp = project_dir.join(PROJECT_JSON_TMP);
    let project_path = project_dir.join(PROJECT_JSON);
    write_and_sync(&project_tmp, &project_bytes)?;
    preserve_previous_generation(project_dir)?;
    replace_and_sync(&project_tmp, &project_path)?;

    let manifest = CurrentManifest {
        project_json_hash: project_hash,
        project_revision: revision.get(),
        schema_version: SCHEMA_VERSION,
    };
    let mut manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(SchemaError::from)?;
    manifest_bytes.push(b'\n');
    let manifest_tmp = manifest_dir.join(CURRENT_MANIFEST_TMP);
    let manifest_path = manifest_dir.join(CURRENT_MANIFEST);
    write_and_sync(&manifest_tmp, &manifest_bytes)?;
    replace_and_sync(&manifest_tmp, &manifest_path)?;

    Ok(SaveResult { manifest })
}

/// v3.2 §4 Phase 0 load rule with mandatory fallback/recovery decisions.
pub fn load_project(project_dir: impl AsRef<Path>) -> LoadOutcome {
    let project_dir = project_dir.as_ref();
    let manifest_path = project_dir.join(MANIFESTS_DIR).join(CURRENT_MANIFEST);
    let manifest = match read_manifest(&manifest_path) {
        Ok(manifest) => manifest,
        Err(reason) => return load_backup(project_dir, reason),
    };
    if manifest.schema_version != SCHEMA_VERSION {
        return schema_recovery(manifest.schema_version);
    }

    let current_path = project_dir.join(PROJECT_JSON);
    let current_bytes = match fs::read(&current_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return load_backup(project_dir, CurrentFailureReason::ProjectMissing);
        }
        Err(error) => {
            return load_backup(
                project_dir,
                CurrentFailureReason::ProjectUnreadable(error.to_string()),
            );
        }
    };
    let actual_hash = blake3::hash(&current_bytes).to_hex().to_string();
    if actual_hash != manifest.project_json_hash {
        return load_backup(
            project_dir,
            CurrentFailureReason::ProjectHashMismatch {
                expected: manifest.project_json_hash,
                actual: actual_hash,
            },
        );
    }

    let loaded = match deserialize_project_json(&current_bytes) {
        Ok(loaded) => loaded,
        Err(SchemaError::SchemaMismatch { found, supported }) => {
            return LoadOutcome {
                decision: LoadDecision::EnterRecovery {
                    reason: RecoveryReason::SchemaMismatch { found, supported },
                },
                loaded: None,
            };
        }
        Err(error) => {
            return load_backup(
                project_dir,
                CurrentFailureReason::ProjectInvalid(error.to_string()),
            );
        }
    };
    if loaded.revision() != manifest.project_revision()
        || loaded.project().meta().schema_version() != manifest.schema_version
    {
        return load_backup(project_dir, CurrentFailureReason::ManifestMetadataMismatch);
    }

    LoadOutcome {
        decision: LoadDecision::UseCurrent,
        loaded: Some(loaded),
    }
}

fn load_backup(project_dir: &Path, current_reason: CurrentFailureReason) -> LoadOutcome {
    let backup_path = project_dir.join(PROJECT_JSON_BAK);
    let backup_bytes = match fs::read(&backup_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return no_valid_project(current_reason, BackupFailureReason::Missing);
        }
        Err(error) => {
            return no_valid_project(
                current_reason,
                BackupFailureReason::Unreadable(error.to_string()),
            );
        }
    };
    match deserialize_project_json(&backup_bytes) {
        Ok(loaded) => LoadOutcome {
            decision: LoadDecision::UseProjectBak {
                reason: current_reason,
            },
            loaded: Some(loaded),
        },
        Err(SchemaError::SchemaMismatch { found, supported }) => LoadOutcome {
            decision: LoadDecision::EnterRecovery {
                reason: RecoveryReason::SchemaMismatch { found, supported },
            },
            loaded: None,
        },
        Err(error) => no_valid_project(
            current_reason,
            BackupFailureReason::Invalid(error.to_string()),
        ),
    }
}

fn no_valid_project(current: CurrentFailureReason, backup: BackupFailureReason) -> LoadOutcome {
    LoadOutcome {
        decision: LoadDecision::EnterRecovery {
            reason: RecoveryReason::NoValidProject { current, backup },
        },
        loaded: None,
    }
}

fn schema_recovery(found: u32) -> LoadOutcome {
    LoadOutcome {
        decision: LoadDecision::EnterRecovery {
            reason: RecoveryReason::SchemaMismatch {
                found,
                supported: SCHEMA_VERSION,
            },
        },
        loaded: None,
    }
}

fn read_manifest(path: &Path) -> Result<CurrentManifest, CurrentFailureReason> {
    let bytes = fs::read(path).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            CurrentFailureReason::ManifestMissing
        } else {
            CurrentFailureReason::ManifestInvalid(error.to_string())
        }
    })?;
    serde_json::from_slice(&bytes)
        .map_err(|error| CurrentFailureReason::ManifestInvalid(error.to_string()))
}

fn create_dir(path: &Path) -> Result<(), SaveError> {
    fs::create_dir_all(path).map_err(|source| SaveError::Io {
        operation: "create directory",
        path: path.to_path_buf(),
        source,
    })
}

fn write_and_sync(path: &Path, bytes: &[u8]) -> Result<(), SaveError> {
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(path)
        .map_err(|source| SaveError::Io {
            operation: "open temporary file",
            path: path.to_path_buf(),
            source,
        })?;
    file.write_all(bytes).map_err(|source| SaveError::Io {
        operation: "write temporary file",
        path: path.to_path_buf(),
        source,
    })?;
    file.sync_all().map_err(|source| SaveError::Io {
        operation: "fsync temporary file",
        path: path.to_path_buf(),
        source,
    })
}

fn preserve_previous_generation(project_dir: &Path) -> Result<(), SaveError> {
    let current = project_dir.join(PROJECT_JSON);
    if !current.exists() {
        return Ok(());
    }

    let backup_tmp = project_dir.join(PROJECT_JSON_BAK_TMP);
    let backup = project_dir.join(PROJECT_JSON_BAK);
    fs::copy(&current, &backup_tmp).map_err(|source| SaveError::Io {
        operation: "copy previous project generation",
        path: backup_tmp.clone(),
        source,
    })?;
    File::open(&backup_tmp)
        .and_then(|file| file.sync_all())
        .map_err(|source| SaveError::Io {
            operation: "fsync backup temporary file",
            path: backup_tmp.clone(),
            source,
        })?;
    replace_and_sync(&backup_tmp, &backup)
}

fn replace_and_sync(source: &Path, destination: &Path) -> Result<(), SaveError> {
    platform::atomic_replace(source, destination).map_err(|source_error| SaveError::Io {
        operation: "atomic replace",
        path: destination.to_path_buf(),
        source: source_error,
    })?;
    platform::sync_parent(destination).map_err(|source| SaveError::Io {
        operation: "fsync parent directory",
        path: destination.to_path_buf(),
        source,
    })
}
