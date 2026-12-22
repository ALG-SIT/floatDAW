//! Offline semantic search over user-approved loop folders.

use crate::sample_musical::{ANALYZER_VERSION, MusicalMetadata, SampleFilters, acoustic};
use crate::settings::{AppSettings, LoopEntry};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, UNIX_EPOCH};

const INDEX_FILE: &str = "sound-library/loop-index.json";
const INDEX_VERSION: u32 = 1;
static INDEX_GATE: OnceLock<Mutex<()>> = OnceLock::new();
static INDEXER_STARTED: AtomicBool = AtomicBool::new(false);
static REANALYZE_REQUESTED: AtomicBool = AtomicBool::new(false);
static REFRESH_REQUESTED: AtomicBool = AtomicBool::new(true);
static INDEXING: AtomicBool = AtomicBool::new(false);
static LAST_UNAVAILABLE: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
static LAST_BUSY: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
static LAST_TIMEOUT: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
static LAST_INVALID_MODEL_OUTPUT: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
static LAST_REFRESH_FAILURE: OnceLock<Mutex<Option<BackgroundRefreshFailure>>> = OnceLock::new();
const REFRESH_FAILURE_CODE: &str = "index_refresh_failed";
const REFRESH_FAILURE_MESSAGE: &str = "index_refresh_failed: loop library refresh failed";
const REFRESH_FAILURE_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(300);

#[derive(Clone)]
struct BackgroundRefreshFailure {
    config_dir: PathBuf,
    failed_at: Instant,
}

/// Live counters of the running or last refresh, for the progress display.
#[derive(Clone, Debug, PartialEq, Eq)]
struct IndexProgress {
    config_dir: PathBuf,
    /// Loops in the registered folders.
    library_total: usize,
    /// Loops whose vectorization finished, including rejected files.
    processed: usize,
    embedded: usize,
    failed: usize,
    phase: &'static str,
    phase_total: usize,
    phase_done: usize,
}

static INDEX_PROGRESS: Mutex<Option<IndexProgress>> = Mutex::new(None);
/// Rewriting a large index after every batch costs more than the batch, so
/// intermediate snapshots are written at most this often.
const PROGRESS_PUBLISH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);

fn set_index_progress(progress: IndexProgress) {
    *INDEX_PROGRESS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(progress);
}

fn index_progress_for(config_dir: &Path) -> Option<IndexProgress> {
    INDEX_PROGRESS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
        .filter(|progress| progress.config_dir == config_dir)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct EmbeddingFailureCache {
    code: String,
    space: String,
    /// Worker generation that rejected the file. Older rejections are retried
    /// because the worker gained support for inputs it once refused.
    #[serde(default)]
    worker: u32,
}

/// Version 1 embeds audio longer than 60 s from evenly spaced windows; version 2
/// decodes WAVs with odd-sized metadata chunks that the first decoder rejected.
const EMBEDDING_WORKER_VERSION: u32 = 2;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct IndexedLoop {
    entry: LoopEntry,
    size: u64,
    modified_ns: u128,
    embedding: Option<crate::sound_embedding::SoundEmbedding>,
    analysis: Value,
    #[serde(default)]
    embedding_failure: Option<EmbeddingFailureCache>,
}

#[derive(Default, Serialize, Deserialize)]
struct LoopIndex {
    version: u32,
    entries: Vec<IndexedLoop>,
    last_error: Option<String>,
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static ADMISSION_COUNT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

#[cfg(any(test, feature = "test-support"))]
pub(crate) struct AdmissionGuard;

#[cfg(any(test, feature = "test-support"))]
impl AdmissionGuard {
    pub(crate) fn new() -> Self {
        ADMISSION_COUNT.with(|count| assert!(count.replace(Some(0)).is_none()));
        Self
    }

    pub(crate) fn count(&self) -> usize {
        ADMISSION_COUNT.with(|count| count.get().expect("admission guard is active"))
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for AdmissionGuard {
    fn drop(&mut self) {
        ADMISSION_COUNT.with(|count| count.set(None));
    }
}

#[cfg(any(test, feature = "test-support"))]
/// Counts startup admissions on this thread until the returned probe is dropped.
pub fn observe_admissions() -> impl Fn() -> usize {
    let guard = AdmissionGuard::new();
    move || guard.count()
}

#[cfg(any(test, feature = "test-support"))]
fn intercept_admission() -> bool {
    ADMISSION_COUNT.with(|count| match count.get() {
        Some(value) => {
            count.set(Some(value + 1));
            true
        }
        None => false,
    })
}

/// Starts a low-priority worker that incrementally refreshes the persistent index.
pub(crate) fn start_background_indexer(config_dir: PathBuf) {
    #[cfg(any(test, feature = "test-support"))]
    if intercept_admission() {
        return;
    }
    if INDEXER_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::Builder::new()
        .name("float-loop-indexer".to_owned())
        .spawn(move || {
            loop {
                if REFRESH_REQUESTED.swap(false, Ordering::AcqRel) {
                    INDEXING.store(true, Ordering::Release);
                    let force_analysis = REANALYZE_REQUESTED.swap(false, Ordering::AcqRel);
                    let result = refresh_mode(&config_dir, force_analysis);
                    record_background_refresh_result(&config_dir, &result);
                    INDEXING.store(false, Ordering::Release);
                } else {
                    retry_after_cooldown(&config_dir, Instant::now());
                }
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        })
        .ok();
}

fn retry_after_cooldown(config_dir: &Path, now: Instant) {
    let (unavailable, busy, timeout, invalid_model_output) = (
        *LAST_UNAVAILABLE
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
        *LAST_BUSY
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
        *LAST_TIMEOUT
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
        *LAST_INVALID_MODEL_OUTPUT
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
    );
    let refresh_failure = background_refresh_failure_at(config_dir);
    if !retry_tick_should_rearm(
        now,
        unavailable,
        busy,
        timeout,
        invalid_model_output,
        refresh_failure,
        false,
    ) {
        return;
    }
    if has_capacity_failure(&read_index(&config_dir.join(INDEX_FILE))) {
        clear_retry_deadlines();
        clear_background_refresh_failure(config_dir);
        return;
    }
    clear_retry_deadlines();
    REFRESH_REQUESTED.store(true, Ordering::Release);
}

fn has_capacity_failure(index: &LoopIndex) -> bool {
    index.last_error.as_deref().is_some_and(|error| {
        error.split_once(':').map_or(error, |(code, _)| code) == "index_capacity_exceeded"
    })
}

fn clear_retry_deadlines() {
    for deadline in [
        &LAST_UNAVAILABLE,
        &LAST_BUSY,
        &LAST_TIMEOUT,
        &LAST_INVALID_MODEL_OUTPUT,
    ] {
        if let Ok(mut last) = deadline.get_or_init(|| Mutex::new(None)).lock() {
            *last = None;
        }
    }
}

fn background_refresh_failure_at(config_dir: &Path) -> Option<Instant> {
    LAST_REFRESH_FAILURE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .filter(|failure| failure.config_dir == config_dir)
        .map(|failure| failure.failed_at)
}

fn record_background_refresh_result(config_dir: &Path, result: &Result<Value, String>) {
    match result {
        Ok(_) => clear_background_refresh_failure(config_dir),
        Err(error) if error_code(error) == Some("index_capacity_exceeded") => {
            // Capacity has its own durable status and must never be replaced by
            // this generic transient error.
            clear_background_refresh_failure(config_dir);
        }
        Err(_) => {
            let index_path = config_dir.join(INDEX_FILE);
            if has_capacity_failure(&read_index(&index_path)) {
                return;
            }
            *LAST_REFRESH_FAILURE
                .get_or_init(|| Mutex::new(None))
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                Some(BackgroundRefreshFailure {
                    config_dir: config_dir.to_path_buf(),
                    failed_at: Instant::now(),
                });
            let _ = write_index_status(
                &index_path,
                &LoopIndexStatus {
                    last_error: REFRESH_FAILURE_MESSAGE.to_owned(),
                },
            );
        }
    }
}

fn clear_background_refresh_failure(config_dir: &Path) {
    let mut failure = LAST_REFRESH_FAILURE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if failure
        .as_ref()
        .is_some_and(|current| current.config_dir == config_dir)
    {
        *failure = None;
    }
    drop(failure);

    let index_path = config_dir.join(INDEX_FILE);
    if read_index_status(&index_path)
        .is_some_and(|status| error_code(&status.last_error) == Some(REFRESH_FAILURE_CODE))
    {
        let _ = clear_index_status(&index_path);
    }
}

fn error_code(error: &str) -> Option<&str> {
    error.split_once(':').map(|(code, _)| code)
}

fn retry_tick_should_rearm(
    now: Instant,
    unavailable: Option<Instant>,
    busy: Option<Instant>,
    timeout: Option<Instant>,
    invalid_model_output: Option<Instant>,
    refresh_failure: Option<Instant>,
    capacity_failure: bool,
) -> bool {
    if capacity_failure {
        return false;
    }
    let retries = [
        (unavailable, std::time::Duration::from_secs(300)),
        (busy, std::time::Duration::from_secs(10)),
        (timeout, std::time::Duration::from_secs(300)),
        (invalid_model_output, std::time::Duration::from_secs(300)),
        (refresh_failure, REFRESH_FAILURE_COOLDOWN),
    ];
    let mut saw_failure = false;
    for (last, cooldown) in retries {
        if let Some(last) = last {
            saw_failure = true;
            if now.saturating_duration_since(last) < cooldown {
                return false;
            }
        }
    }
    saw_failure
}

/// Queues an index refresh and returns its current progress counters.
pub fn request_refresh(config_dir: &Path, force: bool) -> Value {
    start_background_indexer(config_dir.to_path_buf());
    let unavailable_recently = LAST_UNAVAILABLE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|last| *last)
        .is_some_and(|last| retry_cooldown_active(last, std::time::Duration::from_secs(300)));
    let busy_recently = LAST_BUSY
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|last| *last)
        .is_some_and(|last| retry_cooldown_active(last, std::time::Duration::from_secs(10)));
    let timeout_recently = LAST_TIMEOUT
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|last| *last)
        .is_some_and(|last| retry_cooldown_active(last, std::time::Duration::from_secs(300)));
    let invalid_model_output_recently = LAST_INVALID_MODEL_OUTPUT
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|last| *last)
        .is_some_and(|last| retry_cooldown_active(last, std::time::Duration::from_secs(300)));
    let refresh_failure_recently = background_refresh_failure_at(config_dir)
        .is_some_and(|last| retry_cooldown_active(last, REFRESH_FAILURE_COOLDOWN));
    let index = read_index_cached(&config_dir.join(INDEX_FILE));
    let capacity_failure = has_capacity_failure(&index);
    let needs_refresh = force || index_needs_refresh(config_dir, &index);
    let mut queued = false;
    if needs_refresh
        && (force
            || !capacity_failure
                && !INDEXING.load(Ordering::Acquire)
                && !unavailable_recently
                && !busy_recently
                && !timeout_recently
                && !invalid_model_output_recently
                && !refresh_failure_recently)
    {
        if force && let Ok(mut last) = LAST_UNAVAILABLE.get_or_init(|| Mutex::new(None)).lock() {
            *last = None;
        }
        if force && let Ok(mut last) = LAST_BUSY.get_or_init(|| Mutex::new(None)).lock() {
            *last = None;
        }
        if force && let Ok(mut last) = LAST_TIMEOUT.get_or_init(|| Mutex::new(None)).lock() {
            *last = None;
        }
        if force
            && let Ok(mut last) = LAST_INVALID_MODEL_OUTPUT
                .get_or_init(|| Mutex::new(None))
                .lock()
        {
            *last = None;
        }
        if force {
            clear_background_refresh_failure(config_dir);
        }
        REFRESH_REQUESTED.store(true, Ordering::Release);
        queued = true;
    }
    json!({"queued": queued, "indexing": INDEXING.load(Ordering::Acquire) || REFRESH_REQUESTED.load(Ordering::Acquire), "total": index.entries.len(), "embedded": index.entries.iter().filter(|item| item.embedding.is_some()).count(), "last_error": index.last_error})
}

/// Requests fresh analysis of the approved loop library.
pub fn request_reanalysis(config_dir: &Path) -> Value {
    REANALYZE_REQUESTED.store(true, Ordering::Release);
    request_refresh(config_dir, true)
}

/// Queues a forced refresh only after a folder registration changed settings.
pub fn refresh_after_folder_change(config_dir: &Path, changed: bool) {
    if changed {
        let _ = request_refresh(config_dir, true);
    }
}

fn index_needs_refresh(config_dir: &Path, index: &LoopIndex) -> bool {
    if has_capacity_failure(index) {
        return false;
    }
    let Ok(settings) = crate::settings::load_settings(&config_dir.join("settings.json")) else {
        return false;
    };
    let current = list_approved_library(&settings);
    if current.len() != index.entries.len() {
        return true;
    }
    let previous = index
        .entries
        .iter()
        .map(|item| (item.entry.path.as_str(), item))
        .collect::<std::collections::HashMap<_, _>>();
    let active_space = crate::sound_embedding::active_audio_space_for(config_dir).ok();
    current.iter().any(|entry| {
        let Some(old) = previous.get(entry.path.as_str()) else {
            return true;
        };
        let (size, modified_ns) = file_stamp(Path::new(&entry.path));
        needs_embedding_refresh(old, size, modified_ns, active_space.as_ref())
            || needs_musical_refresh(&old.analysis)
            || acoustic::needs_refresh(&old.analysis)
    })
}

/// Refreshes changed files and embeds new audio in bounded batches.
fn refresh_mode(config_dir: &Path, force_analysis: bool) -> Result<Value, String> {
    let _gate = INDEX_GATE
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| "loop index is unavailable".to_owned())?;
    // Multiple GUI/headless processes share one index and model runtime. Serialize
    // the whole refresh so another process can reuse the first one's vectors.
    let root = config_dir.join("sound-library");
    std::fs::create_dir_all(&root)
        .map_err(|_| "loop index directory could not be created".to_owned())?;
    let process_lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(root.join("loop-index.lock"))
        .map_err(|_| "loop index lock is unavailable".to_owned())?;
    process_lock
        .lock()
        .map_err(|_| "loop index lock could not be acquired".to_owned())?;
    let settings = crate::settings::load_settings(&config_dir.join("settings.json"))?;
    if force_analysis {
        refresh_with_analysis_mode(
            config_dir,
            &settings,
            MAX_INDEX_BYTES as usize,
            |entry| crate::sound_embedding::prepare_audio(Path::new(&entry.path)),
            &analyze_file,
            embed_prepared,
            true,
        )
    } else {
        refresh_with_settings(config_dir, &settings)
    }
}

fn refresh_with_settings(config_dir: &Path, settings: &AppSettings) -> Result<Value, String> {
    refresh_with_settings_using_budget(
        config_dir,
        settings,
        MAX_INDEX_BYTES as usize,
        |entry| crate::sound_embedding::prepare_audio(Path::new(&entry.path)),
        embed_prepared,
    )
}

#[cfg(test)]
fn refresh_with_settings_using(
    config_dir: &Path,
    settings: &AppSettings,
    embed_batch: impl FnMut(
        &Path,
        &[(LoopEntry, u64, u128)],
    ) -> (
        Vec<Option<crate::sound_embedding::SoundEmbedding>>,
        Vec<Option<crate::sound_embedding::SoundEmbeddingError>>,
        Option<crate::sound_embedding::SoundEmbeddingError>,
    ),
) -> Result<Value, String> {
    let mut embed_batch = embed_batch;
    refresh_with_settings_using_budget(
        config_dir,
        settings,
        MAX_INDEX_BYTES as usize,
        |_| (),
        |config_dir, chunk, _prepared: Vec<()>| embed_batch(config_dir, chunk),
    )
}

fn refresh_with_settings_using_budget<P: Send>(
    config_dir: &Path,
    settings: &AppSettings,
    max_index_bytes: usize,
    prepare: impl Fn(&LoopEntry) -> P + Sync,
    embed_batch: impl FnMut(
        &Path,
        &[(LoopEntry, u64, u128)],
        Vec<P>,
    ) -> (
        Vec<Option<crate::sound_embedding::SoundEmbedding>>,
        Vec<Option<crate::sound_embedding::SoundEmbeddingError>>,
        Option<crate::sound_embedding::SoundEmbeddingError>,
    ),
) -> Result<Value, String> {
    refresh_with_analysis(
        config_dir,
        settings,
        max_index_bytes,
        prepare,
        &analyze_file,
        embed_batch,
    )
}

fn refresh_with_analysis<P: Send>(
    config_dir: &Path,
    settings: &AppSettings,
    max_index_bytes: usize,
    prepare: impl Fn(&LoopEntry) -> P + Sync,
    analyze: &(impl Fn(&Path) -> Value + Sync),
    embed_batch: impl FnMut(
        &Path,
        &[(LoopEntry, u64, u128)],
        Vec<P>,
    ) -> (
        Vec<Option<crate::sound_embedding::SoundEmbedding>>,
        Vec<Option<crate::sound_embedding::SoundEmbeddingError>>,
        Option<crate::sound_embedding::SoundEmbeddingError>,
    ),
) -> Result<Value, String> {
    refresh_with_analysis_mode(
        config_dir,
        settings,
        max_index_bytes,
        prepare,
        analyze,
        embed_batch,
        false,
    )
}

fn refresh_with_analysis_mode<P: Send>(
    config_dir: &Path,
    settings: &AppSettings,
    max_index_bytes: usize,
    prepare: impl Fn(&LoopEntry) -> P + Sync,
    analyze: &(impl Fn(&Path) -> Value + Sync),
    mut embed_batch: impl FnMut(
        &Path,
        &[(LoopEntry, u64, u128)],
        Vec<P>,
    ) -> (
        Vec<Option<crate::sound_embedding::SoundEmbedding>>,
        Vec<Option<crate::sound_embedding::SoundEmbeddingError>>,
        Option<crate::sound_embedding::SoundEmbeddingError>,
    ),
    force_analysis: bool,
) -> Result<Value, String> {
    crate::sample_musical::set_library_roots(
        settings
            .library
            .loop_folders
            .iter()
            .map(std::path::PathBuf::from),
    );
    let path = config_dir.join(INDEX_FILE);
    let mut index = read_index(&path);
    let previous = index
        .entries
        .drain(..)
        .map(|item| (item.entry.path.clone(), item))
        .collect::<std::collections::HashMap<_, _>>();
    // Apply the configured-folder boundary before reading audio. The shared
    // listing helper also canonicalizes IDs and removes aliases consistently
    // with the UI and headless list operations.
    let entries = list_approved_library(settings);
    let active_space = crate::sound_embedding::active_audio_space_for(config_dir).ok();
    if active_space.is_some()
        || index
            .last_error
            .as_deref()
            .is_some_and(|error| error.starts_with("index_capacity_exceeded: "))
    {
        index.last_error = None;
    }
    let mut kept = Vec::with_capacity(entries.len());
    let mut pending = Vec::new();
    let mut reusable = std::collections::HashMap::new();
    for entry in entries {
        let (size, modified_ns) = file_stamp(Path::new(&entry.path));
        if let Some(old) = previous.get(&entry.path)
            && !needs_embedding_refresh(old, size, modified_ns, active_space.as_ref())
            && !(force_analysis
                && (old.embedding.is_none()
                    || old.embedding.as_ref().is_some_and(|vector| {
                        vector.preprocessing.as_deref()
                            != Some(float_sound_embedding::preprocess::PREPROCESSING_PROFILE)
                    })))
        {
            let mut old = old.clone();
            old.entry = entry;
            // Analyzer revisions do not invalidate expensive model vectors.
            kept.push(old);
        } else {
            if let Some(old) = previous.get(&entry.path) {
                reusable.insert(entry.path.clone(), old);
            }
            pending.push((entry, size, modified_ns));
        }
    }
    let mut embedded = 0usize;
    let analysis_jobs = kept
        .iter()
        .enumerate()
        .filter(|(_, item)| force_analysis || needs_musical_refresh(&item.analysis))
        .map(|(i, item)| (i, item.entry.path.clone(), item.size, item.modified_ns))
        .collect::<Vec<_>>();
    let mut progress = IndexProgress {
        config_dir: config_dir.to_path_buf(),
        library_total: kept.len() + pending.len(),
        processed: 0,
        phase: "analyzing",
        phase_total: analysis_jobs.len(),
        phase_done: 0,
        embedded: kept.iter().filter(|item| item.embedding.is_some()).count(),
        failed: kept
            .iter()
            .filter(|item| item.embedding.is_none() && item.embedding_failure.is_some())
            .count(),
    };
    set_index_progress(progress.clone());
    let mut last_publish: Option<Instant> = None;
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| -> Result<(), String> {
        let (tx, rx) = std::sync::mpsc::sync_channel(prefetch_workers() * 2);
        for _ in 0..prefetch_workers().min(analysis_jobs.len()) {
            let tx = tx.clone();
            let jobs = &analysis_jobs;
            let next = &next;
            scope.spawn(move || {
                while let Some((i, path, size, modified)) =
                    jobs.get(next.fetch_add(1, Ordering::Relaxed))
                {
                    let result = analyze(Path::new(path));
                    if tx.send((*i, *size, *modified, result)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        for (i, size, modified, result) in rx {
            let item = &mut kept[i];
            if file_stamp(Path::new(&item.entry.path)) == (size, modified) {
                item.analysis = result;
            } else {
                item.analysis = Value::Null;
                item.embedding = None;
                item.embedding_failure = None;
            }
            progress.phase_done += 1;
            progress.processed = progress.phase_done;
            set_index_progress(progress.clone());
            if last_publish.is_none_or(|last| last.elapsed() >= PROGRESS_PUBLISH_INTERVAL) {
                publish_progress_with_limit(&path, &mut index, &kept, max_index_bytes)?;
                last_publish = Some(Instant::now());
            }
        }
        Ok(())
    })?;
    progress.phase = "embedding";
    progress.phase_total = pending.len();
    progress.phase_done = 0;
    progress.processed = kept.len();
    set_index_progress(progress.clone());
    // Decoding, analysis, and preprocessing of the next batches run on worker
    // threads while the model embeds the current one, so the GPU does not wait
    // for file reads. The channel holds two prepared batches to bound memory.
    let batch = crate::sound_embedding::MAX_AUDIO_BATCH;
    let pending_ref = &pending;
    let prepare_ref = &prepare;
    let analyze_pending = |entry: &LoopEntry, size, modified_ns| {
        if force_analysis {
            analyze(Path::new(&entry.path))
        } else {
            reusable_analysis(entry, size, modified_ns, &reusable, analyze)
        }
    };
    let analyze_pending_ref = &analyze_pending;
    std::thread::scope(|scope| -> Result<(), String> {
        let (sender, receiver) = std::sync::mpsc::sync_channel(2);
        scope.spawn(move || {
            let workers = prefetch_workers();
            for (chunk_index, chunk) in pending_ref.chunks(batch).enumerate() {
                let prepared = prepare_chunk(chunk, workers, prepare_ref, analyze_pending_ref);
                if sender.send((chunk_index, prepared)).is_err() {
                    break;
                }
            }
        });
        for (chunk_index, prepared) in receiver {
            let chunk = &pending[chunk_index * batch..][..prepared.len()];
            let (analyses, prepared): (Vec<_>, Vec<_>) = prepared.into_iter().unzip();
            // Publish metadata before inference so a large library becomes searchable incrementally.
            for ((entry, size, modified_ns), analysis) in chunk.iter().zip(analyses) {
                kept.push(IndexedLoop {
                    entry: entry.clone(),
                    size: *size,
                    modified_ns: *modified_ns,
                    embedding: None,
                    analysis,
                    embedding_failure: None,
                });
            }
            if last_publish.is_none_or(|last| last.elapsed() >= PROGRESS_PUBLISH_INTERVAL) {
                publish_progress_with_limit(&path, &mut index, &kept, max_index_bytes)?;
                last_publish = Some(Instant::now());
            }
            let (vectors, item_errors, batch_error) = embed_batch(config_dir, chunk, prepared);
            for (((entry, _, _), embedding), item_error) in
                chunk.iter().zip(vectors).zip(item_errors)
            {
                embedded += usize::from(embedding.is_some());
                // This chunk was appended last, so search from the end.
                if let Some(stored) = kept
                    .iter_mut()
                    .rev()
                    .find(|stored| stored.entry.path == entry.path)
                {
                    stored.embedding = embedding;
                    stored.embedding_failure = if stored.embedding.is_some() {
                        None
                    } else {
                        item_error
                            .filter(|error| error.code == "invalid_input")
                            .map(|error| EmbeddingFailureCache {
                                code: error.code,
                                space: active_space.as_ref().map_or_else(String::new, space_key),
                                worker: EMBEDDING_WORKER_VERSION,
                            })
                    };
                }
            }
            // Do not publish a vector for bytes different from the ones that were
            // embedded. A later refresh retries entries with a missing vector.
            for (entry, size, modified_ns) in chunk {
                let (current_size, current_modified_ns) = file_stamp(Path::new(&entry.path));
                if (current_size != *size || current_modified_ns != *modified_ns)
                    && let Some(stored) = kept
                        .iter_mut()
                        .find(|stored| stored.entry.path == entry.path)
                {
                    stored.size = current_size;
                    stored.modified_ns = current_modified_ns;
                    stored.embedding = None;
                    stored.embedding_failure = None;
                    stored.analysis = analyze(Path::new(&entry.path));
                }
            }
            if let Some(error) = batch_error {
                index.last_error = Some(format!("{}: {}", error.code, error.message));
                if is_terminal_worker_error(&error.code) {
                    record_terminal_worker_failure(&error.code, Instant::now());
                    // A missing runtime affects every file; one batch failure is enough.
                    let current_paths = chunk
                        .iter()
                        .map(|item| item.0.path.clone())
                        .collect::<std::collections::HashSet<_>>();
                    let kept_paths = kept
                        .iter()
                        .map(|stored| stored.entry.path.clone())
                        .collect::<std::collections::HashSet<_>>();
                    let remaining = pending
                        .iter()
                        .filter(|item| {
                            !current_paths.contains(&item.0.path)
                                && !kept_paths.contains(&item.0.path)
                        })
                        .cloned()
                        .collect::<Vec<_>>();
                    for (entry, size, modified_ns) in &remaining {
                        kept.push(IndexedLoop {
                            entry: entry.clone(),
                            size: *size,
                            modified_ns: *modified_ns,
                            embedding: None,
                            analysis: analyze_pending(entry, *size, *modified_ns),
                            embedding_failure: None,
                        });
                    }
                    publish_progress_with_limit(&path, &mut index, &kept, max_index_bytes)?;
                    break;
                }
            }
            let finished = &kept[kept.len() - chunk.len()..];
            progress.processed += chunk.len();
            progress.phase_done += chunk.len();
            progress.embedded += finished
                .iter()
                .filter(|item| item.embedding.is_some())
                .count();
            progress.failed += finished
                .iter()
                .filter(|item| item.embedding.is_none() && item.embedding_failure.is_some())
                .count();
            set_index_progress(progress.clone());
            if last_publish.is_none_or(|last| last.elapsed() >= PROGRESS_PUBLISH_INTERVAL) {
                publish_progress_with_limit(&path, &mut index, &kept, max_index_bytes)?;
                last_publish = Some(Instant::now());
            }
        }
        Ok(())
    })?;
    progress.phase = "tagging";
    progress.phase_total = kept.len();
    progress.phase_done = 0;
    progress.processed = 0;
    set_index_progress(progress.clone());
    // Acoustic tagging has its own versions and never invalidates audio vectors.
    // This function runs under the existing background index gate, not the RT path.
    let needs_labels = kept.iter().any(|item| {
        acoustic::derive(
            &item.analysis,
            item.embedding.as_ref(),
            active_space.as_ref(),
            &[],
        )["uncertainty_reason"]
            == "label_vectors_unavailable_or_invalid"
    });
    let labels = if needs_labels {
        active_space
            .as_ref()
            .map(|space| acoustic::label_vectors(config_dir, space))
    } else {
        None
    };
    if let Some(Err(error)) = &labels {
        record_terminal_worker_failure(&error.code, Instant::now());
    }
    for item in &mut kept {
        let mut tag = acoustic::derive(
            &item.analysis,
            item.embedding.as_ref(),
            active_space.as_ref(),
            labels
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .map_or(&[], Vec::as_slice),
        );
        if tag["uncertainty_reason"] == "label_vectors_unavailable_or_invalid"
            && let Some(Err(error)) = &labels
        {
            tag["uncertainty_reason"] = json!(format!("label_vectors_{}", error.code));
        }
        if !item.analysis.is_object() {
            item.analysis = json!({});
        }
        item.analysis["acoustic_candidates"] = tag;
        progress.phase_done += 1;
        progress.processed = progress.phase_done;
        set_index_progress(progress.clone());
    }
    kept.sort_by_key(|item| item.entry.name.to_lowercase());
    index.version = INDEX_VERSION;
    index.entries = kept;
    publish_index_with_limit(&path, &mut index, max_index_bytes)?;
    let final_embedded = index
        .entries
        .iter()
        .filter(|item| item.embedding.is_some())
        .count();
    let final_failed = index
        .entries
        .iter()
        .filter(|item| item.embedding.is_none() && item.embedding_failure.is_some())
        .count();
    // A worker outage leaves loops without vectors; they stay unprocessed.
    set_index_progress(IndexProgress {
        config_dir: config_dir.to_path_buf(),
        library_total: index.entries.len(),
        processed: final_embedded + final_failed,
        embedded: final_embedded,
        failed: final_failed,
        phase: "tagging",
        phase_total: index.entries.len(),
        phase_done: index.entries.len(),
    });
    Ok(
        json!({"total": index.entries.len(), "embedded": embedded, "indexed": index.entries.iter().filter(|item| item.embedding.is_some()).count(), "last_error": index.last_error}),
    )
}

type PreparedLoop = Result<
    float_sound_embedding::preprocess::PreparedAudio,
    crate::sound_embedding::SoundEmbeddingError,
>;

/// Embeds one prepared batch. Unreadable files fail individually; a model that
/// is missing or busy stops the batch with a terminal error.
fn embed_prepared(
    config_dir: &Path,
    chunk: &[(LoopEntry, u64, u128)],
    prepared: Vec<PreparedLoop>,
) -> (
    Vec<Option<crate::sound_embedding::SoundEmbedding>>,
    Vec<Option<crate::sound_embedding::SoundEmbeddingError>>,
    Option<crate::sound_embedding::SoundEmbeddingError>,
) {
    let mut vectors = vec![None; chunk.len()];
    let mut errors = vec![None; chunk.len()];
    let mut ready_positions = Vec::new();
    let mut ready = Vec::new();
    for (position, item) in prepared.into_iter().enumerate() {
        match item {
            Ok(audio) => {
                ready_positions.push(position);
                ready.push(audio);
            }
            Err(error) => errors[position] = Some(error),
        }
    }
    let mut batch_error = errors.iter().flatten().next().cloned();
    if ready.is_empty() {
        return (vectors, errors, batch_error);
    }
    match crate::sound_embedding::embed_prepared_batch(config_dir, &ready) {
        Ok(results) => {
            for (position, result) in ready_positions.into_iter().zip(results) {
                match result {
                    Ok(embedding) => vectors[position] = Some(embedding),
                    Err(error) => {
                        // One file's bad output is retried on the next refresh; it must not
                        // stop the whole refresh the way a missing model does.
                        if !is_terminal_worker_error(&error.code) {
                            batch_error.get_or_insert_with(|| error.clone());
                        }
                        errors[position] = Some(error);
                    }
                }
            }
        }
        Err(error) => batch_error = Some(error),
    }
    (vectors, errors, batch_error)
}

/// Threads that decode and analyze upcoming files. A few cores stay free for the
/// audio engine and UI while a large library is indexed.
fn prefetch_workers() -> usize {
    std::thread::available_parallelism()
        .map_or(2, |cores| cores.get().saturating_sub(4))
        .clamp(2, 6)
}

fn reusable_analysis(
    entry: &LoopEntry,
    size: u64,
    modified_ns: u128,
    reusable: &std::collections::HashMap<String, &IndexedLoop>,
    analyze: &(impl Fn(&Path) -> Value + Sync),
) -> Value {
    let path = Path::new(&entry.path);
    if let Some(old) = reusable.get(&entry.path)
        && (old.size, old.modified_ns) == (size, modified_ns)
        && !needs_musical_refresh(&old.analysis)
        && old.analysis["analysis"].is_object()
        && file_stamp(path) == (size, modified_ns)
    {
        return old.analysis.clone();
    }
    analyze(path)
}

/// Analyzes and prepares one batch in parallel, keeping the input order.
fn prepare_chunk<P: Send>(
    chunk: &[(LoopEntry, u64, u128)],
    workers: usize,
    prepare: &(impl Fn(&LoopEntry) -> P + Sync),
    analyze: &(impl Fn(&LoopEntry, u64, u128) -> Value + Sync),
) -> Vec<(Value, P)> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let slots = chunk
        .iter()
        .map(|_| Mutex::new(None))
        .collect::<Vec<Mutex<Option<(Value, P)>>>>();
    std::thread::scope(|scope| {
        for _ in 0..workers.min(chunk.len()) {
            scope.spawn(|| {
                loop {
                    let position = next.fetch_add(1, Ordering::Relaxed);
                    let Some((entry, size, modified_ns)) = chunk.get(position) else {
                        break;
                    };
                    let result = (analyze(entry, *size, *modified_ns), prepare(entry));
                    *slots[position]
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(result);
                }
            });
        }
    });
    slots
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .expect("every slot is filled by a prefetch worker")
        })
        .collect()
}

fn is_terminal_worker_error(code: &str) -> bool {
    matches!(
        code,
        "not_available"
            | "configuration_invalid"
            | "configuration_unavailable"
            | "busy"
            | "timeout"
            | "invalid_model_output"
    )
}

fn record_terminal_worker_failure(code: &str, now: Instant) -> bool {
    let deadline = match code {
        "not_available" | "configuration_invalid" | "configuration_unavailable" => {
            &LAST_UNAVAILABLE
        }
        "busy" => &LAST_BUSY,
        "timeout" => &LAST_TIMEOUT,
        "invalid_model_output" => &LAST_INVALID_MODEL_OUTPUT,
        _ => return false,
    };
    let mut last = deadline
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *last = Some(now);
    true
}

fn retry_cooldown_active(last_failure: Instant, cooldown: std::time::Duration) -> bool {
    last_failure.elapsed() < cooldown
}

#[cfg(test)]
fn query_embedding_for_search(
    approved: &[&IndexedLoop],
    active_space: Result<
        crate::sound_embedding::SoundEmbeddingSpace,
        crate::sound_embedding::SoundEmbeddingError,
    >,
    embed_text: impl FnOnce() -> Result<
        crate::sound_embedding::SoundEmbedding,
        crate::sound_embedding::SoundEmbeddingError,
    >,
) -> Result<
    Option<crate::sound_embedding::SoundEmbedding>,
    crate::sound_embedding::SoundEmbeddingError,
> {
    let has_any_audio = approved.iter().any(|item| item.embedding.is_some());
    let has_compatible_audio = match &active_space {
        Ok(space) => approved.iter().any(|item| {
            item.embedding
                .as_ref()
                .is_some_and(|embedding| embedding.matches_space(space))
        }),
        Err(_) => false,
    };
    query_embedding_for_search_state(
        has_compatible_audio,
        has_any_audio,
        active_space,
        embed_text,
    )
}

fn query_embedding_for_search_state(
    has_compatible_audio: bool,
    has_any_audio: bool,
    active_space: Result<
        crate::sound_embedding::SoundEmbeddingSpace,
        crate::sound_embedding::SoundEmbeddingError,
    >,
    embed_text: impl FnOnce() -> Result<
        crate::sound_embedding::SoundEmbedding,
        crate::sound_embedding::SoundEmbeddingError,
    >,
) -> Result<
    Option<crate::sound_embedding::SoundEmbedding>,
    crate::sound_embedding::SoundEmbeddingError,
> {
    match active_space {
        Ok(_) if has_compatible_audio => embed_text().map(Some),
        Ok(_) => Ok(None),
        Err(error) if has_any_audio => Err(error),
        Err(_) => Ok(None),
    }
}

fn search_degradation(
    semantic_available: bool,
    indexing: bool,
    query_error: Option<&crate::sound_embedding::SoundEmbeddingError>,
    index_error: Option<&str>,
) -> (Option<String>, Option<String>) {
    if let Some(error) = index_error.filter(|error| error.starts_with("index_capacity_exceeded: "))
    {
        let (code, message) = error.split_once(": ").unwrap_or(("index_error", error));
        return (Some(code.to_owned()), Some(message.to_owned()));
    }
    if semantic_available {
        return (None, None);
    }
    if let Some(error) = query_error {
        return (Some(error.code.clone()), Some(error.message.clone()));
    }
    if let Some(error) = index_error {
        let (code, message) = error.split_once(": ").unwrap_or(("index_error", error));
        return (Some(code.to_owned()), Some(message.to_owned()));
    }
    if indexing {
        return (
            Some("indexing".to_owned()),
            Some("Loop embeddings are still being indexed".to_owned()),
        );
    }
    (
        Some("no_embeddings".to_owned()),
        Some(
            "No compatible audio embeddings are available; showing filename and tag matches"
                .to_owned(),
        ),
    )
}

fn needs_embedding_refresh(
    old: &IndexedLoop,
    size: u64,
    modified_ns: u128,
    active_space: Option<&crate::sound_embedding::SoundEmbeddingSpace>,
) -> bool {
    old.size != size
        || old.modified_ns != modified_ns
        || old.embedding.as_ref().is_some_and(|embedding| {
            active_space.is_some_and(|space| !embedding.matches_space(space))
        })
        || old.embedding.is_none() && {
            !old.embedding_failure.as_ref().is_some_and(|failure| {
                failure.code == "invalid_input"
                    && failure.worker >= EMBEDDING_WORKER_VERSION
                    && active_space.is_none_or(|space| failure.space == space_key(space))
            })
        }
}

fn space_key(space: &crate::sound_embedding::SoundEmbeddingSpace) -> String {
    format!(
        "{}|{}|{}|{}|{}",
        space.model_id, space.revision, space.profile, space.dimensions, space.normalization
    )
}

#[cfg(test)]
fn publish_progress(
    path: &Path,
    index: &mut LoopIndex,
    entries: &[IndexedLoop],
) -> Result<(), String> {
    publish_progress_with_limit(path, index, entries, MAX_INDEX_BYTES as usize)
}

fn publish_progress_with_limit(
    path: &Path,
    index: &mut LoopIndex,
    entries: &[IndexedLoop],
    max_index_bytes: usize,
) -> Result<(), String> {
    index.version = INDEX_VERSION;
    index.entries = entries.to_vec();
    publish_index_with_limit(path, index, max_index_bytes)
}

fn is_approved_loop_path(path: &Path, canonical_roots: &[PathBuf]) -> bool {
    path.canonicalize().is_ok_and(|candidate| {
        canonical_roots
            .iter()
            .any(|root| candidate.starts_with(root))
    })
}

fn approved_loop_entries(entries: Vec<LoopEntry>, canonical_roots: &[PathBuf]) -> Vec<LoopEntry> {
    let mut seen = std::collections::HashSet::new();
    entries
        .into_iter()
        .filter_map(|mut entry| {
            let canonical = Path::new(&entry.path).canonicalize().ok()?;
            if !canonical_roots
                .iter()
                .any(|root| canonical.starts_with(root))
            {
                return None;
            }
            if !seen.insert(canonical.clone()) {
                return None;
            }
            // Persist and hand to the decoder the canonical in-root path, so
            // an approved symlink alias cannot later be retargeted elsewhere.
            let canonical_path = canonical.to_string_lossy().into_owned();
            entry.id = format!(
                "loop:{:016x}",
                canonical_path_hash(canonical_path.as_bytes())
            );
            entry.folder = canonical_roots
                .iter()
                .filter(|root| canonical.starts_with(root))
                .min_by_key(|root| root.components().count())
                .map_or_else(
                    || entry.folder.clone(),
                    |root| root.to_string_lossy().into_owned(),
                );
            entry.path = canonical_path;
            Some(entry)
        })
        .collect()
}

/// Lists unique WAV files whose canonical paths remain inside configured loop roots.
///
/// The returned IDs and paths match semantic search results, so GUI, headless,
/// and Agent callers can pass a listed item directly to inspection or import.
pub fn list_approved_library(settings: &AppSettings) -> Vec<LoopEntry> {
    let canonical_roots = settings
        .library
        .loop_folders
        .iter()
        .filter_map(|root| root.canonicalize().ok())
        .collect::<Vec<_>>();
    approved_loop_entries(
        crate::settings::index_loop_library(settings),
        &canonical_roots,
    )
}

fn canonical_path_hash(bytes: &[u8]) -> u64 {
    let mut value = 0xcbf29ce484222325_u64;
    for byte in bytes {
        value ^= u64::from(*byte);
        value = value.wrapping_mul(0x100000001b3);
    }
    value
}

// About 12.5 KiB per loop (vector JSON plus analysis), so ~40,000 loops.
const MAX_INDEX_BYTES: u64 = 512 * 1024 * 1024;
const MAX_INDEX_STATUS_BYTES: u64 = 4 * 1024;
const INDEX_CAPACITY_ERROR: &str =
    "index_capacity_exceeded: loop library index exceeds 512 MiB; some loops are not indexed";
static INDEX_STATUS_CACHE: OnceLock<Mutex<Option<CachedLoopIndexStatus>>> = OnceLock::new();

struct CachedLoopIndexStatus {
    index_path: PathBuf,
    index_stamp: Option<(u64, Option<u128>)>,
    status_stamp: Option<(u64, Option<u128>)>,
    total: usize,
    embedded: usize,
    failed: usize,
    last_error: Option<String>,
}

/// Counts against all registered loops; the persisted snapshot lags a running refresh.
fn vectorization_progress(config_dir: &Path, summary: &CachedLoopIndexStatus) -> Value {
    let progress = index_progress_for(config_dir).unwrap_or(IndexProgress {
        config_dir: config_dir.to_path_buf(),
        library_total: summary.total,
        processed: summary.embedded + summary.failed,
        embedded: summary.embedded,
        failed: summary.failed,
        phase: "embedding",
        phase_total: summary.total,
        phase_done: summary.embedded + summary.failed,
    });
    json!({
        "phase": progress.phase,
        "phase_total": progress.phase_total,
        "phase_done": progress.phase_done,
        "total": progress.library_total,
        "processed": progress.processed,
        "embedded": progress.embedded,
        "failed": progress.failed,
    })
}

/// Reads cached loop-index counters without requesting work or running text inference.
pub fn get_loop_library_index_status(config_dir: &Path) -> Value {
    let index_path = config_dir.join(INDEX_FILE);
    let status_path = index_status_path(&index_path);
    let index_stamp = metadata_stamp(&index_path);
    let status_stamp = metadata_stamp(&status_path);
    let mut cached = INDEX_STATUS_CACHE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let needs_reload = cached.as_ref().is_none_or(|summary| {
        summary.index_path != index_path
            || summary.index_stamp != index_stamp
            || summary.status_stamp != status_stamp
    });
    if needs_reload {
        let index = read_index(&index_path);
        *cached = Some(CachedLoopIndexStatus {
            index_path,
            index_stamp,
            status_stamp,
            total: index.entries.len(),
            embedded: index
                .entries
                .iter()
                .filter(|item| item.embedding.is_some())
                .count(),
            failed: index
                .entries
                .iter()
                .filter(|item| item.embedding.is_none() && item.embedding_failure.is_some())
                .count(),
            last_error: index.last_error,
        });
    }
    let summary = cached.as_ref().expect("loop index summary is initialized");
    let capacity_failure = summary
        .last_error
        .as_deref()
        .is_some_and(|error| error.starts_with("index_capacity_exceeded: "));
    let background_failure_active = background_refresh_failure_at(config_dir).is_some();
    let last_error = if capacity_failure {
        summary.last_error.as_deref()
    } else if background_failure_active {
        Some(REFRESH_FAILURE_MESSAGE)
    } else {
        summary.last_error.as_deref()
    };
    let (retry_pending, retry_after_seconds) = if capacity_failure {
        (false, None)
    } else {
        retry_status(Instant::now(), Some(config_dir))
    };
    json!({
        "indexing": INDEXING.load(Ordering::Acquire) || REFRESH_REQUESTED.load(Ordering::Acquire),
        "total": summary.total,
        "embedded": summary.embedded,
        "vectorization": vectorization_progress(config_dir, summary),
        "embedding_device": crate::sound_embedding::last_embedding_device(),
        "last_error": last_error,
        "retry_pending": retry_pending,
        "retry_after_seconds": retry_after_seconds,
    })
}

fn metadata_stamp(path: &Path) -> Option<(u64, Option<u128>)> {
    let metadata = std::fs::metadata(path).ok()?;
    let modified_ns = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos());
    Some((metadata.len(), modified_ns))
}

fn retry_status(now: Instant, config_dir: Option<&Path>) -> (bool, Option<u64>) {
    let refresh_failure = LAST_REFRESH_FAILURE
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .filter(|failure| config_dir.is_none_or(|path| failure.config_dir == path))
        .map(|failure| failure.failed_at);
    let deadlines = [
        (
            LAST_UNAVAILABLE
                .get_or_init(|| Mutex::new(None))
                .lock()
                .ok()
                .and_then(|last| *last),
            std::time::Duration::from_secs(300),
        ),
        (
            LAST_BUSY
                .get_or_init(|| Mutex::new(None))
                .lock()
                .ok()
                .and_then(|last| *last),
            std::time::Duration::from_secs(10),
        ),
        (
            LAST_TIMEOUT
                .get_or_init(|| Mutex::new(None))
                .lock()
                .ok()
                .and_then(|last| *last),
            std::time::Duration::from_secs(300),
        ),
        (
            LAST_INVALID_MODEL_OUTPUT
                .get_or_init(|| Mutex::new(None))
                .lock()
                .ok()
                .and_then(|last| *last),
            std::time::Duration::from_secs(300),
        ),
        (refresh_failure, REFRESH_FAILURE_COOLDOWN),
    ];
    let remaining = deadlines
        .into_iter()
        .filter_map(|(last, cooldown)| {
            let elapsed = now.saturating_duration_since(last?);
            (elapsed < cooldown).then_some(cooldown - elapsed)
        })
        .max();
    (
        remaining.is_some(),
        remaining.map(|duration| duration.as_secs().max(1)),
    )
}

#[derive(Serialize, Deserialize)]
struct LoopIndexStatus {
    last_error: String,
}

struct CappedJsonBuffer {
    bytes: Vec<u8>,
    max_bytes: usize,
    exceeded: bool,
}

impl std::io::Write for CappedJsonBuffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let remaining = self.max_bytes.saturating_sub(self.bytes.len());
        if bytes.len() > remaining {
            self.bytes.extend_from_slice(&bytes[..remaining]);
            self.exceeded = true;
            return Err(std::io::Error::other("serialized index exceeds capacity"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn read_index(path: &Path) -> LoopIndex {
    let mut bytes = Vec::new();
    let mut index = if let Ok(file) = std::fs::File::open(path) {
        if file
            .take(MAX_INDEX_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_ok()
            && bytes.len() as u64 <= MAX_INDEX_BYTES
        {
            serde_json::from_slice::<LoopIndex>(&bytes)
                .ok()
                .filter(|index| index.version == INDEX_VERSION)
                .unwrap_or_default()
        } else {
            LoopIndex::default()
        }
    } else {
        LoopIndex::default()
    };
    if let Some(status) = read_index_status(path) {
        index.last_error = Some(status.last_error);
    }
    index
}

#[cfg(test)]
fn write_index(path: &Path, index: &LoopIndex) -> Result<(), String> {
    write_index_with_limit(path, index, MAX_INDEX_BYTES as usize)
}

fn write_index_with_limit(path: &Path, index: &LoopIndex, max_bytes: usize) -> Result<(), String> {
    let mut serialized = CappedJsonBuffer {
        bytes: Vec::new(),
        max_bytes,
        exceeded: false,
    };
    if let Err(error) = serde_json::to_writer(&mut serialized, index) {
        if serialized.exceeded {
            return Err(INDEX_CAPACITY_ERROR.to_owned());
        }
        return Err(format!("loop index could not be encoded: {error}"));
    }
    let parent = path
        .parent()
        .ok_or_else(|| "loop index path is invalid".to_owned())?;
    std::fs::create_dir_all(parent).map_err(|_| "loop index could not be created".to_owned())?;
    let temporary = parent.join("loop-index.pending.json");
    std::fs::write(&temporary, serialized.bytes)
        .map_err(|_| "loop index could not be written".to_owned())?;
    std::fs::rename(temporary, path).map_err(|_| "loop index could not be published".to_owned())?;
    clear_index_status(path)
}

fn write_index_status(path: &Path, status: &LoopIndexStatus) -> Result<(), String> {
    let serialized = serde_json::to_vec(status)
        .map_err(|_| "loop index status could not be encoded".to_owned())?;
    if serialized.len() as u64 > MAX_INDEX_STATUS_BYTES {
        return Err("loop index status exceeds capacity".to_owned());
    }
    let parent = path
        .parent()
        .ok_or_else(|| "loop index path is invalid".to_owned())?;
    std::fs::create_dir_all(parent)
        .map_err(|_| "loop index directory could not be created".to_owned())?;
    let temporary = parent.join("loop-index.status.pending.json");
    std::fs::write(&temporary, serialized)
        .map_err(|_| "loop index status could not be written".to_owned())?;
    std::fs::rename(temporary, index_status_path(path))
        .map_err(|_| "loop index status could not be published".to_owned())
}

fn read_index_status(path: &Path) -> Option<LoopIndexStatus> {
    let mut bytes = Vec::new();
    let file = std::fs::File::open(index_status_path(path)).ok()?;
    file.take(MAX_INDEX_STATUS_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_INDEX_STATUS_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

fn index_status_path(path: &Path) -> PathBuf {
    path.with_file_name("loop-index.status.json")
}

fn clear_index_status(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(index_status_path(path)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err("loop index status could not be cleared".to_owned()),
    }
}

fn publish_index_with_limit(
    path: &Path,
    index: &mut LoopIndex,
    max_index_bytes: usize,
) -> Result<(), String> {
    match write_index_with_limit(path, index, max_index_bytes) {
        Ok(()) => Ok(()),
        Err(error) if error == INDEX_CAPACITY_ERROR => {
            write_index_status(
                path,
                &LoopIndexStatus {
                    last_error: error.clone(),
                },
            )?;
            Err(error)
        }
        Err(error) => Err(error),
    }
}

fn file_stamp(path: &Path) -> (u64, u128) {
    std::fs::metadata(path)
        .map(|metadata| {
            (
                metadata.len(),
                metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |duration| duration.as_nanos()),
            )
        })
        .unwrap_or_default()
}

fn stamp_matches(item: &IndexedLoop) -> bool {
    file_stamp(Path::new(&item.entry.path)) == (item.size, item.modified_ns)
}

fn is_approved_and_current(item: &IndexedLoop, canonical_roots: &[PathBuf]) -> bool {
    is_approved_loop_path(Path::new(&item.entry.path), canonical_roots) && stamp_matches(item)
}

fn needs_musical_refresh(analysis: &Value) -> bool {
    analysis["musical"]["analyzer_version"].as_u64() != Some(u64::from(ANALYZER_VERSION))
}

fn analyze_file(path: &Path) -> Value {
    let unavailable = || {
        let mut musical = MusicalMetadata::unknown("decode_unavailable");
        crate::sample_musical::apply_path_metadata(&mut musical, path);
        json!({"musical": musical})
    };
    let Ok(reader) = hound::WavReader::open(path) else {
        return unavailable();
    };
    let spec = reader.spec();
    const MAX_SECONDS: u64 = 60;
    const MAX_SAMPLES: u64 = 16 * 1024 * 1024;
    let frames = u64::from(reader.duration());
    let duration = frames as f64 / f64::from(spec.sample_rate.max(1));
    let channels = u64::from(spec.channels);
    if spec.channels == 0
        || spec.channels > 64
        || !(8_000..=384_000).contains(&spec.sample_rate)
        || !matches!(
            (spec.sample_format, spec.bits_per_sample),
            (hound::SampleFormat::Float, 32) | (hound::SampleFormat::Int, 8 | 16 | 24 | 32)
        )
    {
        return unavailable();
    }
    let analyzed_frames = frames
        .min(u64::from(spec.sample_rate) * MAX_SECONDS)
        .min(MAX_SAMPLES / channels);
    let sample_count = (analyzed_frames * channels) as usize;
    let samples = if spec.sample_format == hound::SampleFormat::Float {
        reader
            .into_samples::<f32>()
            .take(sample_count)
            .collect::<Result<Vec<_>, _>>()
            .ok()
            .filter(|samples| {
                samples.len() == sample_count && samples.iter().all(|sample| sample.is_finite())
            })
    } else {
        let scale = 2_f32.powi(i32::from(spec.bits_per_sample) - 1);
        reader
            .into_samples::<i32>()
            .take(sample_count)
            .map(|sample| sample.map(|value| value as f32 / scale))
            .collect::<Result<Vec<_>, _>>()
            .ok()
            .filter(|samples| {
                samples.len() == sample_count && samples.iter().all(|sample| sample.is_finite())
            })
    };
    let Some(samples) = samples else {
        return unavailable();
    };
    let mut analysis = float_dsp::analyze_interleaved(
        &samples,
        spec.channels,
        spec.sample_rate,
        float_dsp::AnalysisKind::Full,
    );
    let (silence_intervals, clipping_intervals, diagnostics_truncated) =
        bound_analysis_diagnostics(&mut analysis);
    let (sum, peak) = samples
        .iter()
        .fold((0.0f64, 0.0f64), |(sum, peak), sample| {
            (
                sum + f64::from(*sample).powi(2),
                peak.max(f64::from(sample.abs())),
            )
        });
    let rms = (sum / samples.len().max(1) as f64).sqrt();
    let description = analysis.spectrum.as_ref().map(|spectrum| format!("{:.1}s, {} Hz, {} ch, RMS {:.3}, peak {:.3}, spectral centroid {:.0} Hz, low {:.1} / low-mid {:.1} / mid {:.1} / high-mid {:.1} / high {:.1} dB; {} silence and {} clipping intervals", duration, spec.sample_rate, spec.channels, rms, peak, spectrum.centroid_hz, spectrum.bands.low_db, spectrum.bands.low_mid_db, spectrum.bands.mid_db, spectrum.bands.high_mid_db, spectrum.bands.high_db, silence_intervals, clipping_intervals)).unwrap_or_else(|| "Audio analysis unavailable".to_owned());
    let mut musical = crate::sample_musical::analyze(
        &samples,
        spec.channels,
        spec.sample_rate,
        analyzed_frames < frames,
    );
    crate::sample_musical::apply_path_metadata(&mut musical, path);
    json!({"duration_seconds": duration, "analyzed_seconds": analyzed_frames as f64 / f64::from(spec.sample_rate), "truncated": analyzed_frames < frames, "sample_rate": spec.sample_rate, "channels": spec.channels, "rms": rms, "peak": peak, "description": description, "diagnostics_truncated": diagnostics_truncated, "silence_interval_count": silence_intervals, "clipping_interval_count": clipping_intervals, "analysis": analysis, "musical": musical})
}

fn bound_analysis_diagnostics(analysis: &mut float_dsp::AnalysisSummary) -> (usize, usize, bool) {
    const MAX_DIAGNOSTIC_INTERVALS: usize = 256;
    let Some(diagnostics) = analysis.diagnostics.as_mut() else {
        return (0, 0, false);
    };
    let silence_count = diagnostics.silence.len();
    let clipping_count = diagnostics.clipping.len();
    let truncated =
        silence_count > MAX_DIAGNOSTIC_INTERVALS || clipping_count > MAX_DIAGNOSTIC_INTERVALS;
    diagnostics.silence.truncate(MAX_DIAGNOSTIC_INTERVALS);
    diagnostics.clipping.truncate(MAX_DIAGNOSTIC_INTERVALS);
    (silence_count, clipping_count, truncated)
}

/// Lowest text-to-audio cosine kept for a loop that has no name or tag match.
///
/// EmbeddingGemma 2 compresses query-to-loop cosines into about 0.51-0.74.
/// Measured on 174 loops and 28 labelled queries, 0.56 keeps 99% of relevant
/// loops (worst query 89%) while removing the clearly unrelated tail; 0.58
/// already drops 38% of hi-hat and 19% of ambient-pad matches.
const MIN_SEMANTIC_SIMILARITY: f64 = 0.56;

struct RankedLoop<'a> {
    item: &'a IndexedLoop,
    score: f32,
    semantic_similarity: Option<f32>,
    lexical: f32,
    ordinal: usize,
}

fn valid_ranked_top_k<'a>(
    mut candidates: Vec<RankedLoop<'a>>,
    limit: usize,
    mut is_valid: impl FnMut(&IndexedLoop) -> bool,
) -> Vec<RankedLoop<'a>> {
    candidates.sort_by(ranked_loop_order);
    candidates
        .into_iter()
        .filter(|candidate| is_valid(candidate.item))
        .take(limit)
        .collect()
}

struct RankedAudioLoop<'a> {
    item: &'a IndexedLoop,
    similarity: f32,
}

fn ranked_audio_loop_order(
    left: &RankedAudioLoop<'_>,
    right: &RankedAudioLoop<'_>,
) -> std::cmp::Ordering {
    right
        .similarity
        .total_cmp(&left.similarity)
        .then_with(|| left.item.entry.id.cmp(&right.item.entry.id))
}

fn valid_ranked_audio_top_k<'a>(
    mut candidates: Vec<RankedAudioLoop<'a>>,
    limit: usize,
    mut is_valid: impl FnMut(&IndexedLoop) -> bool,
) -> Vec<RankedAudioLoop<'a>> {
    candidates.sort_by(ranked_audio_loop_order);
    candidates
        .into_iter()
        .filter(|candidate| is_valid(candidate.item))
        .take(limit)
        .collect()
}

fn ranked_loop_order(left: &RankedLoop<'_>, right: &RankedLoop<'_>) -> std::cmp::Ordering {
    right
        .score
        .partial_cmp(&left.score)
        .unwrap_or(std::cmp::Ordering::Equal)
        .then_with(|| left.ordinal.cmp(&right.ordinal))
}

#[cfg(test)]
fn is_relevant_result(item: &Value) -> bool {
    item["lexical"]
        .as_f64()
        .is_some_and(|lexical| lexical > 0.0)
        || item["similarity"]
            .as_f64()
            .is_some_and(|similarity| similarity >= MIN_SEMANTIC_SIMILARITY)
}

type IndexStamp = Option<(u64, Option<u128>)>;
type ParsedIndexCache = Option<(PathBuf, (IndexStamp, IndexStamp), std::sync::Arc<LoopIndex>)>;
static PARSED_INDEX_CACHE: Mutex<ParsedIndexCache> = Mutex::new(None);
type SearchTextCache = Option<(std::sync::Arc<LoopIndex>, std::sync::Arc<Vec<String>>)>;
static SEARCH_TEXT_CACHE: Mutex<SearchTextCache> = Mutex::new(None);

/// Parses the index only when its file or status sidecar changed; a large
/// library index takes far longer to parse than to rank.
fn read_index_cached(path: &Path) -> std::sync::Arc<LoopIndex> {
    let key = (
        metadata_stamp(path),
        metadata_stamp(&index_status_path(path)),
    );
    let mut cache = PARSED_INDEX_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((cached_path, cached_key, index)) = cache.as_ref()
        && cached_path == path
        && *cached_key == key
        && key.0.is_some()
    {
        return index.clone();
    }
    let index = std::sync::Arc::new(read_index(path));
    *cache = Some((path.to_path_buf(), key, index.clone()));
    index
}

/// Caches normalized lexical text for the exact immutable index snapshot.
/// Keying by the snapshot prevents concurrent refreshes from pairing old entries
/// with a newly observed filesystem stamp.
fn search_texts_cached(index: &std::sync::Arc<LoopIndex>) -> std::sync::Arc<Vec<String>> {
    let mut cache = SEARCH_TEXT_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((cached_index, texts)) = cache.as_ref()
        && std::sync::Arc::ptr_eq(cached_index, index)
    {
        return texts.clone();
    }
    let texts = std::sync::Arc::new(
        index
            .entries
            .iter()
            .map(|item| {
                format!(
                    "{} {} {}",
                    item.entry.name,
                    item.entry.path,
                    item.entry.tags.join(" ")
                )
                .to_lowercase()
            })
            .collect::<Vec<_>>(),
    );
    *cache = Some((index.clone(), texts.clone()));
    texts
}

fn public_analysis(config_dir: &Path, item: &IndexedLoop) -> Value {
    let mut analysis = item.analysis.as_object().cloned().unwrap_or_default();
    let space = crate::sound_embedding::active_audio_space_for(config_dir).ok();
    analysis.insert(
        "acoustic_candidates".into(),
        acoustic::visible(&item.analysis, item.embedding.as_ref(), space.as_ref()),
    );
    Value::Object(analysis)
}

/// Searches indexed loops by semantic similarity and filename metadata.
pub(crate) fn search(config_dir: &Path, query: &str, limit: usize) -> Result<Value, String> {
    search_filtered(config_dir, query, limit, &SampleFilters::default())
}

/// Structured constraints apply to candidates before the top-k selection.
/// Empty text browses indexed metadata without invoking the embedding model.
pub fn search_filtered(
    config_dir: &Path,
    query: &str,
    limit: usize,
    filters: &SampleFilters,
) -> Result<Value, String> {
    filters.validate()?;
    if query.chars().count() > 4096 {
        return Err("query must contain at most 4096 characters".to_owned());
    }
    // Refresh only when the persisted snapshot is stale. The query is embedded
    // even while the indexer runs: the worker serves queued text queries
    // between audio batches, so search uses every vector embedded so far.
    let _refresh = request_refresh(config_dir, false);
    let settings = crate::settings::load_settings(&config_dir.join("settings.json"))?;
    let index_path = config_dir.join(INDEX_FILE);
    let index = read_index_cached(&index_path);
    let search_texts = search_texts_cached(&index);
    let approved_roots = settings
        .library
        .loop_folders
        .iter()
        .filter_map(|root| root.canonicalize().ok())
        .collect::<Vec<_>>();
    let active_space = crate::sound_embedding::active_audio_space_for(config_dir);
    // Keep availability checks short-circuiting. Full file validation happens
    // only for ranked candidates, after text normalization has been cached.
    let has_compatible_audio = active_space.as_ref().is_ok_and(|space| {
        index.entries.iter().any(|item| {
            item.embedding
                .as_ref()
                .is_some_and(|embedding| embedding.matches_space(space))
                && is_approved_and_current(item, &approved_roots)
        })
    });
    let has_any_approved_audio = active_space.is_err()
        && index
            .entries
            .iter()
            .any(|item| item.embedding.is_some() && is_approved_and_current(item, &approved_roots));
    let filter_space = active_space.as_ref().ok().cloned();
    let query_embedding_result = if query.trim().is_empty() {
        Ok(None)
    } else {
        query_embedding_for_search_state(
            has_compatible_audio,
            has_any_approved_audio,
            active_space,
            || crate::sound_embedding::embed_text_for(config_dir, query),
        )
    };
    let (query_embedding, query_embedding_error) = match query_embedding_result {
        Ok(embedding) => (embedding, None),
        Err(error) => (None, Some(error)),
    };
    let query_space = query_embedding
        .as_ref()
        .map(crate::sound_embedding::SoundEmbeddingSpace::from);
    if let Some(error) = query_embedding_error.as_ref() {
        record_terminal_worker_failure(&error.code, Instant::now());
    }
    let embedded_count = index
        .entries
        .iter()
        .filter(|item| item.embedding.is_some())
        .count();
    let cached_total = index.entries.len();
    let terms = query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let ranked = index
        .entries
        .iter()
        .enumerate()
        .filter_map(|(ordinal, item)| {
            let metadata =
                serde_json::from_value::<MusicalMetadata>(item.analysis["musical"].clone()).ok();
            let tag = acoustic::visible(
                &item.analysis,
                item.embedding.as_ref(),
                filter_space.as_ref(),
            );
            if !filters.matches(metadata.as_ref())
                || !acoustic::matches(&tag, filters.genre.as_deref(), filters.mood.as_deref())
            {
                return None;
            }
            let text = &search_texts[ordinal];
            let lexical = terms
                .iter()
                .filter(|term| text.contains(term.as_str()))
                .count() as f32
                / terms.len().max(1) as f32;
            let semantic = query_embedding.as_ref().and_then(|query| {
                item.embedding
                    .as_ref()
                    .filter(|candidate| {
                        query_space
                            .as_ref()
                            .is_some_and(|space| candidate.matches_space(space))
                    })
                    .map(|candidate| {
                        query
                            .vector
                            .iter()
                            .zip(&candidate.vector)
                            .map(|(a, b)| a * b)
                            .sum::<f32>()
                    })
            });
            let score = semantic.map_or(lexical, |score| score * 0.85 + lexical * 0.15);
            let relevant = terms.is_empty()
                || lexical > 0.0
                || semantic
                    .is_some_and(|similarity| f64::from(similarity) >= MIN_SEMANTIC_SIMILARITY);
            relevant.then_some(RankedLoop {
                item,
                score,
                semantic_similarity: semantic,
                lexical,
                ordinal,
            })
        })
        .collect::<Vec<_>>();
    let ranked = valid_ranked_top_k(ranked, limit.clamp(1, 100), |item| {
        is_approved_and_current(item, &approved_roots)
    })
    .into_iter()
    .map(|candidate| {
        let item = candidate.item;
        json!({
            "id": item.entry.id,
            "name": item.entry.name,
            "path": item.entry.path,
            "folder": item.entry.folder,
            "tags": item.entry.tags, "filename_metadata": {"source":"filename", "tags": item.entry.tags},
            "score": candidate.score,
            "semantic": candidate.semantic_similarity.is_some(),
            "similarity": candidate.semantic_similarity,
            "lexical": candidate.lexical,
            "analysis": public_analysis(config_dir, item),
        })
    })
    .collect::<Vec<_>>();
    let semantic_available = query_embedding.is_some();
    // Query embedding can take several seconds. Read the atomic state at the
    // end so callers can continue polling only while indexing is still active.
    let live_status = get_loop_library_index_status(config_dir);
    let indexing = live_status["indexing"].as_bool().unwrap_or(false);
    let (degrade_code, degrade_reason) = search_degradation(
        semantic_available,
        indexing,
        query_embedding_error.as_ref(),
        live_status["last_error"].as_str(),
    );
    Ok(
        json!({"query": query, "semantic_available": semantic_available, "degraded": !semantic_available, "degrade_code": degrade_code, "degrade_reason": degrade_reason, "results": ranked, "index": {"total": cached_total, "embedded": embedded_count, "count_scope":"cached_entries", "indexing": indexing, "last_error": live_status["last_error"], "retry_pending": live_status["retry_pending"], "retry_after_seconds": live_status["retry_after_seconds"]}}),
    )
}

/// Searches approved loop items against an audio vector from the active shared
/// EmbeddingGemma space. This supports sound-to-sound search without exposing
/// the index or allowing callers to bypass the approved-folder fence.
pub(crate) fn search_by_embedding(
    config_dir: &Path,
    query: &crate::sound_embedding::SoundEmbedding,
    limit: usize,
) -> Result<Value, String> {
    let active =
        crate::sound_embedding::active_audio_space_for(config_dir).map_err(|error| error.code)?;
    if !query.matches_space(&active) {
        return Err("embedding_space_mismatch".to_owned());
    }
    let _ = request_refresh(config_dir, false);
    let settings = crate::settings::load_settings(&config_dir.join("settings.json"))?;
    let index = read_index_cached(&config_dir.join(INDEX_FILE));
    let roots = settings
        .library
        .loop_folders
        .iter()
        .filter_map(|root| root.canonicalize().ok())
        .collect::<Vec<_>>();
    let candidates = index
        .entries
        .iter()
        .filter_map(|item| {
            let vector = item
                .embedding
                .as_ref()
                .filter(|embedding| embedding.matches_space(&active))?;
            let similarity = query
                .vector
                .iter()
                .zip(&vector.vector)
                .map(|(a, b)| a * b)
                .sum::<f32>();
            (f64::from(similarity) >= MIN_SEMANTIC_SIMILARITY)
                .then_some(RankedAudioLoop { item, similarity })
        })
        .collect::<Vec<_>>();
    let results = valid_ranked_audio_top_k(candidates, limit.clamp(1, 100), |item| {
        is_approved_and_current(item, &roots)
    })
    .into_iter()
    .map(|candidate| {
        let item = candidate.item;
        json!({
            "kind":"loop",
            "stable_id":item.entry.id,
            "name":item.entry.name,
            "tags":item.entry.tags,
            "similarity":candidate.similarity,
            "analysis":public_analysis(config_dir, item),
        })
    })
    .collect::<Vec<_>>();
    Ok(json!({
        "semantic_available":true,
        "degraded":false,
        "results":results,
        "model_id":query.model_id,
        "model_revision":query.revision,
        "normalization":query.normalization,
    }))
}

/// Returns a loop's analysis and source details without exposing its vector.
pub fn inspect(config_dir: &Path, id: &str) -> Result<Value, String> {
    let index = read_index(&config_dir.join(INDEX_FILE));
    let item = index
        .entries
        .into_iter()
        .find(|item| item.entry.id == id)
        .ok_or_else(|| "loop was not found in the approved library".to_owned())?;
    let settings = crate::settings::load_settings(&config_dir.join("settings.json"))?;
    let approved_roots = settings
        .library
        .loop_folders
        .iter()
        .filter_map(|root| root.canonicalize().ok())
        .collect::<Vec<_>>();
    let allowed = is_approved_loop_path(Path::new(&item.entry.path), &approved_roots);
    if !allowed {
        return Err("loop was not found in the approved library".to_owned());
    }
    if !stamp_matches(&item) {
        let _ = request_refresh(config_dir, false);
        return Err("loop metadata is being refreshed; retry inspection shortly".to_owned());
    }
    Ok(
        json!({"id": item.entry.id, "name": item.entry.name, "path": item.entry.path, "folder": item.entry.folder, "tags": item.entry.tags, "filename_metadata": {"source":"filename", "tags": item.entry.tags}, "analysis": public_analysis(config_dir, &item), "embedding_indexed": item.embedding.is_some()}),
    )
}

/// Resolves a stable loop ID for import after rechecking the approved-root and
/// file-version fences used by search and inspection.
pub(crate) fn approved_path_for_id(config_dir: &Path, id: &str) -> Result<PathBuf, String> {
    let index = read_index(&config_dir.join(INDEX_FILE));
    let item = index
        .entries
        .into_iter()
        .find(|item| item.entry.id == id)
        .ok_or_else(|| "loop was not found in the approved library".to_owned())?;
    let settings = crate::settings::load_settings(&config_dir.join("settings.json"))?;
    let approved_roots = settings
        .library
        .loop_folders
        .iter()
        .filter_map(|root| root.canonicalize().ok())
        .collect::<Vec<_>>();
    if !is_approved_and_current(&item, &approved_roots) {
        let _ = request_refresh(config_dir, false);
        return Err("loop metadata is stale or outside the approved library".to_owned());
    }
    let path = Path::new(&item.entry.path)
        .canonicalize()
        .map_err(|_| "loop source is unavailable".to_owned())?;
    if !path.is_file() || !approved_roots.iter().any(|root| path.starts_with(root)) {
        return Err("loop source is unavailable".to_owned());
    }
    Ok(path)
}

/// Reuses an approved loop vector when it belongs to the active shared model space.
pub(crate) fn embedding_for_id(
    config_dir: &Path,
    id: &str,
) -> Option<crate::sound_embedding::SoundEmbedding> {
    let active = crate::sound_embedding::active_audio_space_for(config_dir).ok()?;
    let settings = crate::settings::load_settings(&config_dir.join("settings.json")).ok()?;
    let roots = settings
        .library
        .loop_folders
        .iter()
        .filter_map(|root| root.canonicalize().ok())
        .collect::<Vec<_>>();
    read_index_cached(&config_dir.join(INDEX_FILE))
        .entries
        .iter()
        .find(|item| item.entry.id == id && is_approved_and_current(item, &roots))?
        .embedding
        .clone()
        .filter(|embedding| embedding.matches_space(&active))
}

#[cfg(test)]
mod tests {
    use super::*;

    static SEARCH_TEST_GUARD: Mutex<()> = Mutex::new(());

    #[test]
    fn musical_decode_retains_duration_guard_and_marks_broken_wav_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("long.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 8000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for _ in 0..8000 * 61 {
            writer.write_sample(0i16).unwrap();
        }
        writer.finalize().unwrap();
        let a = analyze_file(&path);
        assert_eq!(a["analyzed_seconds"], 60.0);
        assert_eq!(a["duration_seconds"], 61.0);
        assert_eq!(a["musical"]["truncated"], true);
        assert_eq!(a["musical"]["analyzed_seconds"], 60.0);
        assert_eq!(a["musical"]["key_candidates"], json!([]));
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.truncate(100);
        std::fs::write(&path, bytes).unwrap();
        let broken = analyze_file(&path);
        assert_eq!(broken["musical"]["sample_kind"]["value"], "unknown");
        assert!(!needs_musical_refresh(&broken));
    }

    fn write_rhythm_wav(path: &Path, beats: usize) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 11025,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        for frame in 0usize..11025 * 8 {
            let phase = (frame + 11025 - 1102) % 5513;
            let beat = frame.saturating_sub(1102) / 5513;
            let sample = if frame >= 1102 && beat < beats && phase < 220 {
                (phase as f32 * 1.618).sin() * (-(phase as f32) / 35.0).exp()
            } else {
                0.0
            };
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
    }

    fn reuse_fixture(count: usize) -> (tempfile::TempDir, AppSettings, Vec<Value>) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("loops");
        std::fs::create_dir(&root).unwrap();
        let first = root.join("loop-000.wav");
        write_rhythm_wav(&first, 1);
        for i in 1..count {
            std::fs::copy(&first, root.join(format!("loop-{i:03}.wav"))).unwrap();
        }
        let mut settings = AppSettings::default();
        settings.library.loop_folders.push(root);
        let entries = list_approved_library(&settings)
            .into_iter()
            .map(|entry| {
                let (size, modified_ns) = file_stamp(Path::new(&entry.path));
                let analysis = analyze_file(Path::new(&entry.path));
                IndexedLoop {
                    entry,
                    size,
                    modified_ns,
                    embedding: None,
                    analysis,
                    embedding_failure: None,
                }
            })
            .collect::<Vec<_>>();
        let analyses = entries.iter().map(|e| e.analysis.clone()).collect();
        write_index(
            &dir.path().join(INDEX_FILE),
            &LoopIndex {
                version: INDEX_VERSION,
                entries,
                last_error: None,
            },
        )
        .unwrap();
        (dir, settings, analyses)
    }

    #[test]
    fn forced_analysis_reuses_valid_vector() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let (dir, settings, _) = reuse_fixture(1);
        let path = dir.path().join(INDEX_FILE);
        let mut index = read_index(&path);
        let space = crate::sound_embedding::active_audio_space_for(dir.path()).unwrap();
        let mut vector = test_embedding();
        vector.model_id = space.model_id.clone();
        vector.revision = space.revision.clone();
        vector.space_profile = space.profile.clone();
        vector.preprocessing =
            Some(float_sound_embedding::preprocess::PREPROCESSING_PROFILE.into());
        index.entries[0].embedding = Some(vector);
        write_index(&path, &index).unwrap();
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let _admission = AdmissionGuard::new();
        let old_refresh = REFRESH_REQUESTED.swap(false, Ordering::AcqRel);
        let old_reanalysis = REANALYZE_REQUESTED.swap(false, Ordering::AcqRel);
        let queued = request_reanalysis(dir.path());
        assert_eq!(queued["queued"], true);
        assert!(REFRESH_REQUESTED.swap(false, Ordering::AcqRel));
        let force_analysis = REANALYZE_REQUESTED.swap(false, Ordering::AcqRel);
        assert!(force_analysis);
        REFRESH_REQUESTED.store(old_refresh, Ordering::Release);
        REANALYZE_REQUESTED.store(old_reanalysis, Ordering::Release);
        refresh_with_analysis_mode(
            dir.path(),
            &settings,
            MAX_INDEX_BYTES as usize,
            |_| (),
            &|p| {
                calls.fetch_add(1, Ordering::SeqCst);
                let mut result = analyze_file(p);
                result["forced_marker"] = json!(true);
                result
            },
            |_, _, _| panic!("valid vector must not be re-embedded"),
            force_analysis,
        )
        .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let result = read_index(&path);
        assert_eq!(result.entries[0].analysis["forced_marker"], true);
        assert!(result.entries[0].embedding.is_some());
    }

    #[test]
    fn cached_invalid_input_does_not_queue_another_refresh() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _admission = AdmissionGuard::new();
        let old_request = REFRESH_REQUESTED.swap(false, Ordering::AcqRel);
        let (dir, settings, _) = reuse_fixture(1);
        std::fs::write(
            dir.path().join("settings.json"),
            serde_json::to_vec(&settings).unwrap(),
        )
        .unwrap();
        let path = dir.path().join(INDEX_FILE);
        let mut index = read_index(&path);
        let active = crate::sound_embedding::active_audio_space_for(dir.path()).ok();
        index.entries[0].embedding_failure = Some(EmbeddingFailureCache {
            code: "invalid_input".into(),
            space: active.as_ref().map_or_else(String::new, space_key),
            worker: EMBEDDING_WORKER_VERSION,
        });
        write_index(&path, &index).unwrap();
        refresh_with_settings_using(dir.path(), &settings, |_, _| {
            panic!("cached rejection must not retry")
        })
        .unwrap();
        let index = read_index(&path);
        assert!(!index_needs_refresh(dir.path(), &index));
        let status = request_refresh(dir.path(), false);
        assert_eq!(status["queued"], false);
        assert_eq!(status["indexing"], false);
        REFRESH_REQUESTED.store(old_request, Ordering::Release);
    }

    #[test]
    fn stale_kept_analysis_publishes_progress_before_work() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let (dir, settings, _) = reuse_fixture(2);
        let path = dir.path().join(INDEX_FILE);
        let mut index = read_index(&path);
        let active = crate::sound_embedding::active_audio_space_for(dir.path()).ok();
        for item in &mut index.entries {
            item.embedding_failure = Some(EmbeddingFailureCache {
                code: "invalid_input".into(),
                space: active.as_ref().map_or_else(String::new, space_key),
                worker: EMBEDDING_WORKER_VERSION,
            });
            item.analysis["musical"]["analyzer_version"] = json!(0);
        }
        write_index(&path, &index).unwrap();
        *INDEX_PROGRESS.lock().unwrap() = None;
        refresh_with_analysis(
            dir.path(),
            &settings,
            MAX_INDEX_BYTES as usize,
            |_| (),
            &|path| {
                let progress =
                    index_progress_for(dir.path()).expect("progress must precede analysis");
                assert_eq!(progress.phase, "analyzing");
                analyze_file(path)
            },
            |_, _, _| panic!("cached rejection must not be embedded"),
        )
        .unwrap();
    }

    #[test]
    fn metadata_reuse_a1_single_retry() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _restore = RestoreRetryDeadlines::clear();
        let (dir, settings, analyses) = reuse_fixture(1);
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let prepares = std::sync::atomic::AtomicUsize::new(0);
        let mut embeds = 0;
        let space = crate::sound_embedding::active_audio_space_for(dir.path()).unwrap();
        let mut vector = test_embedding();
        vector.model_id = space.model_id.clone();
        vector.revision = space.revision.clone();
        vector.space_profile = space.profile.clone();
        vector.preprocessing =
            Some(float_sound_embedding::preprocess::PREPROCESSING_PROFILE.into());
        let analyze = |path: &Path| {
            calls.fetch_add(1, Ordering::SeqCst);
            analyze_file(path)
        };
        for _ in 0..2 {
            refresh_with_analysis(
                dir.path(),
                &settings,
                MAX_INDEX_BYTES as usize,
                |_| {
                    prepares.fetch_add(1, Ordering::SeqCst);
                },
                &analyze,
                |_, chunk, _| {
                    embeds += chunk.len();
                    (
                        vec![Some(vector.clone()); chunk.len()],
                        vec![None; chunk.len()],
                        None,
                    )
                },
            )
            .unwrap();
        }
        let stored = read_index(&dir.path().join(INDEX_FILE));
        let mut actual = stored.entries[0].analysis.clone();
        actual
            .as_object_mut()
            .unwrap()
            .remove("acoustic_candidates");
        assert_eq!(actual, analyses[0]);
        assert_eq!(prepares.load(Ordering::SeqCst), 1);
        assert_eq!(embeds, 1);
        assert_eq!(calls.load(Ordering::SeqCst), 0, "A1 unnecessary analysis");
    }

    #[test]
    fn metadata_reuse_a2_terminal_remainder_and_retry() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _restore = RestoreRetryDeadlines::clear();
        let count = crate::sound_embedding::MAX_AUDIO_BATCH + 1;
        let (dir, settings, analyses) = reuse_fixture(count);
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let analyze = |path: &Path| {
            calls.fetch_add(1, Ordering::SeqCst);
            analyze_file(path)
        };
        let mut embeds = 0;
        let result = refresh_with_analysis(
            dir.path(),
            &settings,
            MAX_INDEX_BYTES as usize,
            |_| (),
            &analyze,
            |_, chunk, _| {
                embeds += 1;
                (
                    vec![None; chunk.len()],
                    vec![None; chunk.len()],
                    Some(crate::sound_embedding::SoundEmbeddingError {
                        code: "timeout".into(),
                        message: "timeout".into(),
                    }),
                )
            },
        )
        .unwrap();
        assert_eq!(embeds, 1);
        assert_eq!(result["total"], count);
        assert!(
            result["last_error"]
                .as_str()
                .unwrap()
                .starts_with("timeout:")
        );
        let stored = read_index(&dir.path().join(INDEX_FILE));
        assert_eq!(stored.entries.len(), count);
        let mut last = stored.entries.last().unwrap().analysis.clone();
        last.as_object_mut().unwrap().remove("acoustic_candidates");
        assert_eq!(last, *analyses.last().unwrap());
        let status = get_loop_library_index_status(dir.path());
        assert_eq!(status["retry_pending"], true);
        assert_eq!(status["vectorization"]["processed"], 0);
        assert_eq!(calls.load(Ordering::SeqCst), 0, "A2 timeout analysis");
        let space = crate::sound_embedding::active_audio_space_for(dir.path()).unwrap();
        let mut vector = test_embedding();
        vector.model_id = space.model_id.clone();
        vector.revision = space.revision.clone();
        vector.space_profile = space.profile.clone();
        vector.preprocessing =
            Some(float_sound_embedding::preprocess::PREPROCESSING_PROFILE.into());
        let retry = refresh_with_analysis(
            dir.path(),
            &settings,
            MAX_INDEX_BYTES as usize,
            |_| (),
            &analyze,
            |_, chunk, _| {
                (
                    vec![Some(vector.clone()); chunk.len()],
                    vec![None; chunk.len()],
                    None,
                )
            },
        )
        .unwrap();
        assert_eq!(retry["embedded"], count);
        assert_eq!(retry["indexed"], count);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "A2 unnecessary analysis including terminal remainder and retry"
        );
    }

    #[test]
    fn metadata_reuse_a3_terminal_codes() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _restore = RestoreRetryDeadlines::clear();
        for code in ["not_available", "invalid_model_output"] {
            clear_retry_deadlines();
            let count = crate::sound_embedding::MAX_AUDIO_BATCH + 1;
            let (dir, settings, analyses) = reuse_fixture(count);
            let calls = std::sync::atomic::AtomicUsize::new(0);
            let mut embeds = 0;
            let result = refresh_with_analysis(
                dir.path(),
                &settings,
                MAX_INDEX_BYTES as usize,
                |_| (),
                &|path| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    analyze_file(path)
                },
                |_, chunk, _| {
                    embeds += 1;
                    (
                        vec![None; chunk.len()],
                        vec![None; chunk.len()],
                        Some(crate::sound_embedding::SoundEmbeddingError {
                            code: code.into(),
                            message: "injected".into(),
                        }),
                    )
                },
            )
            .unwrap();
            assert_eq!(embeds, 1);
            assert!(result["last_error"].as_str().unwrap().starts_with(code));
            let status = get_loop_library_index_status(dir.path());
            assert_eq!(status["retry_pending"], true);
            assert_eq!(status["vectorization"]["processed"], 0);
            let stored = read_index(&dir.path().join(INDEX_FILE));
            assert_eq!(stored.entries.len(), count);
            let mut last = stored.entries.last().unwrap().analysis.clone();
            last.as_object_mut().unwrap().remove("acoustic_candidates");
            assert_eq!(last, *analyses.last().unwrap());
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            let deadline = if code == "not_available" {
                &LAST_UNAVAILABLE
            } else {
                &LAST_INVALID_MODEL_OUTPUT
            };
            assert!(
                deadline
                    .get_or_init(|| Mutex::new(None))
                    .lock()
                    .unwrap()
                    .is_some()
            );
        }
    }

    #[test]
    fn metadata_reuse_a4_invalid_and_low_confidence() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _restore = RestoreRetryDeadlines::clear();
        for case in [
            "size",
            "mtime",
            "old_revision",
            "missing_revision",
            "null",
            "decode_unavailable",
            "low_confidence",
            "silence",
        ] {
            let (dir, settings, _) = reuse_fixture(1);
            let path = dir.path().join(INDEX_FILE);
            let mut index = read_index(&path);
            let item = &mut index.entries[0];
            match case {
                "size" => item.size += 1,
                "mtime" => item.modified_ns += 1,
                "old_revision" => item.analysis["musical"]["analyzer_version"] = json!(0),
                "missing_revision" => {
                    item.analysis["musical"]
                        .as_object_mut()
                        .unwrap()
                        .remove("analyzer_version");
                }
                "null" => item.analysis = Value::Null,
                "decode_unavailable" => {
                    item.analysis =
                        json!({"musical": MusicalMetadata::unknown("decode_unavailable")})
                }
                "low_confidence" => {
                    item.analysis["musical"] =
                        json!(MusicalMetadata::unknown("insufficient_evidence"));
                }
                "silence" => {
                    let audio = Path::new(&item.entry.path);
                    let spec = hound::WavSpec {
                        channels: 1,
                        sample_rate: 11025,
                        bits_per_sample: 16,
                        sample_format: hound::SampleFormat::Int,
                    };
                    let mut writer = hound::WavWriter::create(audio, spec).unwrap();
                    for _ in 0..11025 {
                        writer.write_sample(0i16).unwrap();
                    }
                    writer.finalize().unwrap();
                    (item.size, item.modified_ns) = file_stamp(audio);
                    item.analysis = analyze_file(audio);
                    assert_eq!(item.analysis["musical"]["sample_kind"]["basis"], "filename");
                    assert!(item.analysis["analysis"].is_object());
                }
                _ => unreachable!(),
            }
            write_index(&path, &index).unwrap();
            let calls = std::sync::atomic::AtomicUsize::new(0);
            refresh_with_analysis(
                dir.path(),
                &settings,
                MAX_INDEX_BYTES as usize,
                |_| (),
                &|path| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    analyze_file(path)
                },
                |_, chunk, _| (vec![None; chunk.len()], vec![None; chunk.len()], None),
            )
            .unwrap();
            assert_eq!(
                calls.load(Ordering::SeqCst),
                usize::from(!matches!(case, "low_confidence" | "silence")),
                "{case}"
            );
        }
    }

    #[test]
    fn metadata_reuse_a5_space_and_analyzer() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _restore = RestoreRetryDeadlines::clear();
        for old_analyzer in [true, false] {
            let (dir, settings, _) = reuse_fixture(1);
            let path = dir.path().join(INDEX_FILE);
            let space = crate::sound_embedding::active_audio_space_for(dir.path()).unwrap();
            let mut vector = test_embedding();
            vector.model_id = space.model_id.clone();
            vector.revision = space.revision.clone();
            vector.space_profile = space.profile.clone();
            vector.preprocessing =
                Some(float_sound_embedding::preprocess::PREPROCESSING_PROFILE.into());
            let mut index = read_index(&path);
            if old_analyzer {
                index.entries[0].analysis["musical"]["analyzer_version"] = json!(0);
            } else {
                vector.revision = "old-model".into();
            }
            index.entries[0].embedding = Some(vector.clone());
            write_index(&path, &index).unwrap();
            let calls = std::sync::atomic::AtomicUsize::new(0);
            let prepares = std::sync::atomic::AtomicUsize::new(0);
            let mut embeds = 0;
            let mut new_vector = vector.clone();
            new_vector.revision = space.revision.clone();
            refresh_with_analysis(
                dir.path(),
                &settings,
                MAX_INDEX_BYTES as usize,
                |_| {
                    prepares.fetch_add(1, Ordering::SeqCst);
                },
                &|path| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    analyze_file(path)
                },
                |_, chunk, _| {
                    embeds += chunk.len();
                    (
                        vec![Some(new_vector.clone()); chunk.len()],
                        vec![None; chunk.len()],
                        None,
                    )
                },
            )
            .unwrap();
            assert_eq!(calls.load(Ordering::SeqCst), usize::from(old_analyzer));
            assert_eq!(prepares.load(Ordering::SeqCst), usize::from(!old_analyzer));
            assert_eq!(embeds, usize::from(!old_analyzer));
            assert_eq!(
                read_index(&path).entries[0].embedding,
                Some(if old_analyzer { vector } else { new_vector })
            );
        }
    }

    #[test]
    fn metadata_reuse_a6_failure_retry() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _restore = RestoreRetryDeadlines::clear();
        for case in ["current", "old", "item_error"] {
            let (dir, settings, _) = reuse_fixture(1);
            let path = dir.path().join(INDEX_FILE);
            let active = crate::sound_embedding::active_audio_space_for(dir.path()).ok();
            let mut index = read_index(&path);
            if case != "item_error" {
                index.entries[0].embedding_failure = Some(EmbeddingFailureCache {
                    code: "invalid_input".into(),
                    space: active.as_ref().map_or_else(String::new, space_key),
                    worker: if case == "current" {
                        EMBEDDING_WORKER_VERSION
                    } else {
                        EMBEDDING_WORKER_VERSION - 1
                    },
                });
            }
            write_index(&path, &index).unwrap();
            let calls = std::sync::atomic::AtomicUsize::new(0);
            let prepares = std::sync::atomic::AtomicUsize::new(0);
            let mut embeds = 0;
            for _ in 0..2 {
                refresh_with_analysis(
                    dir.path(),
                    &settings,
                    MAX_INDEX_BYTES as usize,
                    |_| {
                        prepares.fetch_add(1, Ordering::SeqCst);
                    },
                    &|path| {
                        calls.fetch_add(1, Ordering::SeqCst);
                        analyze_file(path)
                    },
                    |_, chunk, _| {
                        embeds += chunk.len();
                        (
                            vec![None; chunk.len()],
                            vec![
                                Some(crate::sound_embedding::SoundEmbeddingError {
                                    code: "item_error".into(),
                                    message: "injected".into()
                                });
                                chunk.len()
                            ],
                            None,
                        )
                    },
                )
                .unwrap();
            }
            assert_eq!(calls.load(Ordering::SeqCst), 0, "{case}");
            assert_eq!(
                prepares.load(Ordering::SeqCst),
                if case == "current" { 0 } else { 2 },
                "{case}"
            );
            assert_eq!(embeds, if case == "current" { 0 } else { 2 }, "{case}");
        }
    }

    #[test]
    fn metadata_reuse_a7_file_changes_during_embedding() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _restore = RestoreRetryDeadlines::clear();
        let _admission = AdmissionGuard::new();
        struct RestoreIndexing(bool);
        impl Drop for RestoreIndexing {
            fn drop(&mut self) {
                INDEXING.store(self.0, Ordering::Release);
            }
        }
        let _indexing = RestoreIndexing(INDEXING.swap(true, Ordering::AcqRel));
        let (dir, settings, original) = reuse_fixture(1);
        crate::settings::save_settings(&dir.path().join("settings.json"), &settings).unwrap();
        let index_path = dir.path().join(INDEX_FILE);
        let audio = PathBuf::from(&read_index(&index_path).entries[0].entry.path);
        let space = crate::sound_embedding::active_audio_space_for(dir.path()).unwrap();
        let mut vector = test_embedding();
        vector.model_id = space.model_id.clone();
        vector.revision = space.revision.clone();
        vector.space_profile = space.profile.clone();
        vector.preprocessing =
            Some(float_sound_embedding::preprocess::PREPROCESSING_PROFILE.into());
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let analyze = |path: &Path| {
            calls.fetch_add(1, Ordering::SeqCst);
            analyze_file(path)
        };
        refresh_with_analysis(
            dir.path(),
            &settings,
            MAX_INDEX_BYTES as usize,
            |_| (),
            &analyze,
            |_, chunk, _| {
                let spec = hound::WavSpec {
                    channels: 1,
                    sample_rate: 11025,
                    bits_per_sample: 16,
                    sample_format: hound::SampleFormat::Int,
                };
                let mut writer = hound::WavWriter::create(&audio, spec).unwrap();
                for _ in 0..1102 {
                    writer.write_sample(0i16).unwrap();
                }
                writer.finalize().unwrap();
                let stale = read_index(&index_path);
                let id = &stale.entries[0].entry.id;
                assert!(
                    inspect(dir.path(), id)
                        .unwrap_err()
                        .contains("retry inspection shortly")
                );
                let results =
                    search_filtered(dir.path(), "", 10, &SampleFilters::default()).unwrap();
                assert!(results["results"].as_array().unwrap().is_empty());
                (
                    vec![Some(vector.clone()); chunk.len()],
                    vec![None; chunk.len()],
                    None,
                )
            },
        )
        .unwrap();
        let changed = read_index(&index_path);
        let item = &changed.entries[0];
        assert!(item.embedding.is_none());
        assert_eq!((item.size, item.modified_ns), file_stamp(&audio));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let mut actual = item.analysis.clone();
        actual
            .as_object_mut()
            .unwrap()
            .remove("acoustic_candidates");
        assert_ne!(actual, original[0]);
        assert_eq!(actual, analyze_file(&audio));
        refresh_with_analysis(
            dir.path(),
            &settings,
            MAX_INDEX_BYTES as usize,
            |_| (),
            &analyze,
            |_, chunk, _| {
                (
                    vec![Some(vector.clone()); chunk.len()],
                    vec![None; chunk.len()],
                    None,
                )
            },
        )
        .unwrap();
        let stable = read_index(&index_path);
        assert!(stable.entries[0].embedding.is_some());
        assert_eq!(
            (stable.entries[0].size, stable.entries[0].modified_ns),
            file_stamp(&audio)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn metadata_reuse_a8_partial_snapshot() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _restore = RestoreRetryDeadlines::clear();
        let (dir, settings, analyses) = reuse_fixture(1);
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let mut snapshots = 0;
        refresh_with_analysis(
            dir.path(),
            &settings,
            MAX_INDEX_BYTES as usize,
            |_| (),
            &|path| {
                calls.fetch_add(1, Ordering::SeqCst);
                analyze_file(path)
            },
            |config, chunk, _| {
                let snapshot = read_index(&config.join(INDEX_FILE));
                assert_eq!(snapshot.entries.len(), 1);
                assert!(snapshot.entries[0].embedding.is_none());
                assert_eq!(snapshot.entries[0].analysis, analyses[0]);
                snapshots += 1;
                (vec![None; chunk.len()], vec![None; chunk.len()], None)
            },
        )
        .unwrap();
        assert_eq!(snapshots, 1);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn metadata_reuse_a8_legacy_index_roundtrip() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let (dir, _, _) = reuse_fixture(1);
        let path = dir.path().join(INDEX_FILE);
        let mut old: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        old["entries"][0]
            .as_object_mut()
            .unwrap()
            .remove("embedding_failure");
        std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        let index = read_index(&path);
        assert_eq!(index.version, INDEX_VERSION);
        assert_eq!(index.entries.len(), 1);
        assert!(index.entries[0].embedding_failure.is_none());
        write_index(&path, &index).unwrap();
        let reread = read_index(&path);
        assert_eq!(reread.entries.len(), 1);
        assert_eq!(reread.entries[0].analysis, index.entries[0].analysis);
    }

    #[test]
    fn musical_revision_refresh_reuses_exact_embedding_and_failure_cache() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("loops");
        std::fs::create_dir(&root).unwrap();
        write_rhythm_wav(&root.join("sample.wav"), 16);
        let mut settings = AppSettings::default();
        settings.library.loop_folders.push(root);
        let entry = list_approved_library(&settings).remove(0);
        let (size, modified_ns) = file_stamp(Path::new(&entry.path));
        let active = crate::sound_embedding::active_audio_space_for(dir.path()).ok();
        for rejected in [false, true] {
            let embedding = (!rejected).then(|| {
                let mut embedding = test_embedding();
                if let Some(space) = &active {
                    embedding.model_id = space.model_id.clone();
                    embedding.revision = space.revision.clone();
                    embedding.space_profile = space.profile.clone();
                }
                embedding
            });
            let failure = rejected.then(|| EmbeddingFailureCache {
                code: "invalid_input".into(),
                space: active.as_ref().map_or_else(String::new, space_key),
                worker: EMBEDDING_WORKER_VERSION,
            });
            let index = LoopIndex {
                version: INDEX_VERSION,
                entries: vec![IndexedLoop {
                    entry: entry.clone(),
                    size,
                    modified_ns,
                    embedding: embedding.clone(),
                    analysis: json!({"musical":{"analyzer_version":0}}),
                    embedding_failure: failure,
                }],
                last_error: None,
            };
            assert!(!needs_embedding_refresh(
                &index.entries[0],
                size,
                modified_ns,
                active.as_ref()
            ));
            write_index(&dir.path().join(INDEX_FILE), &index).unwrap();
            refresh_with_settings_using(dir.path(), &settings, |_, _| {
                panic!("analyzer-only refresh must reuse Gemma vectors/rejections")
            })
            .unwrap();
            let refreshed = read_index(&dir.path().join(INDEX_FILE));
            let item = &refreshed.entries[0];
            assert_eq!(item.embedding, embedding);
            assert_eq!(item.embedding_failure.is_some(), rejected);
            assert!(!needs_musical_refresh(&item.analysis));
            assert_eq!(item.analysis["musical"]["sample_kind"]["value"], "loop");
        }
    }

    #[test]
    fn tag_only_refresh_missing_model_preserves_audio_and_finishes_unknown() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("loops");
        std::fs::create_dir(&root).unwrap();
        write_rhythm_wav(&root.join("sample.wav"), 16);
        let mut settings = AppSettings::default();
        settings.library.loop_folders.push(root);
        let entry = list_approved_library(&settings).remove(0);
        let (size, modified_ns) = file_stamp(Path::new(&entry.path));
        let space = crate::sound_embedding::active_audio_space_for(dir.path()).unwrap();
        let mut audio = test_embedding();
        audio.model_id = space.model_id.clone();
        audio.revision = space.revision.clone();
        audio.preprocessing = Some(float_sound_embedding::preprocess::PREPROCESSING_PROFILE.into());
        let mut analysis = analyze_file(Path::new(&entry.path));
        analysis["acoustic_candidates"] = json!({"tag_version":0});
        let index = LoopIndex {
            version: INDEX_VERSION,
            entries: vec![IndexedLoop {
                entry,
                size,
                modified_ns,
                embedding: Some(audio.clone()),
                analysis,
                embedding_failure: None,
            }],
            last_error: None,
        };
        write_index(&dir.path().join(INDEX_FILE), &index).unwrap();
        let result = refresh_with_settings_using(dir.path(), &settings, |_, _| {
            panic!("tag-only refresh must not invoke audio model")
        })
        .unwrap();
        assert_eq!(result["embedded"], 0);
        let refreshed = read_index(&dir.path().join(INDEX_FILE));
        assert_eq!(refreshed.entries[0].embedding.as_ref(), Some(&audio));
        assert_eq!(
            refreshed.entries[0].analysis["acoustic_candidates"]["status"],
            "unknown"
        );
        assert_eq!(
            refreshed.entries[0].analysis["acoustic_candidates"]["uncertainty_reason"],
            "label_vectors_not_available"
        );
        clear_retry_deadlines();
    }

    #[test]
    fn acoustic_search_filters_before_limit_and_old_json_remains_unknown() {
        use crate::sample_musical::acoustic;
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _admission = AdmissionGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("loops");
        std::fs::create_dir(&root).unwrap();
        for name in ["001-sample-jazz.wav", "999-sample-rock.wav"] {
            write_rhythm_wav(&root.join(name), 16);
        }
        let mut settings = AppSettings::default();
        settings.library.loop_folders.push(root);
        crate::settings::save_settings(&dir.path().join("settings.json"), &settings).unwrap();
        let space = crate::sound_embedding::active_audio_space_for(dir.path()).unwrap();
        let mut audio = test_embedding();
        audio.model_id = space.model_id.clone();
        audio.revision = space.revision.clone();
        audio.preprocessing = Some(float_sound_embedding::preprocess::PREPROCESSING_PROFILE.into());
        audio.vector = vec![0.0; 768];
        audio.vector[0] = 1.0;
        let mut other = audio.clone();
        other.vector.swap(0, 1);
        let mut labels = vec![other; 12];
        labels[3] = audio.clone();
        labels[7] = audio.clone();
        let entries = list_approved_library(&settings)
            .into_iter()
            .map(|entry| {
                let (size, modified_ns) = file_stamp(Path::new(&entry.path));
                let mut analysis = analyze_file(Path::new(&entry.path));
                if entry.name.starts_with("999") {
                    analysis["acoustic_candidates"] =
                        acoustic::derive(&analysis, Some(&audio), Some(&space), &labels);
                }
                IndexedLoop {
                    entry,
                    size,
                    modified_ns,
                    embedding: Some(audio.clone()),
                    analysis,
                    embedding_failure: None,
                }
            })
            .collect();
        write_index(
            &dir.path().join(INDEX_FILE),
            &LoopIndex {
                version: INDEX_VERSION,
                entries,
                last_error: None,
            },
        )
        .unwrap();
        for query in ["", "sample"] {
            let filters = SampleFilters {
                genre: Some("jazz".into()),
                mood: Some("calm".into()),
                ..Default::default()
            };
            let results = search_filtered(dir.path(), query, 1, &filters).unwrap();
            assert_eq!(results["results"][0]["name"], "999-sample-rock");
            let id = results["results"][0]["id"].as_str().unwrap();
            assert_eq!(
                inspect(dir.path(), id).unwrap()["analysis"]["acoustic_candidates"]["status"],
                "candidate"
            );
            let unknown = SampleFilters {
                genre: Some("unknown".into()),
                ..Default::default()
            };
            let result = search_filtered(dir.path(), query, 1, &unknown).unwrap();
            assert_eq!(result["results"][0]["name"], "001-sample-jazz");
            assert_eq!(
                result["results"][0]["analysis"]["acoustic_candidates"]["status"],
                "unknown"
            );
        }
        assert!(
            SampleFilters {
                genre: Some("invented".into()),
                ..Default::default()
            }
            .validate()
            .is_err()
        );
        clear_retry_deadlines();
    }

    #[test]
    fn structured_search_filters_before_limit_and_empty_text_browses_without_model() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _admission = AdmissionGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("loops");
        std::fs::create_dir(&root).unwrap();
        write_rhythm_wav(&root.join("001-sample.wav"), 1);
        let target = root.join("999-sample-oneshot-99bpm-Cminor.wav");
        write_rhythm_wav(&target, 16);
        let mut settings = AppSettings::default();
        settings.library.loop_folders.push(root);
        crate::settings::save_settings(&dir.path().join("settings.json"), &settings).unwrap();
        let entries = list_approved_library(&settings)
            .into_iter()
            .map(|entry| {
                let (size, modified_ns) = file_stamp(Path::new(&entry.path));
                IndexedLoop {
                    analysis: analyze_file(Path::new(&entry.path)),
                    entry,
                    size,
                    modified_ns,
                    embedding: None,
                    embedding_failure: None,
                }
            })
            .collect();
        write_index(
            &dir.path().join(INDEX_FILE),
            &LoopIndex {
                version: INDEX_VERSION,
                entries,
                last_error: None,
            },
        )
        .unwrap();
        let filters = SampleFilters {
            sample_kind: Some(crate::sample_musical::SampleKind::Loop),
            bpm_min: Some(119.0),
            bpm_max: Some(121.0),
            ..Default::default()
        };
        for query in ["", "sample"] {
            let result = search_filtered(dir.path(), query, 1, &filters).unwrap();
            assert_eq!(result["results"].as_array().unwrap().len(), 1);
            assert_eq!(
                result["results"][0]["name"],
                "999-sample-oneshot-99bpm-Cminor"
            );
            assert_eq!(
                result["results"][0]["analysis"]["musical"]["source"],
                "estimated"
            );
            assert_eq!(
                result["results"][0]["filename_metadata"]["source"],
                "filename"
            );
        }
        let wrong = SampleFilters {
            bpm_min: Some(98.0),
            bpm_max: Some(100.0),
            ..Default::default()
        };
        assert_eq!(
            search_filtered(dir.path(), "", 1, &wrong).unwrap()["results"][0]["name"],
            "999-sample-oneshot-99bpm-Cminor"
        );
        std::fs::write(&target, b"changed bytes").unwrap();
        assert_eq!(
            search_filtered(dir.path(), "", 1, &filters).unwrap()["results"],
            json!([])
        );
    }

    #[test]
    fn lexical_search_text_cache_tracks_index_snapshot_and_reports_build_cost() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let make_index = |count: usize| LoopIndex {
            entries: (0..count)
                .map(|item| IndexedLoop {
                    entry: LoopEntry {
                        id: format!("loop:{item}"),
                        name: format!("Warm Pad {item}"),
                        path: format!("/loops/Warm Pad {item}.wav"),
                        folder: "/loops".to_owned(),
                        tags: vec!["Ambient".to_owned(), "Synth".to_owned()],
                    },
                    size: 1,
                    modified_ns: 1,
                    embedding: None,
                    analysis: Value::Null,
                    embedding_failure: None,
                })
                .collect(),
            ..LoopIndex::default()
        };
        let small = std::sync::Arc::new(make_index(1));
        let first = search_texts_cached(&small);
        let repeated = search_texts_cached(&small);
        assert!(std::sync::Arc::ptr_eq(&first, &repeated));
        assert_eq!(first[0], "warm pad 0 /loops/warm pad 0.wav ambient synth");

        let replacement = std::sync::Arc::new(LoopIndex {
            entries: vec![IndexedLoop {
                entry: LoopEntry {
                    id: "loop:replacement".to_owned(),
                    name: "Cool Bass".to_owned(),
                    path: "/loops/Cool Bass.wav".to_owned(),
                    folder: "/loops".to_owned(),
                    tags: vec!["Bass".to_owned()],
                },
                size: 1,
                modified_ns: 1,
                embedding: None,
                analysis: Value::Null,
                embedding_failure: None,
            }],
            ..LoopIndex::default()
        });
        let refreshed = search_texts_cached(&replacement);
        assert!(!std::sync::Arc::ptr_eq(&first, &refreshed));
        assert_eq!(refreshed[0], "cool bass /loops/cool bass.wav bass");

        for count in [1_000, 10_000] {
            let index = std::sync::Arc::new(make_index(count));
            let start = std::time::Instant::now();
            let uncached = index
                .entries
                .iter()
                .map(|item| {
                    format!(
                        "{} {} {}",
                        item.entry.name,
                        item.entry.path,
                        item.entry.tags.join(" ")
                    )
                    .to_lowercase()
                })
                .collect::<Vec<_>>();
            let uncached_elapsed = start.elapsed();
            let start = std::time::Instant::now();
            let cold = search_texts_cached(&index);
            let cold_elapsed = start.elapsed();
            let start = std::time::Instant::now();
            let warm = search_texts_cached(&index);
            let warm_elapsed = start.elapsed();
            assert_eq!(cold.as_slice(), uncached.as_slice());
            assert!(std::sync::Arc::ptr_eq(&cold, &warm));
            println!(
                "lexical text cache {count}: uncached_build={uncached_elapsed:?}, cold_cache={cold_elapsed:?}, warm_cache={warm_elapsed:?}"
            );
        }
    }

    #[test]
    fn validation_after_ranking_skips_stale_candidates_and_refills_top_k() {
        let make_item = |id: &str| IndexedLoop {
            entry: LoopEntry {
                id: id.to_owned(),
                name: id.to_owned(),
                path: format!("/{id}.wav"),
                folder: "/".to_owned(),
                tags: Vec::new(),
            },
            size: 1,
            modified_ns: 1,
            embedding: None,
            analysis: Value::Null,
            embedding_failure: None,
        };
        let stale = make_item("stale");
        let first_valid = make_item("first-valid");
        let second_valid = make_item("second-valid");
        let candidates = vec![
            RankedLoop {
                item: &stale,
                score: 1.0,
                semantic_similarity: None,
                lexical: 1.0,
                ordinal: 0,
            },
            RankedLoop {
                item: &first_valid,
                score: 0.9,
                semantic_similarity: None,
                lexical: 0.9,
                ordinal: 1,
            },
            RankedLoop {
                item: &second_valid,
                score: 0.8,
                semantic_similarity: None,
                lexical: 0.8,
                ordinal: 2,
            },
        ];

        let results = valid_ranked_top_k(candidates, 2, |item| item.entry.id != "stale");

        assert_eq!(
            results
                .iter()
                .map(|candidate| candidate.item.entry.id.as_str())
                .collect::<Vec<_>>(),
            ["first-valid", "second-valid"]
        );
    }

    #[test]
    fn audio_validation_after_ranking_refills_top_k_and_keeps_id_tie_order() {
        let make_item = |id: &str| IndexedLoop {
            entry: LoopEntry {
                id: id.to_owned(),
                name: id.to_owned(),
                path: format!("/{id}.wav"),
                folder: "/".to_owned(),
                tags: Vec::new(),
            },
            size: 1,
            modified_ns: 1,
            embedding: None,
            analysis: Value::Null,
            embedding_failure: None,
        };
        let stale = make_item("0-stale");
        let tied_later_id = make_item("b-valid");
        let tied_earlier_id = make_item("a-valid");
        let lower = make_item("lower");
        let candidates = vec![
            RankedAudioLoop {
                item: &stale,
                similarity: 0.99,
            },
            RankedAudioLoop {
                item: &tied_later_id,
                similarity: 0.9,
            },
            RankedAudioLoop {
                item: &tied_earlier_id,
                similarity: 0.9,
            },
            RankedAudioLoop {
                item: &lower,
                similarity: 0.8,
            },
        ];

        let results = valid_ranked_audio_top_k(candidates, 2, |item| item.entry.id != "0-stale");

        assert_eq!(
            results
                .iter()
                .map(|candidate| candidate.item.entry.id.as_str())
                .collect::<Vec<_>>(),
            ["a-valid", "b-valid"]
        );
    }

    #[test]
    fn unchanged_folder_registration_does_not_queue_refresh() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        struct RestoreRefreshRequested(bool);
        impl Drop for RestoreRefreshRequested {
            fn drop(&mut self) {
                REFRESH_REQUESTED.store(self.0, Ordering::Release);
            }
        }
        let previous = REFRESH_REQUESTED.swap(false, Ordering::AcqRel);
        let _restore = RestoreRefreshRequested(previous);
        let directory = tempfile::tempdir().unwrap();

        refresh_after_folder_change(directory.path(), false);

        assert!(!REFRESH_REQUESTED.load(Ordering::Acquire));
    }

    struct RestoreTimeoutBackoff(Option<Instant>);

    impl RestoreTimeoutBackoff {
        fn clear() -> Self {
            let mut last = LAST_TIMEOUT
                .get_or_init(|| Mutex::new(None))
                .lock()
                .unwrap();
            let prior = *last;
            *last = None;
            Self(prior)
        }
    }

    struct RestoreInvalidModelBackoff(Option<Instant>);

    impl RestoreInvalidModelBackoff {
        fn clear() -> Self {
            let mut last = LAST_INVALID_MODEL_OUTPUT
                .get_or_init(|| Mutex::new(None))
                .lock()
                .unwrap();
            let prior = *last;
            *last = None;
            Self(prior)
        }
    }

    impl Drop for RestoreInvalidModelBackoff {
        fn drop(&mut self) {
            if let Ok(mut last) = LAST_INVALID_MODEL_OUTPUT
                .get_or_init(|| Mutex::new(None))
                .lock()
            {
                *last = self.0;
            }
        }
    }

    struct RestoreRetryDeadlines([Option<Instant>; 4]);

    impl RestoreRetryDeadlines {
        fn clear() -> Self {
            let prior = [
                &LAST_UNAVAILABLE,
                &LAST_BUSY,
                &LAST_TIMEOUT,
                &LAST_INVALID_MODEL_OUTPUT,
            ]
            .map(|deadline| {
                let mut last = deadline.get_or_init(|| Mutex::new(None)).lock().unwrap();
                let prior = *last;
                *last = None;
                prior
            });
            Self(prior)
        }
    }

    impl Drop for RestoreRetryDeadlines {
        fn drop(&mut self) {
            for (deadline, value) in [
                &LAST_UNAVAILABLE,
                &LAST_BUSY,
                &LAST_TIMEOUT,
                &LAST_INVALID_MODEL_OUTPUT,
            ]
            .into_iter()
            .zip(self.0)
            {
                let mut last = deadline
                    .get_or_init(|| Mutex::new(None))
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                *last = value;
            }
        }
    }

    struct RestoreBackgroundRefreshFailure(Option<BackgroundRefreshFailure>);

    impl RestoreBackgroundRefreshFailure {
        fn clear() -> Self {
            let mut failure = LAST_REFRESH_FAILURE
                .get_or_init(|| Mutex::new(None))
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            Self(failure.take())
        }
    }

    impl Drop for RestoreBackgroundRefreshFailure {
        fn drop(&mut self) {
            *LAST_REFRESH_FAILURE
                .get_or_init(|| Mutex::new(None))
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = self.0.take();
        }
    }

    impl Drop for RestoreTimeoutBackoff {
        fn drop(&mut self) {
            if let Ok(mut last) = LAST_TIMEOUT.get_or_init(|| Mutex::new(None)).lock() {
                *last = self.0;
            }
        }
    }

    fn test_embedding() -> crate::sound_embedding::SoundEmbedding {
        let mut vector = vec![0.0; 768];
        vector[0] = 1.0;
        crate::sound_embedding::SoundEmbedding {
            space_profile: "float-sound-search-v1".to_owned(),
            vector,
            model_id: crate::sound_embedding::DEFAULT_MODEL_ID.to_owned(),
            revision: crate::sound_embedding::DEFAULT_REVISION.to_owned(),
            dimensions: 768,
            normalization: "l2".to_owned(),
            prompt: None,
            preprocessing: Some("test".to_owned()),
        }
    }

    #[test]
    fn weak_semantic_matches_are_dropped_unless_the_name_matches() {
        assert!(is_relevant_result(
            &json!({"similarity": 0.56, "lexical": 0.0})
        ));
        assert!(!is_relevant_result(
            &json!({"similarity": 0.55, "lexical": 0.0})
        ));
        assert!(is_relevant_result(
            &json!({"similarity": 0.40, "lexical": 0.5})
        ));
        assert!(is_relevant_result(
            &json!({"similarity": null, "lexical": 1.0})
        ));
        assert!(!is_relevant_result(
            &json!({"similarity": null, "lexical": 0.0})
        ));
    }

    #[test]
    fn refresh_reports_progress_against_every_registered_loop() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path();
        let root = config_dir.join("loops");
        std::fs::create_dir(&root).unwrap();
        for index in 0..20 {
            std::fs::write(root.join(format!("loop-{index:02}.wav")), b"bytes").unwrap();
        }
        let mut settings = AppSettings::default();
        settings.library.loop_folders.push(root);
        let mut snapshots = Vec::new();

        refresh_with_settings_using(config_dir, &settings, |config_dir, chunk| {
            snapshots.push(index_progress_for(config_dir).unwrap());
            let rejected = chunk.len() - 1;
            let mut vectors = vec![Some(test_embedding()); chunk.len()];
            vectors[rejected] = None;
            let mut errors = vec![None; chunk.len()];
            errors[rejected] = Some(crate::sound_embedding::SoundEmbeddingError {
                code: "invalid_input".to_owned(),
                message: "unreadable".to_owned(),
            });
            (vectors, errors, None)
        })
        .unwrap();

        assert_eq!(snapshots.len(), 2);
        assert_eq!(snapshots[0].library_total, 20);
        assert_eq!(snapshots[0].processed, 0);
        assert_eq!(snapshots[1].processed, 16);
        assert_eq!(snapshots[1].embedded, 15);
        assert_eq!(snapshots[1].failed, 1);
        let done = index_progress_for(config_dir).unwrap();
        assert_eq!((done.library_total, done.processed), (20, 20));
        assert_eq!((done.embedded, done.failed), (18, 2));
        let status = get_loop_library_index_status(config_dir);
        assert_eq!(
            status["vectorization"],
            json!({"total": 20, "processed": 20, "embedded": 18, "failed": 2, "phase": "tagging", "phase_total": 20, "phase_done": 20})
        );
    }

    #[test]
    fn loop_analysis_reports_spectrum_and_sample_limits() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("warm-bass.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 16_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for frame in 0..16_000 {
            let sample = (std::f32::consts::TAU * 110.0 * frame as f32 / 16_000.0).sin() * 0.25;
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();

        let analysis = analyze_file(&path);
        assert_eq!(analysis["duration_seconds"], 1.0);
        assert_eq!(analysis["analyzed_seconds"], 1.0);
        assert_eq!(analysis["truncated"], false);
        let centroid = analysis["analysis"]["spectrum"]["centroid_hz"]
            .as_f64()
            .unwrap();
        assert!(
            (centroid - 110.0).abs() < 30.0,
            "unexpected spectral centroid: {centroid}"
        );
        assert!(
            analysis["description"]
                .as_str()
                .unwrap()
                .contains("spectral centroid")
        );
    }

    #[test]
    fn index_write_replaces_an_existing_snapshot() {
        let directory = tempfile::tempdir().unwrap();
        let index_path = directory.path().join(INDEX_FILE);
        let old_index = LoopIndex {
            version: INDEX_VERSION,
            entries: Vec::new(),
            last_error: Some("old snapshot".to_owned()),
        };
        let new_index = LoopIndex {
            version: INDEX_VERSION,
            entries: Vec::new(),
            last_error: Some("new snapshot".to_owned()),
        };

        write_index(&index_path, &old_index).unwrap();
        write_index_status(
            &index_path,
            &LoopIndexStatus {
                last_error: INDEX_CAPACITY_ERROR.to_owned(),
            },
        )
        .unwrap();
        write_index(&index_path, &new_index).unwrap();

        assert_eq!(
            read_index(&index_path).last_error.as_deref(),
            Some("new snapshot")
        );
        assert!(
            !index_path
                .parent()
                .unwrap()
                .join("loop-index.pending.json")
                .exists()
        );
        assert!(!index_status_path(&index_path).exists());
    }

    #[test]
    fn index_status_reads_progress_without_requesting_refresh() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        struct RestoreRefreshRequested(bool);
        impl Drop for RestoreRefreshRequested {
            fn drop(&mut self) {
                REFRESH_REQUESTED.store(self.0, Ordering::Release);
            }
        }
        let previous_refresh_requested = REFRESH_REQUESTED.swap(false, Ordering::AcqRel);
        let _restore = RestoreRefreshRequested(previous_refresh_requested);
        let directory = tempfile::tempdir().unwrap();
        let index_path = directory.path().join(INDEX_FILE);
        let index = LoopIndex {
            version: INDEX_VERSION,
            entries: Vec::new(),
            last_error: None,
        };
        write_index(&index_path, &index).unwrap();

        let first = get_loop_library_index_status(directory.path());
        let second = get_loop_library_index_status(directory.path());

        assert_eq!(first["indexing"], false);
        assert_eq!(first["total"], 0);
        assert_eq!(first["embedded"], 0);
        assert!(first["retry_pending"].is_boolean());
        assert_eq!(first, second);
        assert!(!REFRESH_REQUESTED.load(Ordering::Acquire));
    }

    #[test]
    fn refresh_capacity_failure_preserves_snapshot_and_publishes_status() {
        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path();
        let loops_dir = config_dir.join("loops");
        std::fs::create_dir(&loops_dir).unwrap();
        let old_path = loops_dir.join("old-loop.wav");
        let new_path = loops_dir.join("new-loop.wav");
        std::fs::write(&old_path, b"old loop").unwrap();
        std::fs::write(&new_path, b"new loop").unwrap();

        let mut settings = AppSettings::default();
        settings.library.loop_folders.push(loops_dir.clone());
        let (old_size, old_modified_ns) = file_stamp(&old_path);
        let old_index = LoopIndex {
            version: INDEX_VERSION,
            entries: vec![IndexedLoop {
                entry: LoopEntry {
                    id: "old-loop".to_owned(),
                    name: "old-loop".to_owned(),
                    path: old_path.to_string_lossy().into_owned(),
                    folder: loops_dir.to_string_lossy().into_owned(),
                    tags: Vec::new(),
                },
                size: old_size,
                modified_ns: old_modified_ns,
                embedding: Some(test_embedding()),
                analysis: Value::Null,
                embedding_failure: None,
            }],
            last_error: None,
        };
        let index_path = config_dir.join(INDEX_FILE);
        write_index(&index_path, &old_index).unwrap();
        let original_snapshot = std::fs::read(&index_path).unwrap();
        let budget = 1;

        let result = refresh_with_settings_using_budget(
            config_dir,
            &settings,
            budget,
            |_| (),
            |_config_dir, chunk, _prepared| {
                (vec![None; chunk.len()], vec![None; chunk.len()], None)
            },
        );

        assert_eq!(result.unwrap_err(), INDEX_CAPACITY_ERROR);
        assert_eq!(std::fs::read(&index_path).unwrap(), original_snapshot);
        let visible = read_index(&index_path);
        assert_eq!(visible.entries.len(), 1);
        assert_eq!(visible.entries[0].entry.id, "old-loop");
        assert_eq!(visible.last_error.as_deref(), Some(INDEX_CAPACITY_ERROR));
        let (degrade_code, _) =
            search_degradation(true, false, None, visible.last_error.as_deref());
        assert_eq!(degrade_code.as_deref(), Some("index_capacity_exceeded"));
        assert!(
            std::fs::metadata(index_status_path(&index_path))
                .unwrap()
                .len()
                <= MAX_INDEX_STATUS_BYTES
        );
    }

    #[test]
    fn bounded_analysis_keeps_counts_when_diagnostics_are_truncated() {
        let samples = (0..2_048)
            .map(|frame| if frame % 4 == 3 { 0.0 } else { 1.0 })
            .collect::<Vec<_>>();
        let mut analysis =
            float_dsp::analyze_interleaved(&samples, 1, 8_000, float_dsp::AnalysisKind::Full);
        let (silence_count, clipping_count, truncated) = bound_analysis_diagnostics(&mut analysis);

        assert_eq!(silence_count, 0);
        assert_eq!(clipping_count, 512);
        assert!(truncated);
    }

    #[test]
    fn loop_results_with_no_lexical_or_semantic_score_are_removed() {
        let fallback = json!({"score": 0.0, "semantic": false});
        let relevant = json!({"score": -0.1, "semantic": true});
        let mut results = vec![fallback, relevant];
        results.retain(|item| {
            item["semantic"].as_bool().unwrap_or(false)
                || item["score"].as_f64().is_some_and(|score| score > 0.0)
        });
        assert_eq!(results.len(), 1);
        assert_eq!(results[0]["semantic"], true);
    }

    #[test]
    fn public_search_excludes_changed_file_snapshot_before_ranking() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path();
        let root = config_dir.join("approved-loops");
        std::fs::create_dir(&root).unwrap();
        let audio_path = root.join("warm-bass-loop.wav");
        std::fs::write(&audio_path, b"current replacement bytes").unwrap();
        let settings_path = config_dir.join("settings.json");
        let mut settings = AppSettings::default();
        settings.library.loop_folders.push(root.clone());
        std::fs::write(&settings_path, serde_json::to_vec(&settings).unwrap()).unwrap();

        let stale = IndexedLoop {
            entry: LoopEntry {
                id: "stale-loop".to_owned(),
                name: "warm-bass-loop".to_owned(),
                path: audio_path.to_string_lossy().into_owned(),
                folder: root.to_string_lossy().into_owned(),
                tags: vec!["warm".to_owned(), "bass".to_owned()],
            },
            // Deliberately represent bytes from before the file was replaced.
            size: 1,
            modified_ns: 1,
            embedding: Some(test_embedding()),
            analysis: json!({"description":"stale audio analysis"}),
            embedding_failure: None,
        };
        let index_path = config_dir.join(INDEX_FILE);
        let index = LoopIndex {
            version: INDEX_VERSION,
            entries: vec![stale],
            last_error: None,
        };
        write_index(&index_path, &index).unwrap();

        // Prevent the search's normal refresh request from racing this snapshot
        // assertion; search still runs through the public API and validates the
        // on-disk index against the configured root and current file stamp.
        REFRESH_REQUESTED.store(false, Ordering::Release);
        INDEXING.store(true, Ordering::Release);
        let response = search(config_dir, "warm bass", 20).unwrap();
        INDEXING.store(false, Ordering::Release);
        REFRESH_REQUESTED.store(false, Ordering::Release);

        assert_eq!(response["results"].as_array().unwrap().len(), 0);
        assert_eq!(response["index"]["total"], 1);
        assert_eq!(response["index"]["embedded"], 1);
        assert_eq!(response["index"]["count_scope"], "cached_entries");
    }

    #[test]
    fn query_embedding_failure_is_preserved_for_degraded_search() {
        let embedding = test_embedding();
        let item = IndexedLoop {
            entry: LoopEntry {
                id: "loop:1".to_owned(),
                name: "Loop".to_owned(),
                path: "/tmp/loop.wav".to_owned(),
                folder: "/tmp".to_owned(),
                tags: vec![],
            },
            size: 128,
            modified_ns: 10,
            embedding: Some(embedding.clone()),
            analysis: Value::Null,
            embedding_failure: None,
        };
        let approved = [&item];
        let space = crate::sound_embedding::SoundEmbeddingSpace::from(&embedding);
        let failure = crate::sound_embedding::SoundEmbeddingError {
            code: "not_available".to_owned(),
            message: "local text model is unavailable".to_owned(),
        };
        let result = query_embedding_for_search(&approved, Ok(space), || Err(failure.clone()));
        let error = result.unwrap_err();
        let (code, reason) =
            search_degradation(false, false, Some(&error), Some("indexing: pending"));
        assert_eq!(code.as_deref(), Some("not_available"));
        assert_eq!(reason.as_deref(), Some("local text model is unavailable"));
    }

    #[test]
    fn query_failures_for_compatible_audio_vectors_share_terminal_retry_cooldowns() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _restore = RestoreRetryDeadlines::clear();
        let embedding = test_embedding();
        let item = IndexedLoop {
            entry: LoopEntry {
                id: "loop:recovery".to_owned(),
                name: "Fresh audio vector".to_owned(),
                path: "/tmp/fresh-audio.wav".to_owned(),
                folder: "/tmp".to_owned(),
                tags: Vec::new(),
            },
            size: 64,
            modified_ns: 1,
            embedding: Some(embedding.clone()),
            analysis: Value::Null,
            embedding_failure: None,
        };
        let approved = [&item];
        let audio_space = crate::sound_embedding::SoundEmbeddingSpace::from(&embedding);
        let cases = [
            ("not_available", &LAST_UNAVAILABLE),
            ("configuration_invalid", &LAST_UNAVAILABLE),
            ("configuration_unavailable", &LAST_UNAVAILABLE),
            ("busy", &LAST_BUSY),
            ("timeout", &LAST_TIMEOUT),
            ("invalid_model_output", &LAST_INVALID_MODEL_OUTPUT),
        ];

        for (code, expected_deadline) in cases {
            clear_retry_deadlines();
            let error = crate::sound_embedding::SoundEmbeddingError {
                code: code.to_owned(),
                message: format!("{code} during query-only text inference"),
            };
            let query_result =
                query_embedding_for_search(&approved, Ok(audio_space.clone()), || {
                    Err(error.clone())
                });
            assert_eq!(query_result.unwrap_err().code, code);
            assert!(record_terminal_worker_failure(code, Instant::now()));

            let (retry_pending, retry_after) = retry_status(Instant::now(), None);
            assert!(retry_pending, "{code} must schedule an automatic retry");
            assert!(retry_after.is_some());
            assert!(
                expected_deadline
                    .get_or_init(|| Mutex::new(None))
                    .lock()
                    .unwrap()
                    .is_some()
            );

            // A repaired runtime can answer the same query; clearing the
            // shared failure state makes the unchanged query eligible again.
            clear_retry_deadlines();
            let recovered = query_embedding_for_search(&approved, Ok(audio_space.clone()), || {
                Ok(embedding.clone())
            })
            .unwrap();
            assert!(recovered.is_some());
            assert!(!retry_status(Instant::now(), None).0);
        }

        clear_retry_deadlines();
        let item_error = crate::sound_embedding::SoundEmbeddingError {
            code: "invalid_input".to_owned(),
            message: "one unreadable audio file".to_owned(),
        };
        assert!(!record_terminal_worker_failure(
            &item_error.code,
            Instant::now()
        ));
        assert!(!retry_status(Instant::now(), None).0);
    }

    #[test]
    fn public_search_propagates_retry_state_after_query_embedding() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        struct RestoreState {
            indexer_started: bool,
            refresh_requested: bool,
            busy: Option<Instant>,
        }
        impl Drop for RestoreState {
            fn drop(&mut self) {
                INDEXER_STARTED.store(self.indexer_started, Ordering::Release);
                REFRESH_REQUESTED.store(self.refresh_requested, Ordering::Release);
                if let Ok(mut last) = LAST_BUSY.get_or_init(|| Mutex::new(None)).lock() {
                    *last = self.busy;
                }
            }
        }
        let _restore = RestoreState {
            indexer_started: INDEXER_STARTED.swap(true, Ordering::AcqRel),
            refresh_requested: REFRESH_REQUESTED.swap(false, Ordering::AcqRel),
            busy: {
                let mut last = LAST_BUSY.get_or_init(|| Mutex::new(None)).lock().unwrap();
                let previous = *last;
                *last = Some(Instant::now());
                previous
            },
        };
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("settings.json"),
            serde_json::to_vec(&AppSettings::default()).unwrap(),
        )
        .unwrap();

        let response = search(directory.path(), "warm bass", 20).unwrap();

        assert_eq!(response["index"]["indexing"], false);
        assert_eq!(response["index"]["retry_pending"], true);
        assert!(response["index"]["retry_after_seconds"].as_u64().is_some());
    }

    #[test]
    fn search_does_not_requeue_a_fresh_snapshot_on_repeated_queries() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        struct RestoreState {
            indexer_started: bool,
            refresh_requested: bool,
        }
        impl Drop for RestoreState {
            fn drop(&mut self) {
                INDEXER_STARTED.store(self.indexer_started, Ordering::Release);
                REFRESH_REQUESTED.store(self.refresh_requested, Ordering::Release);
            }
        }
        let _restore = RestoreState {
            indexer_started: INDEXER_STARTED.swap(true, Ordering::AcqRel),
            refresh_requested: REFRESH_REQUESTED.swap(false, Ordering::AcqRel),
        };
        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path();
        let root = config_dir.join("loops");
        std::fs::create_dir(&root).unwrap();
        let path = root.join("warm-bass.wav");
        std::fs::write(&path, b"indexed audio").unwrap();
        let mut settings = AppSettings::default();
        settings.library.loop_folders.push(root.clone());
        std::fs::write(
            config_dir.join("settings.json"),
            serde_json::to_vec(&settings).unwrap(),
        )
        .unwrap();
        let (size, modified_ns) = file_stamp(&path);
        let entry = approved_loop_entries(
            crate::settings::index_loop_library(&settings),
            &[root.canonicalize().unwrap()],
        )
        .remove(0);
        write_index(
            &config_dir.join(INDEX_FILE),
            &LoopIndex {
                version: INDEX_VERSION,
                entries: vec![IndexedLoop {
                    entry,
                    size,
                    modified_ns,
                    embedding: Some(test_embedding()),
                    analysis: json!({"description":"warm bass", "musical": MusicalMetadata::unknown("fixture"), "acoustic_candidates": acoustic::unknown("fixture")}),
                    embedding_failure: None,
                }],
                last_error: None,
            },
        )
        .unwrap();

        let first = search(config_dir, "warm", 20).unwrap();
        let second = search(config_dir, "warm", 20).unwrap();

        assert_eq!(first["index"]["indexing"], false);
        assert_eq!(second["index"]["indexing"], false);
        assert!(!REFRESH_REQUESTED.load(Ordering::Acquire));

        // A running refresh no longer turns search metadata-only; the query
        // waits for the worker between batches instead.
        let gate = INDEX_GATE.get_or_init(|| Mutex::new(())).lock().unwrap();
        let during_refresh = search(config_dir, "warm", 20).unwrap();
        assert_eq!(during_refresh["index"]["indexing"], false);
        assert_eq!(
            during_refresh["semantic_available"],
            first["semantic_available"]
        );
        drop(gate);

        assert!(!index_needs_refresh(
            config_dir,
            &read_index(&config_dir.join(INDEX_FILE))
        ));

        std::fs::write(&path, b"replacement bytes with changed stamp").unwrap();
        assert!(index_needs_refresh(
            config_dir,
            &read_index(&config_dir.join(INDEX_FILE))
        ));
    }

    #[test]
    fn refresh_and_public_search_deduplicate_overlapping_loop_roots() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        struct RestoreState {
            indexer_started: bool,
            refresh_requested: bool,
        }
        impl Drop for RestoreState {
            fn drop(&mut self) {
                INDEXER_STARTED.store(self.indexer_started, Ordering::Release);
                REFRESH_REQUESTED.store(self.refresh_requested, Ordering::Release);
            }
        }
        let _restore = RestoreState {
            indexer_started: INDEXER_STARTED.swap(true, Ordering::AcqRel),
            refresh_requested: REFRESH_REQUESTED.swap(false, Ordering::AcqRel),
        };
        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path();
        let parent = config_dir.join("loops");
        let child = parent.join("nested");
        std::fs::create_dir_all(&child).unwrap();
        let audio_path = child.join("warm-bass.wav");
        std::fs::write(&audio_path, b"loop bytes").unwrap();
        let mut settings = AppSettings::default();
        settings
            .library
            .loop_folders
            .extend([parent.clone(), child.clone()]);
        std::fs::write(
            config_dir.join("settings.json"),
            serde_json::to_vec(&settings).unwrap(),
        )
        .unwrap();
        let mut embedded_paths = Vec::new();

        let refreshed = refresh_with_settings_using(config_dir, &settings, |_config_dir, chunk| {
            embedded_paths.extend(chunk.iter().map(|item| item.0.path.clone()));
            (
                vec![Some(test_embedding()); chunk.len()],
                vec![None; chunk.len()],
                None,
            )
        })
        .unwrap();
        let index = read_index(&config_dir.join(INDEX_FILE));
        let searched = search(config_dir, "warm", 20).unwrap();

        let mut reversed_settings = settings.clone();
        reversed_settings.library.loop_folders.reverse();
        let reversed_entry = approved_loop_entries(
            crate::settings::index_loop_library(&reversed_settings),
            &[
                parent.canonicalize().unwrap(),
                child.canonicalize().unwrap(),
            ],
        )
        .remove(0);

        assert_eq!(
            embedded_paths,
            [audio_path.canonicalize().unwrap().to_string_lossy()]
        );
        assert_eq!(refreshed["total"], 1);
        assert_eq!(index.entries.len(), 1);
        assert_eq!(reversed_entry.id, index.entries[0].entry.id);
        let result_ids = searched["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(result_ids.len(), 1);
        assert_eq!(result_ids[0], index.entries[0].entry.id);
    }

    #[test]
    fn invalid_model_output_is_terminal_for_batch_split_and_refresh_pass() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _restore_invalid = RestoreInvalidModelBackoff::clear();
        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path();
        let root = config_dir.join("loops");
        std::fs::create_dir(&root).unwrap();
        for index in 0..8 {
            std::fs::write(root.join(format!("loop-{index}.wav")), b"audio").unwrap();
        }
        let mut settings = AppSettings::default();
        settings.library.loop_folders.push(root);
        let mut embed_calls = 0;

        let response = refresh_with_settings_using(config_dir, &settings, |_config_dir, chunk| {
            embed_calls += 1;
            (
                vec![None; chunk.len()],
                vec![None; chunk.len()],
                Some(crate::sound_embedding::SoundEmbeddingError {
                    code: "invalid_model_output".to_owned(),
                    message: "model returned non-finite vectors".to_owned(),
                }),
            )
        })
        .unwrap();

        assert_eq!(embed_calls, 1);
        assert_eq!(response["total"], 8);
        assert!(
            response["last_error"]
                .as_str()
                .unwrap()
                .starts_with("invalid_model_output:")
        );
        let last_failure = LAST_INVALID_MODEL_OUTPUT.get().unwrap().lock().unwrap();
        assert!(last_failure.is_some());
        drop(last_failure);
        let status = get_loop_library_index_status(config_dir);
        assert_eq!(status["retry_pending"], true);
        assert!(status["retry_after_seconds"].as_u64().is_some());
    }

    #[test]
    fn prepared_batches_keep_order_and_fail_unreadable_files_individually() {
        let entries = (0..5)
            .map(|index| {
                (
                    LoopEntry {
                        id: format!("loop:{index}"),
                        name: format!("loop-{index}"),
                        path: format!("/tmp/loop-{index}.wav"),
                        folder: "/tmp".to_owned(),
                        tags: Vec::new(),
                    },
                    1,
                    1,
                )
            })
            .collect::<Vec<_>>();
        let prepared = prepare_chunk(
            &entries,
            3,
            &|entry: &LoopEntry| entry.id.clone(),
            &|entry, _, _| analyze_file(Path::new(&entry.path)),
        );
        assert_eq!(
            prepared
                .iter()
                .map(|(_, id)| id.as_str())
                .collect::<Vec<_>>(),
            ["loop:0", "loop:1", "loop:2", "loop:3", "loop:4"]
        );
        let unreadable = crate::sound_embedding::SoundEmbeddingError {
            code: "invalid_input".to_owned(),
            message: "audio file cannot be decoded".to_owned(),
        };
        let (vectors, errors, batch_error) = embed_prepared(
            Path::new("/nonexistent-config"),
            &entries[..2],
            vec![Err(unreadable.clone()), Err(unreadable.clone())],
        );
        assert_eq!(vectors, vec![None, None]);
        assert_eq!(
            errors,
            vec![Some(unreadable.clone()), Some(unreadable.clone())]
        );
        assert_eq!(batch_error, Some(unreadable));
        assert!(is_terminal_worker_error("invalid_model_output"));
    }

    #[test]
    fn timeout_is_a_terminal_worker_error_with_a_retry_cooldown() {
        assert!(is_terminal_worker_error("timeout"));
        assert!(is_terminal_worker_error("busy"));
        assert!(!is_terminal_worker_error("invalid_input"));
        assert!(retry_cooldown_active(
            Instant::now(),
            std::time::Duration::from_secs(300)
        ));
        assert!(!retry_cooldown_active(
            Instant::now() - std::time::Duration::from_secs(301),
            std::time::Duration::from_secs(300)
        ));
    }

    #[test]
    fn background_retry_tick_rearms_after_backoff_without_sleeping() {
        let now = Instant::now();
        assert!(!retry_tick_should_rearm(
            now,
            Some(now - std::time::Duration::from_secs(299)),
            None,
            None,
            None,
            None,
            false,
        ));
        assert!(retry_tick_should_rearm(
            now,
            Some(now - std::time::Duration::from_secs(300)),
            None,
            None,
            None,
            None,
            false,
        ));
        assert!(!retry_tick_should_rearm(
            now,
            None,
            Some(now - std::time::Duration::from_secs(9)),
            None,
            None,
            None,
            false,
        ));
        assert!(retry_tick_should_rearm(
            now,
            None,
            Some(now - std::time::Duration::from_secs(10)),
            None,
            None,
            None,
            false,
        ));
        assert!(!retry_tick_should_rearm(
            now,
            None,
            Some(now - std::time::Duration::from_secs(60)),
            None,
            None,
            None,
            true,
        ));
        assert!(!retry_tick_should_rearm(
            now, None, None, None, None, None, false
        ));
        assert!(!retry_tick_should_rearm(
            now,
            None,
            None,
            None,
            Some(now - std::time::Duration::from_secs(299)),
            None,
            false,
        ));
        assert!(retry_tick_should_rearm(
            now,
            None,
            None,
            None,
            Some(now - std::time::Duration::from_secs(300)),
            None,
            false,
        ));
        assert!(!retry_tick_should_rearm(
            now,
            None,
            None,
            None,
            None,
            Some(now - std::time::Duration::from_secs(299)),
            false,
        ));
        assert!(retry_tick_should_rearm(
            now,
            None,
            None,
            None,
            None,
            Some(now - std::time::Duration::from_secs(300)),
            false,
        ));
    }

    #[test]
    fn background_refresh_errors_publish_safe_status_retry_and_clear_on_success() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _restore_deadlines = RestoreRetryDeadlines::clear();
        let _restore_failure = RestoreBackgroundRefreshFailure::clear();
        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path();
        let representative_errors = [
            "settings unavailable at /private/user/settings.json",
            "loop index lock is unavailable: /private/user/sound-library/loop-index.lock",
            "loop index could not be published: /private/user/sound-library/loop-index.json",
        ];

        for detail in representative_errors {
            record_background_refresh_result(config_dir, &Err(detail.to_owned()));
            let status = get_loop_library_index_status(config_dir);
            assert_eq!(status["last_error"], REFRESH_FAILURE_MESSAGE);
            assert_eq!(status["retry_pending"], true);
            assert!(status["retry_after_seconds"].as_u64().is_some());
            let persisted = read_index_status(&config_dir.join(INDEX_FILE)).unwrap();
            assert_eq!(persisted.last_error, REFRESH_FAILURE_MESSAGE);
            assert!(!persisted.last_error.contains("/private/user"));
        }

        record_background_refresh_result(config_dir, &Ok(json!({"indexed": 1})));
        assert!(read_index_status(&config_dir.join(INDEX_FILE)).is_none());
        let status = get_loop_library_index_status(config_dir);
        assert_eq!(status["last_error"], Value::Null);
        assert_eq!(status["retry_pending"], false);
    }

    #[test]
    fn background_refresh_error_uses_memory_status_when_sidecar_cannot_be_written() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _restore_deadlines = RestoreRetryDeadlines::clear();
        let _restore_failure = RestoreBackgroundRefreshFailure::clear();
        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path();
        let status_path = index_status_path(&config_dir.join(INDEX_FILE));
        std::fs::create_dir_all(&status_path).unwrap();

        record_background_refresh_result(
            config_dir,
            &Err("loop index could not be written".into()),
        );

        let status = get_loop_library_index_status(config_dir);
        assert_eq!(status["last_error"], REFRESH_FAILURE_MESSAGE);
        assert_eq!(status["retry_pending"], true);
        assert!(status["retry_after_seconds"].as_u64().is_some());
    }

    #[test]
    fn background_refresh_error_never_replaces_capacity_status() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _restore_deadlines = RestoreRetryDeadlines::clear();
        let _restore_failure = RestoreBackgroundRefreshFailure::clear();
        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path();
        write_index_status(
            &config_dir.join(INDEX_FILE),
            &LoopIndexStatus {
                last_error: INDEX_CAPACITY_ERROR.to_owned(),
            },
        )
        .unwrap();

        record_background_refresh_result(config_dir, &Err("settings unavailable".into()));

        let status = get_loop_library_index_status(config_dir);
        assert_eq!(status["last_error"], INDEX_CAPACITY_ERROR);
        assert_eq!(status["retry_pending"], false);
        assert!(background_refresh_failure_at(config_dir).is_none());
    }

    #[test]
    fn refresh_stops_after_the_first_timed_out_audio_batch() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _restore_timeout = RestoreTimeoutBackoff::clear();
        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path();
        let root = config_dir.join("loops");
        std::fs::create_dir(&root).unwrap();
        for index in 0..8 {
            std::fs::write(
                root.join(format!("loop-{index}.wav")),
                b"invalid wav fixture",
            )
            .unwrap();
        }

        let mut settings = AppSettings::default();
        settings.library.loop_folders.push(root);
        let mut embed_calls = 0;
        let response = refresh_with_settings_using(config_dir, &settings, |_config_dir, chunk| {
            embed_calls += 1;
            (
                vec![None; chunk.len()],
                vec![None; chunk.len()],
                Some(crate::sound_embedding::SoundEmbeddingError {
                    code: "timeout".to_owned(),
                    message: "worker exceeded its test time limit".to_owned(),
                }),
            )
        })
        .unwrap();

        assert_eq!(response["total"], 8);
        assert_eq!(
            response["last_error"].as_str().unwrap().split(':').next(),
            Some("timeout")
        );
        assert_eq!(embed_calls, 1);
        let last_timeout = LAST_TIMEOUT.get().unwrap().lock().unwrap();
        assert!(
            last_timeout.is_some_and(|last| retry_cooldown_active(
                last,
                std::time::Duration::from_secs(300)
            ))
        );
    }

    #[test]
    fn embedding_index_retries_missing_vectors_and_rebuilds_changed_files_or_spaces() {
        let embedding = test_embedding();
        let mut item = IndexedLoop {
            entry: LoopEntry {
                id: "loop:1".to_owned(),
                name: "Loop".to_owned(),
                path: "/tmp/loop.wav".to_owned(),
                folder: "/tmp".to_owned(),
                tags: vec![],
            },
            size: 128,
            modified_ns: 10,
            embedding: Some(embedding.clone()),
            analysis: Value::Null,
            embedding_failure: None,
        };
        let space = crate::sound_embedding::SoundEmbeddingSpace::from(&embedding);
        assert!(!needs_embedding_refresh(&item, 128, 10, Some(&space)));
        assert!(needs_embedding_refresh(&item, 129, 10, Some(&space)));
        assert!(needs_embedding_refresh(&item, 128, 11, Some(&space)));
        item.embedding = None;
        assert!(needs_embedding_refresh(&item, 128, 10, Some(&space)));
        item.embedding_failure = Some(EmbeddingFailureCache {
            code: "invalid_input".to_owned(),
            space: space_key(&space),
            worker: 0,
        });
        // A rejection from an older worker generation is retried once.
        assert!(needs_embedding_refresh(&item, 128, 10, Some(&space)));
        item.embedding_failure.as_mut().unwrap().worker = EMBEDDING_WORKER_VERSION;
        assert!(!needs_embedding_refresh(&item, 128, 10, Some(&space)));
        assert!(needs_embedding_refresh(&item, 129, 10, Some(&space)));
        let other_space = crate::sound_embedding::SoundEmbeddingSpace {
            revision: "another-revision".to_owned(),
            ..space.clone()
        };
        assert!(needs_embedding_refresh(&item, 128, 10, Some(&other_space)));
    }

    #[test]
    fn changed_loop_stamp_is_not_current_for_search_or_inspection() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("loops");
        std::fs::create_dir(&root).unwrap();
        let path = root.join("loop.wav");
        std::fs::write(&path, b"first version").unwrap();
        let (size, modified_ns) = file_stamp(&path);
        let item = IndexedLoop {
            entry: LoopEntry {
                id: "loop:1".to_owned(),
                name: "Loop".to_owned(),
                path: path.to_string_lossy().into_owned(),
                folder: root.to_string_lossy().into_owned(),
                tags: vec![],
            },
            size,
            modified_ns,
            embedding: Some(test_embedding()),
            analysis: json!({"description":"old audio"}),
            embedding_failure: None,
        };
        let approved_roots = vec![root.canonicalize().unwrap()];
        assert!(is_approved_and_current(&item, &approved_roots));

        std::fs::write(&path, b"replacement audio with a different size").unwrap();
        assert!(!is_approved_and_current(&item, &approved_roots));
    }

    #[test]
    fn inspect_queues_refresh_only_for_approved_changed_files() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let _restore_retry = RestoreRetryDeadlines::clear();
        struct RestoreRefreshState {
            indexer_started: bool,
            refresh_requested: bool,
            indexing: bool,
        }
        impl Drop for RestoreRefreshState {
            fn drop(&mut self) {
                INDEXER_STARTED.store(self.indexer_started, Ordering::Release);
                REFRESH_REQUESTED.store(self.refresh_requested, Ordering::Release);
                INDEXING.store(self.indexing, Ordering::Release);
            }
        }
        let _restore_state = RestoreRefreshState {
            indexer_started: INDEXER_STARTED.swap(true, Ordering::AcqRel),
            refresh_requested: REFRESH_REQUESTED.swap(false, Ordering::AcqRel),
            indexing: INDEXING.swap(false, Ordering::AcqRel),
        };
        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path();
        let approved_root = config_dir.join("approved-loops");
        std::fs::create_dir(&approved_root).unwrap();
        let approved_file = approved_root.join("approved.wav");
        std::fs::write(&approved_file, b"original bytes").unwrap();
        let mut settings = AppSettings::default();
        settings.library.loop_folders.push(approved_root.clone());
        std::fs::write(
            config_dir.join("settings.json"),
            serde_json::to_vec(&settings).unwrap(),
        )
        .unwrap();
        let mut approved_entry = list_approved_library(&settings).remove(0);
        let (old_size, old_modified_ns) = file_stamp(&approved_file);
        std::fs::write(&approved_file, b"replacement bytes with new length").unwrap();
        write_index(
            &config_dir.join(INDEX_FILE),
            &LoopIndex {
                version: INDEX_VERSION,
                entries: vec![IndexedLoop {
                    entry: approved_entry.clone(),
                    size: old_size,
                    modified_ns: old_modified_ns,
                    embedding: None,
                    analysis: Value::Null,
                    embedding_failure: None,
                }],
                last_error: None,
            },
        )
        .unwrap();

        let error = inspect(config_dir, &approved_entry.id).unwrap_err();
        assert!(error.contains("retry inspection shortly"));
        assert!(REFRESH_REQUESTED.load(Ordering::Acquire));

        REFRESH_REQUESTED.store(false, Ordering::Release);
        let outside_root = config_dir.join("outside-loops");
        std::fs::create_dir(&outside_root).unwrap();
        let outside_file = outside_root.join("outside.wav");
        std::fs::write(&outside_file, b"outside replacement bytes").unwrap();
        approved_entry.id = "outside-loop".to_owned();
        approved_entry.path = outside_file.to_string_lossy().into_owned();
        approved_entry.folder = outside_root.to_string_lossy().into_owned();
        let (outside_size, outside_modified_ns) = file_stamp(&outside_file);
        write_index(
            &config_dir.join(INDEX_FILE),
            &LoopIndex {
                version: INDEX_VERSION,
                entries: vec![IndexedLoop {
                    entry: approved_entry,
                    size: outside_size.saturating_sub(1),
                    modified_ns: outside_modified_ns,
                    embedding: None,
                    analysis: Value::Null,
                    embedding_failure: None,
                }],
                last_error: None,
            },
        )
        .unwrap();

        assert!(inspect(config_dir, "outside-loop").is_err());
        assert!(!REFRESH_REQUESTED.load(Ordering::Acquire));
    }

    #[test]
    fn stable_loop_id_resolution_rechecks_approval_and_file_stamp() {
        let _guard = SEARCH_TEST_GUARD.lock().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path();
        let approved_root = config_dir.join("approved-loops");
        std::fs::create_dir(&approved_root).unwrap();
        let source = approved_root.join("loop.wav");
        std::fs::write(&source, b"approved loop bytes").unwrap();
        let mut settings = AppSettings::default();
        settings.library.loop_folders.push(approved_root.clone());
        std::fs::write(
            config_dir.join("settings.json"),
            serde_json::to_vec(&settings).unwrap(),
        )
        .unwrap();
        let entry = list_approved_library(&settings).remove(0);
        let (size, modified_ns) = file_stamp(&source);
        write_index(
            &config_dir.join(INDEX_FILE),
            &LoopIndex {
                version: INDEX_VERSION,
                entries: vec![IndexedLoop {
                    entry: entry.clone(),
                    size,
                    modified_ns,
                    embedding: None,
                    analysis: Value::Null,
                    embedding_failure: None,
                }],
                last_error: None,
            },
        )
        .unwrap();

        assert_eq!(
            approved_path_for_id(config_dir, &entry.id).unwrap(),
            source.canonicalize().unwrap()
        );
        std::fs::write(&source, b"changed loop contents").unwrap();
        assert!(approved_path_for_id(config_dir, &entry.id).is_err());
    }

    #[test]
    fn progress_snapshot_is_readable_before_the_full_index_finishes() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("loop-index.json");
        let entry = IndexedLoop {
            entry: LoopEntry {
                id: "loop:1".to_owned(),
                name: "Loop".to_owned(),
                path: "/tmp/loop.wav".to_owned(),
                folder: "/tmp".to_owned(),
                tags: vec![],
            },
            size: 128,
            modified_ns: 10,
            embedding: None,
            analysis: json!({"description":"warm bass", "musical": MusicalMetadata::unknown("fixture"), "acoustic_candidates": acoustic::unknown("fixture")}),
            embedding_failure: None,
        };
        let mut index = LoopIndex::default();
        publish_progress(&path, &mut index, std::slice::from_ref(&entry)).unwrap();
        assert_eq!(read_index(&path).entries.len(), 1);
        assert_eq!(
            read_index(&path).entries[0].analysis["description"],
            "warm bass"
        );
    }

    #[test]
    fn approved_root_check_uses_canonical_paths_and_rejects_symlink_escape() {
        let directory = tempfile::tempdir().unwrap();
        let approved = directory.path().join("approved");
        let outside = directory.path().join("outside.wav");
        std::fs::create_dir(&approved).unwrap();
        std::fs::write(approved.join("inside.wav"), b"wav").unwrap();
        std::fs::write(&outside, b"wav").unwrap();
        let root = approved.canonicalize().unwrap();
        assert!(is_approved_loop_path(
            &approved.join("inside.wav"),
            std::slice::from_ref(&root)
        ));
        assert!(!is_approved_loop_path(
            &outside,
            std::slice::from_ref(&root)
        ));
        let entries = approved_loop_entries(
            vec![
                LoopEntry {
                    id: "inside".to_owned(),
                    name: "inside".to_owned(),
                    path: approved.join("inside.wav").to_string_lossy().into_owned(),
                    folder: approved.to_string_lossy().into_owned(),
                    tags: vec![],
                },
                LoopEntry {
                    id: "outside".to_owned(),
                    name: "outside".to_owned(),
                    path: outside.to_string_lossy().into_owned(),
                    folder: approved.to_string_lossy().into_owned(),
                    tags: vec![],
                },
            ],
            std::slice::from_ref(&root),
        );
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            ["inside"]
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, approved.join("external-link.wav")).unwrap();
            assert!(!is_approved_loop_path(
                &approved.join("external-link.wav"),
                &[root]
            ));
            let symlink_entries = approved_loop_entries(
                vec![LoopEntry {
                    id: "symlink-escape".to_owned(),
                    name: "external-link".to_owned(),
                    path: approved
                        .join("external-link.wav")
                        .to_string_lossy()
                        .into_owned(),
                    folder: approved.to_string_lossy().into_owned(),
                    tags: vec![],
                }],
                &[approved.canonicalize().unwrap()],
            );
            assert!(symlink_entries.is_empty());
        }
    }
}
