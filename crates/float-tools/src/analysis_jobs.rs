//! Bounded, project-scoped persistence for asynchronous project analysis.

use crate::{ProjectAnalysisResult, ToolApi, ToolError, ToolErrorCode, ToolResult};
use float_core::ProjectId;
use fs4::fs_std::FileExt;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, Weak},
    thread,
};
use uuid::Uuid;

const MAX_JOBS: usize = 32;
const MAX_ACTIVE_JOBS: usize = 2;
const MAX_DIRECTORY_ENTRIES: usize = 64;
const MAX_RECORD_BYTES: usize = 256 * 1024;
const STORAGE_DIR: &str = ".floatdaw-analysis-jobs";

/// Lifecycle state of a durable project analysis job.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisJobState {
    /// The job is waiting for an analysis worker.
    Pending,
    /// The shared `analyze_project` implementation is rendering or measuring.
    Running,
    /// The measured result was recorded.
    Completed,
    /// Analysis or result persistence failed.
    Failed,
    /// The process stopped while the job was pending or running.
    Interrupted,
}

/// Persistence level attached to every accepted analysis job.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisJobDurability {
    /// The job and result are stored beside the project and survive process recreation.
    Project,
    /// The job exists only in this process because the API has no project persistence target.
    ProcessOnly,
    /// Project persistence failed after the job was accepted.
    Unavailable,
}

/// Signal scope supported by asynchronous project analysis.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisJobScope {
    /// Full project mix rendered by `analyze_project`.
    ProjectMix,
}

/// Stable response returned when an asynchronous analysis job starts.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize, JsonSchema)]
pub struct AnalysisJobStarted {
    /// UUID identifying this job across sessions and process restarts.
    pub job_id: String,
    /// Lifecycle state read when the start call returns.
    pub status: AnalysisJobState,
    /// Persistence guarantee for this job.
    pub durability: AnalysisJobDurability,
    /// True when project-scoped persistence is active.
    pub durable: bool,
}

/// Pollable analysis job state and its terminal result.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize, JsonSchema)]
pub struct AnalysisJobStatus {
    /// UUID identifying this job.
    pub job_id: String,
    /// Lifecycle state.
    pub status: AnalysisJobState,
    /// Scope measured by this job.
    pub scope: AnalysisJobScope,
    /// Persistence guarantee for this job.
    pub durability: AnalysisJobDurability,
    /// True when the current state and any result are durable.
    pub durable: bool,
    /// Result produced by the existing `analyze_project` implementation.
    pub result: Option<ProjectAnalysisResult>,
    /// Stable non-sensitive failure description for terminal failures.
    pub error: Option<String>,
    /// Indicates that the returned record was loaded from project storage.
    pub recovered: bool,
    /// Origin of the result: worker output or an existing project record.
    pub result_source: Option<String>,
    /// Verification state for a result loaded from project storage.
    pub result_verification: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct JobRecord {
    version: u32,
    // Insertion order survives recovery. Legacy records precede sequenced records;
    // their UUID provides a stable tie-breaker when historical order is unavailable.
    #[serde(default)]
    insertion_sequence: u64,
    job_id: Uuid,
    project_id: ProjectId,
    status: AnalysisJobState,
    durability: AnalysisJobDurability,
    durable: bool,
    range: Option<crate::SampleRange>,
    result: Option<ProjectAnalysisResult>,
    error: Option<String>,
    #[serde(skip)]
    recovered: bool,
}

fn valid_record(record: &JobRecord, project_id: ProjectId) -> bool {
    if record.project_id != project_id
        || record
            .error
            .as_ref()
            .is_some_and(|error| error.len() > 1024)
        || (record.durability == AnalysisJobDurability::Project && !record.durable)
        || (record.durability != AnalysisJobDurability::Project && record.durable)
    {
        return false;
    }
    if let Some(range) = record.range
        && range.start_sample >= range.end_sample
    {
        return false;
    }
    match record.status {
        AnalysisJobState::Completed => record.result.as_ref().is_some_and(|result| {
            record.error.is_none()
                && result.range.start_sample < result.range.end_sample
                && record.range.is_none_or(|range| {
                    let end_sample = range.end_sample.min(
                        range
                            .start_sample
                            .saturating_add(crate::api::MAX_PROJECT_ANALYSIS_FRAMES),
                    );
                    result.range.start_sample == range.start_sample
                        && result.range.end_sample == end_sample
                        && result.truncated == (range.end_sample > end_sample)
                })
        }),
        AnalysisJobState::Failed | AnalysisJobState::Interrupted => {
            record.result.is_none() && record.error.as_ref().is_some_and(|error| !error.is_empty())
        }
        AnalysisJobState::Pending | AnalysisJobState::Running => {
            record.result.is_none() && record.error.is_none()
        }
    }
}

#[derive(Default)]
struct JobState {
    loaded: bool,
    owner: bool,
    lease: Option<fs::File>,
    records: HashMap<Uuid, JobRecord>,
}

/// Shared project job store. Persistent instances are shared between APIs attached to the
/// same canonical project path and ProjectId so a reconnect never mistakes another live client
/// for a crashed process.
#[derive(Clone)]
pub(crate) struct AnalysisJobStore {
    project_dir: Option<PathBuf>,
    project_id: ProjectId,
    state: Arc<Mutex<JobState>>,
}

type SharedJobStates = Mutex<HashMap<(PathBuf, ProjectId), Weak<Mutex<JobState>>>>;

fn attached_stores() -> &'static SharedJobStates {
    static STORES: OnceLock<SharedJobStates> = OnceLock::new();
    STORES.get_or_init(|| Mutex::new(HashMap::new()))
}

impl AnalysisJobStore {
    pub(crate) fn attach(
        project_dir: Option<PathBuf>,
        project_id: ProjectId,
        service_scope: usize,
    ) -> Self {
        let Some(path) = project_dir else {
            let key = (
                PathBuf::from(format!("process-only-{service_scope}")),
                project_id,
            );
            let mut stores = attached_stores()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            stores.retain(|_, state| state.strong_count() > 0);
            let state = stores.get(&key).and_then(Weak::upgrade).unwrap_or_else(|| {
                let state = Arc::new(Mutex::new(JobState::default()));
                stores.insert(key, Arc::downgrade(&state));
                state
            });
            return Self {
                project_dir: None,
                project_id,
                state,
            };
        };
        let mut stores = attached_stores()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stores.retain(|_, state| state.strong_count() > 0);
        let path = fs::canonicalize(&path).unwrap_or(path);
        let key = (path.clone(), project_id);
        let state = stores.get(&key).and_then(Weak::upgrade).unwrap_or_else(|| {
            let state = Arc::new(Mutex::new(JobState::default()));
            stores.insert(key, Arc::downgrade(&state));
            state
        });
        Self {
            project_dir: Some(path),
            project_id,
            state,
        }
    }

    fn load(&self, state: &mut JobState) -> ToolResult<()> {
        if state.loaded {
            return Ok(());
        }
        if let Some(project_dir) = &self.project_dir {
            let directory = project_dir.join(STORAGE_DIR);
            ensure_directory(&directory)?;
            if directory.exists() {
                ensure_directory(&directory)?;
            }
            let lease = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(directory.join("owner.lock"))
                .map_err(|_| persistence_unavailable())?;
            state.owner = match lease.try_lock_exclusive() {
                Ok(true) => true,
                Ok(false) => false,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => false,
                Err(_) => return Err(persistence_unavailable()),
            };
            if state.owner {
                state.lease = Some(lease);
            }
            match fs::read_dir(&directory) {
                Ok(entries) => {
                    for (index, entry) in entries.enumerate() {
                        if index >= MAX_DIRECTORY_ENTRIES {
                            return Err(persistence_unavailable());
                        }
                        let entry = entry.map_err(|_| persistence_unavailable())?;
                        let path = entry.path();
                        let name = entry.file_name();
                        let Some(name) = name.to_str() else { continue };
                        let Some(stem) = name.strip_suffix(".json") else {
                            continue;
                        };
                        let Ok(job_id) = Uuid::parse_str(stem) else {
                            continue;
                        };
                        if entry
                            .file_type()
                            .map_err(|_| persistence_unavailable())?
                            .is_symlink()
                            || !path.is_file()
                        {
                            continue;
                        }
                        let metadata = entry.metadata().map_err(|_| persistence_unavailable())?;
                        if metadata.len() as usize > MAX_RECORD_BYTES {
                            continue;
                        }
                        let mut bytes = Vec::with_capacity(metadata.len() as usize);
                        fs::File::open(&path)
                            .and_then(|file| {
                                file.take((MAX_RECORD_BYTES + 1) as u64)
                                    .read_to_end(&mut bytes)
                            })
                            .map_err(|_| persistence_unavailable())?;
                        if bytes.len() > MAX_RECORD_BYTES {
                            continue;
                        }
                        let Ok(mut record) = serde_json::from_slice::<JobRecord>(&bytes) else {
                            continue;
                        };
                        if record.version != 1
                            || record.job_id != job_id
                            || record.project_id != self.project_id
                            || !valid_record(&record, self.project_id)
                        {
                            continue;
                        }
                        if state.records.len() >= MAX_JOBS {
                            return Err(persistence_unavailable());
                        }
                        record.recovered = true;
                        if state.owner
                            && matches!(
                                record.status,
                                AnalysisJobState::Pending | AnalysisJobState::Running
                            )
                        {
                            record.status = AnalysisJobState::Interrupted;
                            record.result = None;
                            record.error =
                                Some("The analysis process stopped before completion.".into());
                            self.write_record(&record)?;
                        }
                        state.records.insert(job_id, record);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(persistence_unavailable()),
            }
        }
        state.loaded = true;
        Ok(())
    }

    fn write_record(&self, record: &JobRecord) -> ToolResult<()> {
        if record.project_id != self.project_id || !valid_record(record, self.project_id) {
            return Err(persistence_unavailable());
        }
        let Some(project_dir) = &self.project_dir else {
            return Ok(());
        };
        let bytes = serde_json::to_vec(record).map_err(|_| persistence_unavailable())?;
        if bytes.len() > MAX_RECORD_BYTES {
            return Err(persistence_unavailable());
        }
        let directory = project_dir.join(STORAGE_DIR);
        ensure_directory(&directory)?;
        let staging = directory.join("staging");
        ensure_directory(&staging)?;
        let destination = directory.join(format!("{}.json", record.job_id));
        let mut temporary =
            tempfile::NamedTempFile::new_in(&staging).map_err(|_| persistence_unavailable())?;
        temporary
            .write_all(&bytes)
            .and_then(|()| temporary.as_file().sync_all())
            .map_err(|_| persistence_unavailable())?;
        persist_record_file(temporary, &destination)?;
        sync_directory(&directory)?;
        Ok(())
    }

    fn reserve(&self, range: Option<crate::SampleRange>) -> ToolResult<JobRecord> {
        if range.is_some_and(|range| range.start_sample >= range.end_sample) {
            return Err(ToolError::new(
                ToolErrorCode::Validation,
                "The analysis range must have a positive length.",
            ));
        }
        let job_id = Uuid::new_v4();
        let durability = if self.project_dir.is_some() {
            AnalysisJobDurability::Project
        } else {
            AnalysisJobDurability::ProcessOnly
        };
        let mut record = JobRecord {
            version: 1,
            insertion_sequence: 0,
            job_id,
            project_id: self.project_id,
            status: AnalysisJobState::Pending,
            durability,
            durable: self.project_dir.is_some(),
            range,
            result: None,
            error: None,
            recovered: false,
        };
        let mut state = self.state.lock().map_err(|_| persistence_unavailable())?;
        self.load(&mut state)?;
        if self.project_dir.is_some() && !state.owner {
            return Err(persistence_unavailable());
        }
        if state
            .records
            .values()
            .filter(|record| {
                matches!(
                    record.status,
                    AnalysisJobState::Pending | AnalysisJobState::Running
                )
            })
            .count()
            >= MAX_ACTIVE_JOBS
        {
            return Err(ToolError::new(
                ToolErrorCode::Validation,
                "The project already has the maximum number of active analysis jobs.",
            ));
        }
        record.insertion_sequence = state
            .records
            .values()
            .map(|record| record.insertion_sequence)
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(persistence_unavailable)?;
        while state.records.len() >= MAX_JOBS {
            let oldest = state
                .records
                .values()
                .filter(|record| {
                    matches!(
                        record.status,
                        AnalysisJobState::Completed
                            | AnalysisJobState::Failed
                            | AnalysisJobState::Interrupted
                    )
                })
                .min_by_key(|record| (record.insertion_sequence, record.job_id))
                .map(|record| record.job_id)
                .ok_or_else(|| {
                    ToolError::new(
                        ToolErrorCode::Validation,
                        "The project analysis job store is full.",
                    )
                })?;
            if let Some(directory) = &self.project_dir {
                remove_record_file(&directory.join(STORAGE_DIR).join(format!("{oldest}.json")))?;
                sync_directory(&directory.join(STORAGE_DIR))?;
            }
            state.records.remove(&oldest);
        }
        self.write_record(&record)?;
        state.records.insert(job_id, record.clone());
        Ok(record)
    }

    fn transition(
        &self,
        job_id: Uuid,
        status: AnalysisJobState,
        result: Option<ProjectAnalysisResult>,
        error: Option<String>,
    ) -> ToolResult<()> {
        let mut state = self.state.lock().map_err(|_| persistence_unavailable())?;
        if let Some(record) = state.records.get(&job_id) {
            let mut next = record.clone();
            next.status = status;
            next.result = result;
            next.error = error;
            next.recovered = false;
            if self.project_dir.is_some() && self.write_record(&next).is_err() {
                let mut unavailable = next;
                unavailable.status = AnalysisJobState::Failed;
                unavailable.durable = false;
                unavailable.durability = AnalysisJobDurability::Unavailable;
                unavailable.result = None;
                unavailable.error = Some("The analysis result could not be persisted.".into());
                if let Some(slot) = state.records.get_mut(&job_id) {
                    *slot = unavailable;
                }
                return Err(persistence_unavailable());
            }
            state.records.insert(job_id, next);
            return Ok(());
        }
        Err(ToolError::new(
            ToolErrorCode::NotFound,
            "Analysis job not found in this project.",
        ))
    }

    fn status(&self, job_id: Uuid) -> ToolResult<AnalysisJobStatus> {
        let mut state = self.state.lock().map_err(|_| persistence_unavailable())?;
        if self.project_dir.is_some() && state.loaded && !state.owner {
            state.loaded = false;
            state.records.clear();
        }
        self.load(&mut state)?;
        let record = state.records.get(&job_id).ok_or_else(|| {
            ToolError::new(
                ToolErrorCode::NotFound,
                "Analysis job not found in this project.",
            )
        })?;
        Ok(AnalysisJobStatus {
            job_id: job_id.to_string(),
            status: record.status,
            scope: AnalysisJobScope::ProjectMix,
            durability: record.durability,
            durable: record.durable,
            result: record.result.clone(),
            error: record.error.clone(),
            recovered: record.recovered,
            result_source: record.result.as_ref().map(|_| {
                if record.recovered {
                    "persisted_record"
                } else {
                    "worker_output"
                }
                .to_owned()
            }),
            result_verification: record
                .result
                .as_ref()
                .filter(|_| record.recovered)
                .map(|_| "not_reverified".to_owned()),
        })
    }

    fn discard_unstarted(&self, job_id: Uuid) -> ToolResult<()> {
        let mut state = self.state.lock().map_err(|_| persistence_unavailable())?;
        if let Some(directory) = &self.project_dir {
            let path = directory.join(STORAGE_DIR).join(format!("{job_id}.json"));
            match fs::remove_file(path) {
                Ok(()) => sync_directory(&directory.join(STORAGE_DIR))?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(persistence_unavailable()),
            }
        }
        state.records.remove(&job_id);
        Ok(())
    }
}

impl ToolApi {
    /// Starts a background job that uses the same renderer and measurements as `analyze_project`.
    pub fn start_analysis_job(
        &self,
        range: Option<crate::SampleRange>,
    ) -> ToolResult<AnalysisJobStarted> {
        let jobs = self
            .analysis_jobs
            .as_ref()
            .ok_or_else(persistence_unavailable)?;
        self.snapshot()?;
        let record = jobs.reserve(range)?;
        let job_id = record.job_id;
        if let Err(error) = jobs.transition(job_id, AnalysisJobState::Running, None, None) {
            let _ = jobs.discard_unstarted(job_id);
            return Err(error);
        }
        let api = self.clone_for_analysis_job();
        let jobs = jobs.clone();
        let worker_jobs = jobs.clone();
        let range = record.range;
        let spawn = thread::Builder::new()
            .name(format!("analysis-{}", &job_id.to_string()[..8]))
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    api.analyze_project(range)
                }));
                match result {
                    Ok(Ok(result)) => {
                        let _ = worker_jobs.transition(
                            job_id,
                            AnalysisJobState::Completed,
                            Some(result),
                            None,
                        );
                    }
                    Ok(Err(_)) => {
                        let _ = worker_jobs.transition(
                            job_id,
                            AnalysisJobState::Failed,
                            None,
                            Some("Project analysis failed.".into()),
                        );
                    }
                    Err(_) => {
                        let _ = worker_jobs.transition(
                            job_id,
                            AnalysisJobState::Failed,
                            None,
                            Some("Project analysis worker panicked.".into()),
                        );
                    }
                }
            });
        if spawn.is_err() {
            let _ = jobs.transition(
                job_id,
                AnalysisJobState::Failed,
                None,
                Some("Could not start the analysis worker.".into()),
            );
        }
        let status = jobs.status(job_id)?;
        Ok(AnalysisJobStarted {
            job_id: job_id.to_string(),
            status: status.status,
            durability: status.durability,
            durable: status.durable,
        })
    }

    /// Reads a project-scoped analysis job without starting or repeating its work.
    pub fn get_analysis_job_status(&self, job_id: &str) -> ToolResult<AnalysisJobStatus> {
        let job_id = Uuid::parse_str(job_id)
            .map_err(|_| ToolError::new(ToolErrorCode::Validation, "`job_id` must be a UUID."))?;
        self.analysis_jobs
            .as_ref()
            .ok_or_else(persistence_unavailable)?
            .status(job_id)
    }

    fn clone_for_analysis_job(&self) -> Self {
        self.for_agent_run(self.session_id().to_owned(), None)
    }
}

fn ensure_directory(path: &std::path::Path) -> ToolResult<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_dir() && !metadata.file_type().is_symlink() => {
            Ok(())
        }
        Ok(_) => Err(persistence_unavailable()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(path).map_err(|_| persistence_unavailable())?;
            ensure_directory(path)
        }
        Err(_) => Err(persistence_unavailable()),
    }
}

fn is_transient_windows_file_lock(error: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        error.kind() == std::io::ErrorKind::PermissionDenied
            || matches!(error.raw_os_error(), Some(5 | 32))
    }
    #[cfg(not(windows))]
    {
        let _ = error;
        false
    }
}

fn persist_record_file(
    mut temporary: tempfile::NamedTempFile,
    destination: &std::path::Path,
) -> ToolResult<()> {
    const MAX_ATTEMPTS: usize = 10;
    for attempt in 0..MAX_ATTEMPTS {
        match temporary.persist(destination) {
            Ok(_) => return Ok(()),
            Err(err)
                if is_transient_windows_file_lock(&err.error)
                    && !destination.is_dir()
                    && attempt + 1 < MAX_ATTEMPTS =>
            {
                temporary = err.file;
                std::thread::sleep(std::time::Duration::from_millis(5 * (attempt as u64 + 1)));
            }
            Err(_) => return Err(persistence_unavailable()),
        }
    }
    Err(persistence_unavailable())
}

fn remove_record_file(path: &std::path::Path) -> ToolResult<()> {
    const MAX_ATTEMPTS: usize = 10;
    for attempt in 0..MAX_ATTEMPTS {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(err)
                if is_transient_windows_file_lock(&err)
                    && !path.is_dir()
                    && attempt + 1 < MAX_ATTEMPTS =>
            {
                std::thread::sleep(std::time::Duration::from_millis(5 * (attempt as u64 + 1)));
            }
            Err(_) => return Err(persistence_unavailable()),
        }
    }
    Err(persistence_unavailable())
}

fn sync_directory(path: &std::path::Path) -> ToolResult<()> {
    #[cfg(unix)]
    fs::File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| persistence_unavailable())?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn persistence_unavailable() -> ToolError {
    ToolError::new(
        ToolErrorCode::NotAvailable,
        "Project analysis job persistence is unavailable.",
    )
    .with_detail("durability", serde_json::json!("unavailable"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_records_load_and_prune_by_uuid_before_sequenced_records() {
        let project = tempfile::tempdir().unwrap();
        let project_id = ProjectId::from_uuid(Uuid::new_v4());
        let directory = project.path().join(STORAGE_DIR);
        fs::create_dir(&directory).unwrap();
        for index in 1..=MAX_JOBS {
            let id = Uuid::from_u128(index as u128);
            let legacy = serde_json::json!({
                "version":1, "job_id":id, "project_id":project_id,
                "status":"failed", "durability":"project", "durable":true,
                "range":null, "result":null, "error":"failed"
            });
            fs::write(
                directory.join(format!("{id}.json")),
                serde_json::to_vec(&legacy).unwrap(),
            )
            .unwrap();
        }
        let store = AnalysisJobStore::attach(Some(project.path().to_owned()), project_id, 1);
        assert!(store.status(Uuid::from_u128(1)).unwrap().recovered);
        let new = store.reserve(None).unwrap();
        assert_eq!(new.insertion_sequence, 1);
        assert!(store.status(Uuid::from_u128(1)).is_err());
        assert!(store.status(Uuid::from_u128(2)).is_ok());
        assert_eq!(
            store.status(new.job_id).unwrap().status,
            AnalysisJobState::Pending
        );
    }

    #[test]
    fn pruning_retains_newest_terminal_jobs_in_memory() {
        check_pruning(false);
    }

    #[test]
    fn pruning_retains_newest_terminal_jobs_after_reload() {
        check_pruning(true);
    }

    fn check_pruning(reload: bool) {
        let project = tempfile::tempdir().unwrap();
        let project_id = ProjectId::from_uuid(Uuid::new_v4());
        let mut store = AnalysisJobStore::attach(Some(project.path().to_owned()), project_id, 1);
        let active = store.reserve(None).unwrap().job_id;
        let mut terminal = std::collections::VecDeque::new();
        for _ in 0..(MAX_JOBS - 1) {
            let job = store.reserve(None).unwrap();
            store
                .transition(
                    job.job_id,
                    AnalysisJobState::Failed,
                    None,
                    Some("failed".into()),
                )
                .unwrap();
            terminal.push_back(job.job_id);
        }
        if reload {
            drop(store);
            store = AnalysisJobStore::attach(Some(project.path().to_owned()), project_id, 1);
            assert_eq!(
                store.status(active).unwrap().status,
                AnalysisJobState::Interrupted
            );
            // Recovery makes the oldest active job terminal, so it is evicted first.
            terminal.push_front(active);
        }
        for _ in 0..MAX_JOBS {
            let oldest = terminal.pop_front().unwrap();
            let job = store.reserve(None).unwrap();
            assert!(
                store.status(oldest).is_err(),
                "oldest terminal record must be pruned (reload={reload})"
            );
            for retained in &terminal {
                assert!(
                    store.status(*retained).is_ok(),
                    "newer terminal record must survive"
                );
            }
            if !reload {
                assert_eq!(
                    store.status(active).unwrap().status,
                    AnalysisJobState::Pending
                );
            }
            store
                .transition(
                    job.job_id,
                    AnalysisJobState::Failed,
                    None,
                    Some("failed".into()),
                )
                .unwrap();
            terminal.push_back(job.job_id);
        }
    }

    #[test]
    fn a_reloaded_pending_job_becomes_interrupted() {
        let project = tempfile::tempdir().unwrap();
        let project_id = ProjectId::from_uuid(Uuid::new_v4());
        let store = AnalysisJobStore::attach(Some(project.path().to_path_buf()), project_id, 1);
        let id = Uuid::new_v4();
        let record = JobRecord {
            version: 1,
            insertion_sequence: 0,
            job_id: id,
            project_id,
            status: AnalysisJobState::Running,
            durability: AnalysisJobDurability::Project,
            durable: true,
            range: None,
            result: None,
            error: None,
            recovered: false,
        };
        store.write_record(&record).unwrap();
        let restarted = AnalysisJobStore {
            project_dir: store.project_dir.clone(),
            project_id,
            state: Arc::new(Mutex::new(JobState::default())),
        };
        assert_eq!(
            restarted.status(id).unwrap().status,
            AnalysisJobState::Interrupted
        );
    }

    #[test]
    fn a_completed_result_survives_store_recreation_without_rerunning() {
        let project = tempfile::tempdir().unwrap();
        let project_id = ProjectId::from_uuid(Uuid::new_v4());
        let store = AnalysisJobStore::attach(Some(project.path().to_path_buf()), project_id, 1);
        let id = Uuid::new_v4();
        let result = ProjectAnalysisResult {
            retry_hint: None,
            revision: 17,
            range: crate::SampleRange {
                start_sample: 128,
                end_sample: 512,
            },
            project_end_sample: 1024,
            truncated: false,
            fidelity: crate::PreviewFidelity::Full,
            analysis: float_dsp::analyze_interleaved(&[], 2, 48_000, float_dsp::AnalysisKind::Full),
            short_term_series: None,
            stereo: None,
        };
        store
            .write_record(&JobRecord {
                version: 1,
                insertion_sequence: 0,
                job_id: id,
                project_id,
                status: AnalysisJobState::Completed,
                durability: AnalysisJobDurability::Project,
                durable: true,
                range: Some(result.range),
                result: Some(result.clone()),
                error: None,
                recovered: false,
            })
            .unwrap();

        let restarted = AnalysisJobStore {
            project_dir: store.project_dir.clone(),
            project_id,
            state: Arc::new(Mutex::new(JobState::default())),
        };
        let recovered = restarted.status(id).unwrap();
        assert_eq!(recovered.status, AnalysisJobState::Completed);
        assert_eq!(recovered.result, Some(result));
    }

    #[test]
    fn truncated_analysis_at_the_shared_render_cap_is_a_valid_durable_result() {
        let project_id = ProjectId::from_uuid(Uuid::new_v4());
        let start_sample = 128;
        let capped_end = start_sample + crate::api::MAX_PROJECT_ANALYSIS_FRAMES;
        let record = JobRecord {
            version: 1,
            insertion_sequence: 0,
            job_id: Uuid::new_v4(),
            project_id,
            status: AnalysisJobState::Completed,
            durability: AnalysisJobDurability::Project,
            durable: true,
            range: Some(crate::SampleRange {
                start_sample,
                end_sample: capped_end + 512,
            }),
            result: Some(ProjectAnalysisResult {
                retry_hint: None,
                revision: 17,
                range: crate::SampleRange {
                    start_sample,
                    end_sample: capped_end,
                },
                project_end_sample: capped_end + 1024,
                truncated: true,
                fidelity: crate::PreviewFidelity::Full,
                analysis: float_dsp::analyze_interleaved(
                    &[],
                    2,
                    48_000,
                    float_dsp::AnalysisKind::Full,
                ),
                short_term_series: None,
                stereo: None,
            }),
            error: None,
            recovered: false,
        };
        assert!(
            valid_record(&record, project_id),
            "analyze_project legitimately clamps oversized requests"
        );
        let project = tempfile::tempdir().unwrap();
        let store = AnalysisJobStore::attach(Some(project.path().to_owned()), project_id, 1);
        store.write_record(&record).unwrap();
    }

    #[test]
    fn malformed_and_oversized_store_entries_are_ignored() {
        let project = tempfile::tempdir().unwrap();
        let directory = project.path().join(STORAGE_DIR);
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("not-a-uuid.json"), b"{}").unwrap();
        fs::write(
            directory.join(format!("{}.json", Uuid::new_v4())),
            vec![b'x'; MAX_RECORD_BYTES + 1],
        )
        .unwrap();
        let store = AnalysisJobStore {
            project_dir: Some(project.path().to_path_buf()),
            project_id: ProjectId::from_uuid(Uuid::new_v4()),
            state: Arc::new(Mutex::new(JobState::default())),
        };
        let mut state = store.state.lock().unwrap();
        store.load(&mut state).unwrap();
        assert!(state.records.is_empty());
    }

    #[test]
    fn malformed_status_result_combinations_are_not_returned_as_measurements() {
        let project = tempfile::tempdir().unwrap();
        let directory = project.path().join(STORAGE_DIR);
        fs::create_dir_all(&directory).unwrap();
        let project_id = ProjectId::from_uuid(Uuid::new_v4());
        let id = Uuid::new_v4();
        let malformed = JobRecord {
            version: 1,
            insertion_sequence: 0,
            job_id: id,
            project_id,
            status: AnalysisJobState::Completed,
            durability: AnalysisJobDurability::Project,
            durable: true,
            range: None,
            result: None,
            error: None,
            recovered: false,
        };
        fs::write(
            directory.join(format!("{id}.json")),
            serde_json::to_vec(&malformed).unwrap(),
        )
        .unwrap();
        let store = AnalysisJobStore {
            project_dir: Some(project.path().to_path_buf()),
            project_id,
            state: Arc::new(Mutex::new(JobState::default())),
        };
        assert_eq!(
            store.status(id).unwrap_err().code(),
            ToolErrorCode::NotFound
        );
    }

    #[test]
    fn scan_overflow_is_reported_instead_of_truncated() {
        let project = tempfile::tempdir().unwrap();
        let directory = project.path().join(STORAGE_DIR);
        fs::create_dir_all(&directory).unwrap();
        for index in 0..(MAX_DIRECTORY_ENTRIES + 1) {
            fs::write(directory.join(format!("noise-{index}")), b"x").unwrap();
        }
        let store = AnalysisJobStore {
            project_dir: Some(project.path().to_path_buf()),
            project_id: ProjectId::from_uuid(Uuid::new_v4()),
            state: Arc::new(Mutex::new(JobState::default())),
        };
        assert_eq!(
            store.status(Uuid::new_v4()).unwrap_err().code(),
            ToolErrorCode::NotAvailable
        );
    }

    #[test]
    fn failed_eviction_keeps_the_record_in_memory_and_rejects_the_new_job() {
        let project = tempfile::tempdir().unwrap();
        let project_id = ProjectId::from_uuid(Uuid::new_v4());
        let store = AnalysisJobStore::attach(Some(project.path().to_path_buf()), project_id, 1);
        let mut state = store.state.lock().unwrap();
        store.load(&mut state).unwrap();
        let directory = project.path().join(STORAGE_DIR);
        for _ in 0..MAX_JOBS {
            let id = Uuid::new_v4();
            let record = JobRecord {
                version: 1,
                insertion_sequence: 0,
                job_id: id,
                project_id,
                status: AnalysisJobState::Failed,
                durability: AnalysisJobDurability::Project,
                durable: true,
                range: None,
                result: None,
                error: Some("analysis failed".into()),
                recovered: false,
            };
            store.write_record(&record).unwrap();
            state.records.insert(id, record);
            fs::remove_file(directory.join(format!("{id}.json"))).unwrap();
            fs::create_dir(directory.join(format!("{id}.json"))).unwrap();
        }
        let before = state.records.len();
        drop(state);
        assert_eq!(
            store.reserve(None).unwrap_err().code(),
            ToolErrorCode::NotAvailable
        );
        assert_eq!(store.state.lock().unwrap().records.len(), before);
    }

    #[test]
    fn failed_running_write_is_reported_unavailable_and_does_not_keep_an_active_slot() {
        let project = tempfile::tempdir().unwrap();
        let project_id = ProjectId::from_uuid(Uuid::new_v4());
        let store = AnalysisJobStore::attach(Some(project.path().to_path_buf()), project_id, 1);
        let pending = store.reserve(None).unwrap();
        let record_path = project
            .path()
            .join(STORAGE_DIR)
            .join(format!("{}.json", pending.job_id));
        fs::remove_file(&record_path).unwrap();
        fs::create_dir(&record_path).unwrap();
        assert!(
            store
                .transition(pending.job_id, AnalysisJobState::Running, None, None)
                .is_err()
        );
        let status = store.status(pending.job_id).unwrap();
        assert_eq!(status.status, AnalysisJobState::Failed);
        assert_eq!(status.durability, AnalysisJobDurability::Unavailable);
        assert!(!status.durable);
        assert!(store.reserve(None).is_ok());
    }

    #[test]
    fn busy_owner_lease_keeps_active_record_running_and_rejects_a_second_start() {
        let project = tempfile::tempdir().unwrap();
        let project_id = ProjectId::from_uuid(Uuid::new_v4());
        let owner = AnalysisJobStore::attach(Some(project.path().to_path_buf()), project_id, 1);
        let active = owner.reserve(None).unwrap();
        owner
            .transition(active.job_id, AnalysisJobState::Running, None, None)
            .unwrap();
        let observer = AnalysisJobStore {
            project_dir: owner.project_dir.clone(),
            project_id,
            state: Arc::new(Mutex::new(JobState::default())),
        };
        assert_eq!(
            observer.status(active.job_id).unwrap().status,
            AnalysisJobState::Running
        );
        assert_eq!(
            observer.reserve(None).unwrap_err().code(),
            ToolErrorCode::NotAvailable
        );
    }

    #[test]
    fn observer_process_reads_active_record_without_interrupting_owner() {
        let Ok(path) = std::env::var("NOX_ANALYSIS_JOB_PROJECT") else {
            return;
        };
        let project_id = ProjectId::from_uuid(
            Uuid::parse_str(&std::env::var("NOX_ANALYSIS_JOB_PROJECT_ID").unwrap()).unwrap(),
        );
        let job_id = Uuid::parse_str(&std::env::var("NOX_ANALYSIS_JOB_ID").unwrap()).unwrap();
        let observer = AnalysisJobStore::attach(
            Some(PathBuf::from(path)),
            project_id,
            std::process::id() as usize,
        );
        assert_eq!(
            observer.status(job_id).unwrap().status,
            AnalysisJobState::Running
        );
        assert_eq!(
            observer.reserve(None).unwrap_err().code(),
            ToolErrorCode::NotAvailable
        );
    }

    #[test]
    fn lease_is_respected_by_a_second_process() {
        let project = tempfile::tempdir().unwrap();
        let project_id = ProjectId::from_uuid(Uuid::new_v4());
        let owner = AnalysisJobStore::attach(Some(project.path().to_path_buf()), project_id, 1);
        let active = owner.reserve(None).unwrap();
        owner
            .transition(active.job_id, AnalysisJobState::Running, None, None)
            .unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("analysis_jobs::tests::observer_process_reads_active_record_without_interruption")
            .arg("--nocapture")
            .env("NOX_ANALYSIS_JOB_PROJECT", project.path())
            .env(
                "NOX_ANALYSIS_JOB_PROJECT_ID",
                project_id.as_uuid().to_string(),
            )
            .env("NOX_ANALYSIS_JOB_ID", active.job_id.to_string())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "child process failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn active_job_limit_is_project_wide_and_bounded() {
        let project = tempfile::tempdir().unwrap();
        let project_id = ProjectId::from_uuid(Uuid::new_v4());
        let first = AnalysisJobStore::attach(Some(project.path().to_path_buf()), project_id, 1);
        let attached = AnalysisJobStore::attach(Some(project.path().to_path_buf()), project_id, 1);
        first.reserve(None).unwrap();
        attached.reserve(None).unwrap();
        let error = first.reserve(None).unwrap_err();
        assert_eq!(error.code(), ToolErrorCode::Validation);
    }
}
