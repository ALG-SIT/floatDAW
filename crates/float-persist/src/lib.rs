//! v3 §8 / v3.1 §F / v3.3 §6 Phase 1 project save/load transactions, autosave,
//! recovery, history log, and delayed GC.

#![deny(missing_docs)]
#![deny(unsafe_code)]

mod autosave;
pub mod export;
mod gc;
mod history_log;
mod journal;
mod platform;
mod schema;
mod session;
mod template;

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use float_core::{MediaId, MediaStorageMode, Project, ProjectRevision, StateBlobRef};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use autosave::{
    AUTOSAVE_DIR, AutosaveCandidate, DEFAULT_AUTOSAVE_GENERATIONS, latest_valid_autosave,
    list_autosaves, write_autosave,
};
pub use export::{
    Anonymization, ExportPolicy, Granularity, SharedAnalysisDelta, SharedMetadata,
    SharedOutputFeatures, SharedRecord, anonymize_batch, anonymize_intent, anonymize_string,
    anonymize_uuid, export_journal_records,
};
pub use gc::{DEFAULT_GC_GRACE_SECONDS, GC_LEDGER, GcEntry, GcReport, read_gc_ledger, run_gc};
pub use history_log::{
    HISTORY_LOG, HistoryActorLog, HistoryLogRecord, HistoryLogWriter, ReadHistoryLog,
    append_history_record, read_history_log, repair_history_log,
};
pub use journal::{
    JournalRecord, REFINE_JOURNAL, REFINE_JOURNAL_SCHEMA_VERSION, ReadJournalLog,
    append_journal_record, read_journal_log, repair_journal_log,
};
pub use schema::{LoadedProject, ProjectEnvelope, SCHEMA_VERSION, SchemaError};
pub use session::{SessionGuard, SessionState, inspect_session};
pub use template::{TemplateCopyError, copy_project_snapshot};

const PROJECT_JSON: &str = "project.json";
const PROJECT_JSON_TMP: &str = "project.json.tmp";
const PROJECT_JSON_BAK: &str = "project.json.bak";
const PROJECT_JSON_BAK_TMP: &str = "project.json.bak.tmp";
const MANIFESTS_DIR: &str = "manifests";
const CURRENT_MANIFEST: &str = "current.json";
const CURRENT_MANIFEST_TMP: &str = "current.json.tmp";
/// v3.1 §F.2: staging area for content-addressed media/blob payloads.
pub const STAGING_DIR: &str = "staging";
/// Project-relative directory containing content-addressed plug-in state.
pub const PLUGIN_STATE_DIR: &str = "blobs/plugin_state";

/// Stores plug-in state by BLAKE3 digest and returns its stable project reference.
pub fn store_plugin_state(
    project_dir: impl AsRef<Path>,
    state: &[u8],
) -> Result<StateBlobRef, SaveError> {
    let hash = blake3::hash(state).to_hex().to_string();
    let directory = project_dir.as_ref().join(PLUGIN_STATE_DIR);
    create_dir(&directory)?;
    let path = directory.join(&hash);
    if let Ok(existing) = fs::read(&path)
        && blake3::hash(&existing).to_hex().as_str() == hash
    {
        return Ok(StateBlobRef { hash });
    }
    let temporary = directory.join(format!(".{hash}.{}.tmp", uuid::Uuid::new_v4()));
    write_and_sync(&temporary, state)?;
    replace_and_sync(&temporary, &path).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })?;
    Ok(StateBlobRef { hash })
}

/// Loads and verifies one content-addressed plug-in state blob.
pub fn load_plugin_state(
    project_dir: impl AsRef<Path>,
    state_ref: &StateBlobRef,
) -> Result<Vec<u8>, SaveError> {
    let path = project_dir.as_ref().join(PLUGIN_STATE_DIR);
    if !is_blake3_hex(&state_ref.hash) {
        // The reference comes from `project.json`: never let it name a path
        // (`../`, an absolute path, or a device such as `/dev/zero`).
        return Err(SaveError::Io {
            operation: "validate plugin state reference",
            path,
            source: io::Error::new(
                io::ErrorKind::InvalidInput,
                "plugin state reference is not a lowercase BLAKE3 hex digest",
            ),
        });
    }
    let path = path.join(&state_ref.hash);
    let bytes = fs::read(&path).map_err(|source| SaveError::Io {
        operation: "read plugin state blob",
        path: path.clone(),
        source,
    })?;
    if blake3::hash(&bytes).to_hex().as_str() != state_ref.hash {
        return Err(SaveError::Io {
            operation: "verify plugin state blob",
            path,
            source: io::Error::new(io::ErrorKind::InvalidData, "BLAKE3 hash mismatch"),
        });
    }
    Ok(bytes)
}

/// Returns true for a 64-character lowercase hexadecimal BLAKE3 digest.
fn is_blake3_hex(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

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
    /// A crash-injection observer aborted the transaction (tests only).
    #[error("save transaction aborted after {after:?}")]
    Aborted {
        /// Last completed step before the simulated kill.
        after: SaveStep,
    },
}

/// v3.1 §F.2 ordered save-transaction steps used for crash-point injection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SaveStep {
    /// Staged media/blob payloads were renamed into their final locations.
    CommitStaging,
    /// `project.json.tmp` was written and fsynced.
    WriteProjectTmp,
    /// The previous `project.json` generation was preserved as `.bak`.
    PreserveBackup,
    /// `project.json` was atomically replaced.
    ReplaceProject,
    /// `manifests/current.json.tmp` was written and fsynced.
    WriteManifestTmp,
    /// `manifests/current.json` was atomically replaced; the save is committed.
    ReplaceManifest,
    /// Newly unreferenced media/blob refs were appended to the GC ledger.
    RecordGc,
}

/// All injectable steps in transaction order.
pub const SAVE_STEPS: &[SaveStep] = &[
    SaveStep::CommitStaging,
    SaveStep::WriteProjectTmp,
    SaveStep::PreserveBackup,
    SaveStep::ReplaceProject,
    SaveStep::WriteManifestTmp,
    SaveStep::ReplaceManifest,
    SaveStep::RecordGc,
];

/// Crash-point control returned by a save observer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveControl {
    /// Continue with the next transaction step.
    Continue,
    /// Simulate a kill immediately after the reported step.
    Abort,
}

/// v3.1 §F.2: one media file the committed project requires for playback.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaRequirement {
    /// Stable media identifier.
    pub media_id: MediaId,
    /// Project-relative proxy path.
    pub proxy_ref: String,
    /// BLAKE3 content hash recorded at import.
    pub hash: String,
}

/// v3.3 §6 / v3.1 §F.2 manifest committed after `project.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrentManifest {
    project_json_hash: String,
    project_revision: u64,
    schema_version: u32,
    /// v3.1 §F.2: media files that must exist for the committed project.
    #[serde(default)]
    required_media: Vec<MediaRequirement>,
    /// v3.1 §F.2: plugin state blobs (empty until Phase 3).
    #[serde(default)]
    required_blobs: Vec<String>,
    /// Caller-supplied commit timestamp (0 for Phase 0 manifests).
    #[serde(default)]
    created_at: i64,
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

    /// Returns media required by the committed project.
    pub fn required_media(&self) -> &[MediaRequirement] {
        &self.required_media
    }

    /// Returns plugin state blobs required by the committed project.
    pub fn required_blobs(&self) -> &[String] {
        &self.required_blobs
    }

    /// Returns the commit timestamp supplied by the caller.
    pub const fn created_at(&self) -> i64 {
        self.created_at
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

/// v3.1 §F.3 / v3 §10.2: missing-file report for one loaded pool asset.
///
/// Per v3.1 §F.3 a missing media file routes to the missing-file resolver instead of
/// refusing to open the project, so this is reported alongside a successful decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaPresence {
    /// Stable media identifier.
    pub media_id: MediaId,
    /// Project-relative proxy path.
    pub proxy_ref: String,
    /// Whether the proxy file is missing on disk.
    pub proxy_missing: bool,
    /// Original reference (project-relative or external absolute path).
    pub original_ref: Option<String>,
    /// Whether a referenced original is missing on disk.
    pub original_missing: bool,
    /// Storage ownership mode recorded in the pool.
    pub storage_mode: MediaStorageMode,
}

impl MediaPresence {
    /// Returns true when the asset needs the missing-file resolver.
    pub const fn needs_resolution(&self) -> bool {
        self.proxy_missing || self.original_missing
    }
}

/// v3.2 §4 decision plus the validated project selected by that decision.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadOutcome {
    decision: LoadDecision,
    loaded: Option<LoadedProject>,
    media_issues: Vec<MediaPresence>,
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

    /// Returns missing-media reports that must be routed to the resolver UI.
    pub fn media_issues(&self) -> &[MediaPresence] {
        &self.media_issues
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

/// v3.1 §F.2 step 1: writes one payload into `staging/` under its final relative path.
///
/// The payload is committed (renamed into place) by the next [`save_project`] call.
/// Content-addressed names make a rename collision equal content by construction.
pub fn stage_file(
    project_dir: impl AsRef<Path>,
    relative_ref: &str,
    bytes: &[u8],
) -> Result<PathBuf, SaveError> {
    let relative = Path::new(relative_ref);
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        return Err(SaveError::Io {
            operation: "validate staged reference",
            path: PathBuf::from(relative_ref),
            source: io::Error::new(
                io::ErrorKind::InvalidInput,
                "staged reference must be a project-relative path without `..`",
            ),
        });
    }
    let staged = project_dir.as_ref().join(STAGING_DIR).join(relative);
    if let Some(parent) = staged.parent() {
        create_dir(parent)?;
    }
    write_and_sync(&staged, bytes)?;
    Ok(staged)
}

/// v3.3 §6 Phase 0-compatible save entry point (no crash injection).
pub fn save_project(
    project_dir: impl AsRef<Path>,
    project: &Project,
    revision: ProjectRevision,
    app_version: impl Into<String>,
) -> Result<SaveResult, SaveError> {
    save_project_with_observer(project_dir, project, revision, app_version, 0, &mut |_| {
        SaveControl::Continue
    })
}

/// v3.1 §F.2 full save transaction with an injectable crash point after every step.
///
/// Step order: commit staging → project.json.tmp → .bak → atomic replace project.json →
/// manifest tmp → atomic replace manifest (commit point) → GC ledger append.
pub fn save_project_with_observer(
    project_dir: impl AsRef<Path>,
    project: &Project,
    revision: ProjectRevision,
    app_version: impl Into<String>,
    created_at: i64,
    observer: &mut dyn FnMut(SaveStep) -> SaveControl,
) -> Result<SaveResult, SaveError> {
    let project_dir = project_dir.as_ref();
    let manifest_dir = project_dir.join(MANIFESTS_DIR);
    create_dir(project_dir)?;
    create_dir(&manifest_dir)?;

    let previous_manifest = read_manifest(&manifest_dir.join(CURRENT_MANIFEST)).ok();

    // Step 1: staged payloads become durable project files before any reference lands.
    commit_staging(project_dir)?;
    checkpoint(observer, SaveStep::CommitStaging)?;

    // Step 2: serialize and fsync the new project generation out of place.
    let project_bytes = serialize_project_json(project, revision, app_version)?;
    let project_hash = blake3::hash(&project_bytes).to_hex().to_string();
    let project_tmp = project_dir.join(PROJECT_JSON_TMP);
    let project_path = project_dir.join(PROJECT_JSON);
    write_and_sync(&project_tmp, &project_bytes)?;
    checkpoint(observer, SaveStep::WriteProjectTmp)?;

    // Step 3: keep one durable previous generation.
    preserve_previous_generation(project_dir, previous_manifest.as_ref())?;
    checkpoint(observer, SaveStep::PreserveBackup)?;

    // Step 4: atomic replace of project.json.
    replace_and_sync(&project_tmp, &project_path)?;
    checkpoint(observer, SaveStep::ReplaceProject)?;

    // Step 5-6: manifest commit point.
    let manifest = CurrentManifest {
        project_json_hash: project_hash,
        project_revision: revision.get(),
        schema_version: SCHEMA_VERSION,
        required_media: required_media(project),
        required_blobs: project
            .tracks()
            .iter()
            .flat_map(float_core::Track::chain)
            .filter_map(|effect| effect.state_ref().map(|state| state.hash.clone()))
            .collect(),
        created_at,
    };
    let mut manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(SchemaError::from)?;
    manifest_bytes.push(b'\n');
    let manifest_tmp = manifest_dir.join(CURRENT_MANIFEST_TMP);
    let manifest_path = manifest_dir.join(CURRENT_MANIFEST);
    write_and_sync(&manifest_tmp, &manifest_bytes)?;
    checkpoint(observer, SaveStep::WriteManifestTmp)?;

    replace_and_sync(&manifest_tmp, &manifest_path)?;
    checkpoint(observer, SaveStep::ReplaceManifest)?;

    // Step 7: refs dropped by this save enter the delayed-GC ledger; never deleted here.
    if let Some(previous) = previous_manifest {
        gc::record_retired_refs(project_dir, &previous, &manifest, created_at)?;
    }
    checkpoint(observer, SaveStep::RecordGc)?;

    Ok(SaveResult { manifest })
}

/// v3.2 §4 load rule with mandatory fallback/recovery decisions and v3.1 §F.3
/// required-media presence verification.
pub fn load_project(project_dir: impl AsRef<Path>) -> LoadOutcome {
    let project_dir = project_dir.as_ref();
    let manifest_path = project_dir.join(MANIFESTS_DIR).join(CURRENT_MANIFEST);
    let manifest = match read_manifest(&manifest_path) {
        Ok(manifest) => manifest,
        Err(reason) => return load_backup(project_dir, reason),
    };
    if !schema::supported_schema(manifest.schema_version) {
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
                media_issues: Vec::new(),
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
        || loaded.project().meta().schema_version() != SCHEMA_VERSION
    {
        return load_backup(project_dir, CurrentFailureReason::ManifestMetadataMismatch);
    }

    let media_issues = check_media_presence(project_dir, loaded.project());
    LoadOutcome {
        decision: LoadDecision::UseCurrent,
        loaded: Some(loaded),
        media_issues,
    }
}

/// v3.1 §F.3: existence check for every pool asset of a successfully loaded project.
///
/// Returns only entries with at least one missing file. Original refs beginning with
/// `media/` are project-relative; anything else is treated as an external path.
pub fn check_media_presence(project_dir: &Path, project: &Project) -> Vec<MediaPresence> {
    let mut issues = Vec::new();
    for asset in project.pool() {
        let proxy_missing = !project_dir.join(asset.proxy_ref()).exists();
        let (original_ref, original_missing) = match asset.original_ref() {
            Some(reference) => {
                let path = resolve_media_ref(project_dir, reference);
                (Some(reference.to_owned()), !path.exists())
            }
            None => (None, false),
        };
        if proxy_missing || original_missing {
            issues.push(MediaPresence {
                media_id: asset.id(),
                proxy_ref: asset.proxy_ref().to_owned(),
                proxy_missing,
                original_ref,
                original_missing,
                storage_mode: asset.storage_mode(),
            });
        }
    }
    issues
}

/// Resolves a pool media reference to an on-disk path (project-relative or external).
pub fn resolve_media_ref(project_dir: &Path, reference: &str) -> PathBuf {
    let as_path = Path::new(reference);
    if as_path.is_absolute() {
        as_path.to_path_buf()
    } else {
        project_dir.join(as_path)
    }
}

fn required_media(project: &Project) -> Vec<MediaRequirement> {
    project
        .pool()
        .iter()
        .map(|asset| MediaRequirement {
            media_id: asset.id(),
            proxy_ref: asset.proxy_ref().to_owned(),
            hash: asset.hash().to_owned(),
        })
        .collect()
}

fn checkpoint(
    observer: &mut dyn FnMut(SaveStep) -> SaveControl,
    step: SaveStep,
) -> Result<(), SaveError> {
    match observer(step) {
        SaveControl::Continue => Ok(()),
        SaveControl::Abort => Err(SaveError::Aborted { after: step }),
    }
}

fn commit_staging(project_dir: &Path) -> Result<(), SaveError> {
    let staging_root = project_dir.join(STAGING_DIR);
    if !staging_root.exists() {
        return Ok(());
    }
    let mut staged = Vec::new();
    collect_files(&staging_root, &mut staged)?;
    for source in staged {
        let relative = source
            .strip_prefix(&staging_root)
            .expect("collected under staging root");
        let destination = project_dir.join(relative);
        if let Some(parent) = destination.parent() {
            create_dir(parent)?;
        }
        if destination.exists() {
            // Content-addressed names: same name means same content. Drop the duplicate.
            fs::remove_file(&source).map_err(|source_error| SaveError::Io {
                operation: "remove duplicate staged file",
                path: source.clone(),
                source: source_error,
            })?;
            continue;
        }
        replace_and_sync(&source, &destination)?;
    }
    Ok(())
}

fn collect_files(dir: &Path, output: &mut Vec<PathBuf>) -> Result<(), SaveError> {
    let entries = fs::read_dir(dir).map_err(|source| SaveError::Io {
        operation: "read staging directory",
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| SaveError::Io {
            operation: "read staging entry",
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, output)?;
        } else {
            output.push(path);
        }
    }
    Ok(())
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
        Ok(loaded) => {
            let media_issues = check_media_presence(project_dir, loaded.project());
            LoadOutcome {
                decision: LoadDecision::UseProjectBak {
                    reason: current_reason,
                },
                loaded: Some(loaded),
                media_issues,
            }
        }
        Err(SchemaError::SchemaMismatch { found, supported }) => LoadOutcome {
            decision: LoadDecision::EnterRecovery {
                reason: RecoveryReason::SchemaMismatch { found, supported },
            },
            loaded: None,
            media_issues: Vec::new(),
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
        media_issues: Vec::new(),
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
        media_issues: Vec::new(),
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

/// Keeps one durable previous generation as `project.json.bak`.
///
/// The current file is only promoted to the backup when it is a usable generation:
/// either the exact bytes the last manifest committed, or a document that still
/// decodes and validates. A corrupt or torn `project.json` must never replace the
/// only valid backup, otherwise a crash before the next replace leaves no
/// recoverable candidate at all.
/// Cuts an unterminated final line left by a crash mid-append.
///
/// The append-only JSONL logs (`history.jsonl`, `refine_journal.jsonl`, the GC
/// ledger) treat an unterminated last line as a torn write. Appending after it would
/// glue the next record onto the torn bytes and turn a valid new record into a
/// corrupt line, so every appender calls this first. Only the torn suffix after the
/// last newline is removed; complete lines are left untouched.
pub(crate) fn truncate_torn_tail(path: &Path) -> Result<(), SaveError> {
    use std::io::{Read, Seek, SeekFrom};

    let io_error = |operation: &'static str| {
        move |source| SaveError::Io {
            operation,
            path: path.to_path_buf(),
            source,
        }
    };
    let mut file = match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(source) => return Err(io_error("open log for torn-tail check")(source)),
    };
    let len = file
        .metadata()
        .map_err(io_error("inspect log length"))?
        .len();
    if len == 0 {
        return Ok(());
    }
    let mut last = [0_u8; 1];
    file.seek(SeekFrom::Start(len - 1))
        .and_then(|_| file.read_exact(&mut last))
        .map_err(io_error("read log tail"))?;
    if last[0] == b'\n' {
        return Ok(());
    }
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(0))
        .and_then(|_| file.read_to_end(&mut bytes))
        .map_err(io_error("read torn log"))?;
    let keep = bytes
        .iter()
        .rposition(|byte| *byte == b'\n')
        .map_or(0, |index| index as u64 + 1);
    file.set_len(keep)
        .map_err(io_error("truncate torn log tail"))?;
    file.sync_all().map_err(io_error("fsync repaired log"))
}

fn preserve_previous_generation(
    project_dir: &Path,
    previous_manifest: Option<&CurrentManifest>,
) -> Result<(), SaveError> {
    let current = project_dir.join(PROJECT_JSON);
    let bytes = match fs::read(&current) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(SaveError::Io {
                operation: "read previous project generation",
                path: current,
                source,
            });
        }
    };
    let committed = previous_manifest.is_some_and(|manifest| {
        blake3::hash(&bytes).to_hex().as_str() == manifest.project_json_hash
    });
    if !committed && deserialize_project_json(&bytes).is_err() {
        return Ok(());
    }

    let backup_tmp = project_dir.join(PROJECT_JSON_BAK_TMP);
    let backup = project_dir.join(PROJECT_JSON_BAK);
    write_and_sync(&backup_tmp, &bytes)?;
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
