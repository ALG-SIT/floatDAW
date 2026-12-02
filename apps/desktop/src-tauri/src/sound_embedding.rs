//! Local-only audio and text embeddings for sound-library search.
//!
//! EmbeddingGemma 2 runs in this process through `float-sound-embedding` (candle,
//! Metal first, CPU fallback). These synchronous helpers must only run on a bounded
//! background task, never on the audio thread. The loaded model is shared by every
//! caller and released after it has been idle for a while.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use float_sound_embedding::preprocess::{self, PreparedAudio};
use float_sound_embedding::{DevicePreference, Embedder, EngineError};
use serde::{Deserialize, Serialize};

const EMBEDDING_DIMENSIONS: usize = 768;
/// Files per index batch. Each batch is decoded on worker threads while the
/// previous one runs on the GPU, and progress is published per batch.
pub(crate) const MAX_AUDIO_BATCH: usize = 16;
const SPACE_PROFILE: &str = "float-sound-search-v1";
// candle runs the safetensors checkpoint (Metal on macOS). Windows runs the ONNX export of the
// same model on DirectML, because candle has no GPU path there.
#[cfg(not(windows))]
pub(crate) const DEFAULT_MODEL_ID: &str = "google/embeddinggemma-2";
#[cfg(not(windows))]
pub(crate) const DEFAULT_REVISION: &str = "914f7f89142e33e77833254d9c9b90c3cef7303b";
#[cfg(windows)]
pub(crate) const DEFAULT_MODEL_ID: &str = "onnx-community/embeddinggemma-2-ONNX";
#[cfg(windows)]
pub(crate) const DEFAULT_REVISION: &str = "daa72c51243991dfcaf9f9137d2c573d8f7790c0";
/// The model (about 2.3 GB in f32 without the vision tower) is dropped after this
/// long without a request, so an idle DAW does not keep it resident.
const IDLE_UNLOAD: Duration = Duration::from_secs(120);
/// GPU copies of the model used for index batches (see `Embedder::ensure_gpu_streams`).
const INDEX_GPU_STREAMS: usize = 2;
static ENGINE: Mutex<Option<LoadedEngine>> = Mutex::new(None);
static IDLE_WATCHER_STARTED: AtomicBool = AtomicBool::new(false);
static LAST_EMBEDDING_DEVICE: Mutex<Option<String>> = Mutex::new(None);
/// Text queries waiting for the model. Index batches yield to them so a search
/// is answered between batches instead of after the whole library.
static QUERY_WAITERS: AtomicUsize = AtomicUsize::new(0);
const QUERY_GATE_WAIT: Duration = Duration::from_secs(60);
const BATCH_GATE_WAIT: Duration = Duration::from_secs(600);
const GATE_POLL: Duration = Duration::from_millis(5);
const MAX_CACHED_QUERIES: usize = 64;
/// Text vectors keyed by model id, revision, and query text.
type QueryCache = HashMap<(String, String, String), SoundEmbedding>;
static QUERY_CACHE: OnceLock<Mutex<QueryCache>> = OnceLock::new();

struct LoadedEngine {
    model_dir: PathBuf,
    preference: DevicePreference,
    embedder: Embedder,
    last_used: Instant,
}

/// A normalized sound or text vector with identity needed for safe comparison.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SoundEmbedding {
    /// Shared audio/text preprocessing profile used to define this vector space.
    pub space_profile: String,
    /// L2-normalized 768-dimensional vector.
    pub vector: Vec<f32>,
    /// Hugging Face model identifier.
    pub model_id: String,
    /// Immutable model revision used to create this vector.
    pub revision: String,
    /// Vector dimension.
    pub dimensions: usize,
    /// Normalization applied to the vector.
    pub normalization: String,
    /// Text task prompt, or `None` for audio.
    pub prompt: Option<String>,
    /// Audio preprocessing description, or `None` for text.
    pub preprocessing: Option<String>,
}

/// Structured failure from the optional local embedding capability.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SoundEmbeddingError {
    /// Stable category such as `not_available`, `invalid_input`, or `timeout`.
    pub code: String,
    /// Short actionable description without local paths or third-party traces.
    pub message: String,
}

impl std::fmt::Display for SoundEmbeddingError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for SoundEmbeddingError {}

impl SoundEmbedding {
    /// Reports whether two embeddings share a model space and normalization.
    pub(crate) fn same_space(&self, other: &Self) -> bool {
        SoundEmbeddingSpace::from(self) == SoundEmbeddingSpace::from(other)
    }

    pub(crate) fn matches_space(&self, space: &SoundEmbeddingSpace) -> bool {
        self.model_id == space.model_id
            && self.revision == space.revision
            && self.space_profile == space.profile
            && self.dimensions == space.dimensions
            && self.normalization == space.normalization
    }

    fn validate(&self) -> Result<(), SoundEmbeddingError> {
        if self.dimensions != EMBEDDING_DIMENSIONS
            || self.vector.len() != EMBEDDING_DIMENSIONS
            || self.normalization != "l2"
            || self.space_profile != SPACE_PROFILE
            || self.model_id.is_empty()
            || self.revision.is_empty()
            || self.vector.iter().any(|value| !value.is_finite())
        {
            return Err(error(
                "invalid_model_output",
                "model returned an invalid embedding",
            ));
        }
        let norm = self
            .vector
            .iter()
            .map(|value| f64::from(*value) * f64::from(*value))
            .sum::<f64>()
            .sqrt();
        if !norm.is_finite() || (norm - 1.0).abs() > 1e-3 {
            return Err(error(
                "invalid_model_output",
                "embedding is not L2-normalized",
            ));
        }
        Ok(())
    }
}

/// Identity shared by audio and text vectors created by the active runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SoundEmbeddingSpace {
    pub model_id: String,
    pub revision: String,
    pub profile: String,
    pub dimensions: usize,
    pub normalization: String,
}

impl From<&SoundEmbedding> for SoundEmbeddingSpace {
    fn from(embedding: &SoundEmbedding) -> Self {
        Self {
            model_id: embedding.model_id.clone(),
            revision: embedding.revision.clone(),
            profile: embedding.space_profile.clone(),
            dimensions: embedding.dimensions,
            normalization: embedding.normalization.clone(),
        }
    }
}

struct ResolvedRuntime {
    model_dir: Option<PathBuf>,
    preference: DevicePreference,
    model_id: String,
    revision: String,
}

impl ResolvedRuntime {
    fn space(&self) -> SoundEmbeddingSpace {
        SoundEmbeddingSpace {
            model_id: self.model_id.clone(),
            revision: self.revision.clone(),
            profile: SPACE_PROFILE.to_owned(),
            dimensions: EMBEDDING_DIMENSIONS,
            normalization: "l2".to_owned(),
        }
    }

    fn embedding(&self, vector: Vec<f32>, prompt: Option<&str>) -> SoundEmbedding {
        SoundEmbedding {
            space_profile: SPACE_PROFILE.to_owned(),
            vector,
            model_id: self.model_id.clone(),
            revision: self.revision.clone(),
            dimensions: EMBEDDING_DIMENSIONS,
            normalization: "l2".to_owned(),
            prompt: prompt.map(str::to_owned),
            preprocessing: prompt
                .is_none()
                .then(|| preprocess::PREPROCESSING_PROFILE.to_owned()),
        }
    }
}

/// Resolves the active audio-vector identity using the same settings as inference.
pub(crate) fn active_audio_space_for(
    config_dir: &Path,
) -> Result<SoundEmbeddingSpace, SoundEmbeddingError> {
    Ok(resolve_runtime(config_dir)?.space())
}

/// Embeds a local audio file using the local EmbeddingGemma 2 model.
///
/// The caller must schedule this work away from real-time audio. A missing
/// local model returns a structured `not_available` error without network access.
pub(crate) fn embed_audio_for(
    config_dir: &Path,
    path: &Path,
) -> Result<SoundEmbedding, SoundEmbeddingError> {
    embed_audio_with_cancel(config_dir, path, None)
}

/// Embeds audio, stopping before inference when background capture is cancelled.
pub(crate) fn embed_audio_cancellable_for(
    config_dir: &Path,
    path: &Path,
    cancelled: &AtomicBool,
) -> Result<SoundEmbedding, SoundEmbeddingError> {
    embed_audio_with_cancel(config_dir, path, Some(cancelled))
}

fn embed_audio_with_cancel(
    config_dir: &Path,
    path: &Path,
    cancelled: Option<&AtomicBool>,
) -> Result<SoundEmbedding, SoundEmbeddingError> {
    let is_cancelled = || cancelled.is_some_and(|token| token.load(Ordering::Acquire));
    if is_cancelled() {
        return Err(error("cancelled", "embedding request was cancelled"));
    }
    let prepared = prepare_audio(path)?;
    if is_cancelled() {
        return Err(error("cancelled", "embedding request was cancelled"));
    }
    let mut embeddings = embed_prepared_batch(config_dir, std::slice::from_ref(&prepared))?;
    embeddings.remove(0)
}

/// Decodes and preprocesses one audio file on the calling thread (CPU only).
///
/// Index refreshes call this from several threads at once while the model
/// embeds the previous batch.
pub(crate) fn prepare_audio(path: &Path) -> Result<PreparedAudio, SoundEmbeddingError> {
    if !path.is_file() {
        return Err(error("invalid_input", "audio file does not exist"));
    }
    preprocess::prepare_file(path).map_err(|failure| error("invalid_input", &failure.message()))
}

/// Embeds preprocessed files with the shared model, one vector per file.
///
/// The outer error stops the whole batch (model missing or failing on every
/// device); the inner result is per file. Batches wait while a search query is
/// queued.
pub(crate) fn embed_prepared_batch(
    config_dir: &Path,
    files: &[PreparedAudio],
) -> Result<Vec<Result<SoundEmbedding, SoundEmbeddingError>>, SoundEmbeddingError> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let runtime = resolve_runtime(config_dir)?;
    let mut engine = wait_for_worker_gate(BATCH_GATE_WAIT, true)?;
    let embedder = loaded_embedder(&mut engine, &runtime)?;
    // Index batches run on two GPU copies; a missing second copy only costs speed.
    let _ = embedder.ensure_gpu_streams(INDEX_GPU_STREAMS);
    let windows = files
        .iter()
        .flat_map(|file| file.segments.iter().map(Vec::as_slice))
        .collect::<Vec<_>>();
    match embedder.embed_audio(&windows) {
        Ok((vectors, device)) => {
            record_device(device.name());
            let mut offset = 0;
            Ok(files
                .iter()
                .map(|file| {
                    let count = file.segments.len();
                    let file_vectors = &vectors[offset..offset + count];
                    offset += count;
                    float_sound_embedding::engine::mean_of_windows(file_vectors)
                        .map(|vector| runtime.embedding(vector, None))
                        .map_err(engine_error)
                })
                .collect())
        }
        Err(failure) if files.len() > 1 => {
            // Isolate the file that fails instead of losing the whole batch.
            drop(failure);
            Ok(files
                .iter()
                .map(|file| {
                    let windows = file.segments.iter().map(Vec::as_slice).collect::<Vec<_>>();
                    let (vectors, device) = embedder.embed_audio(&windows).map_err(engine_error)?;
                    record_device(device.name());
                    float_sound_embedding::engine::mean_of_windows(&vectors)
                        .map(|vector| runtime.embedding(vector, None))
                        .map_err(engine_error)
                })
                .collect())
        }
        Err(failure) => Ok(vec![Err(engine_error(failure))]),
    }
}

/// Embeds a natural-language retrieval query in the model's shared audio space.
///
/// The caller must schedule this work away from real-time audio.
pub(crate) fn embed_text_for(
    config_dir: &Path,
    text: &str,
) -> Result<SoundEmbedding, SoundEmbeddingError> {
    if text.trim().is_empty() || text.chars().count() > 4096 {
        return Err(error(
            "invalid_input",
            "text must contain 1 to 4096 characters",
        ));
    }
    let runtime = resolve_runtime(config_dir)?;
    // Search re-runs the same query while the index grows; text vectors are
    // deterministic for one model revision, so reuse them.
    let key = (
        runtime.model_id.clone(),
        runtime.revision.clone(),
        text.to_owned(),
    );
    let cache = QUERY_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(cached) = cache.lock().ok().and_then(|cache| cache.get(&key).cloned()) {
        return Ok(cached);
    }
    let waiting = QueryWaiter::register();
    let mut engine = wait_for_worker_gate(QUERY_GATE_WAIT, false)?;
    drop(waiting);
    let embedder = loaded_embedder(&mut engine, &runtime)?;
    let (vector, device) = embedder.embed_query(text).map_err(engine_error)?;
    record_device(device.name());
    let embedding = runtime.embedding(vector, Some("Retrieval-query"));
    embedding.validate()?;
    if let Ok(mut cache) = cache.lock() {
        if cache.len() >= MAX_CACHED_QUERIES {
            cache.clear();
        }
        cache.insert(key, embedding.clone());
    }
    Ok(embedding)
}

/// Label prompts are background work: yield to queued user queries and never
/// hold a query-priority reservation. One short prompt per gate acquisition.
pub(crate) fn embed_label_text_for(
    config_dir: &Path,
    text: &str,
) -> Result<SoundEmbedding, SoundEmbeddingError> {
    let runtime = resolve_runtime(config_dir)?;
    let mut engine = wait_for_worker_gate(Duration::from_millis(250), true)?;
    let embedder = loaded_embedder(&mut engine, &runtime)?;
    let (vector, device) = embedder.embed_query(text).map_err(engine_error)?;
    record_device(device.name());
    let embedding = runtime.embedding(vector, Some("Retrieval-query"));
    embedding.validate()?;
    Ok(embedding)
}

struct QueryWaiter;

impl QueryWaiter {
    fn register() -> Self {
        QUERY_WAITERS.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for QueryWaiter {
    fn drop(&mut self) {
        QUERY_WAITERS.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeConfig {
    /// Directory holding `config.json`, `tokenizer.json`, and `model.safetensors` (or the
    /// ONNX export's `onnx/` graphs).
    /// Defaults to the revision's snapshot in the Hugging Face cache.
    model_dir: Option<PathBuf>,
    /// `auto` (GPU, then CPU) or `cpu`.
    device: Option<String>,
    model_id: Option<String>,
    revision: Option<String>,
    /// Interpreter of the former Python worker; accepted so existing files still load.
    #[serde(default)]
    #[allow(dead_code)]
    python: Option<PathBuf>,
    /// Former worker time limit; in-process inference has no subprocess to stop.
    #[serde(default)]
    #[allow(dead_code)]
    timeout_seconds: Option<u64>,
}

/// Device (`metal` or `cpu`) that served the most recent successful embedding.
pub(crate) fn last_embedding_device() -> Option<String> {
    LAST_EMBEDDING_DEVICE
        .lock()
        .ok()
        .and_then(|device| device.clone())
}

fn record_device(device: &str) {
    if let Ok(mut last) = LAST_EMBEDDING_DEVICE.lock() {
        *last = Some(device.to_owned());
    }
}

fn resolve_runtime(config_dir: &Path) -> Result<ResolvedRuntime, SoundEmbeddingError> {
    let runtime_config = load_runtime_config(config_dir)?;
    if let Some(config) = &runtime_config {
        validate_runtime_config(config)?;
    }
    let model_id = std::env::var("FLOAT_EMBEDDINGGEMMA_MODEL")
        .ok()
        .or_else(|| {
            runtime_config
                .as_ref()
                .and_then(|config| config.model_id.clone())
        })
        .unwrap_or_else(|| DEFAULT_MODEL_ID.to_owned());
    let revision = std::env::var("FLOAT_EMBEDDINGGEMMA_REVISION")
        .ok()
        .or_else(|| {
            runtime_config
                .as_ref()
                .and_then(|config| config.revision.clone())
        })
        .unwrap_or_else(|| DEFAULT_REVISION.to_owned());
    if model_id.trim().is_empty() || !is_immutable_revision(&revision) {
        return Err(error(
            "configuration_invalid",
            "embedding model id or revision override is invalid",
        ));
    }
    let preference = match std::env::var("FLOAT_EMBEDDING_DEVICE").ok().or_else(|| {
        runtime_config
            .as_ref()
            .and_then(|config| config.device.clone())
    }) {
        Some(device) if device == "cpu" => DevicePreference::Cpu,
        _ => DevicePreference::Auto,
    };
    let model_dir = std::env::var_os("FLOAT_EMBEDDING_MODEL_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            runtime_config
                .as_ref()
                .and_then(|config| config.model_dir.clone())
        });
    Ok(ResolvedRuntime {
        model_dir,
        preference,
        model_id,
        revision,
    })
}

/// Snapshot directory of `model_id` at `revision` in the local Hugging Face cache.
fn cached_model_dir(model_id: &str, revision: &str) -> Option<PathBuf> {
    // Unit tests stay hermetic: a developer's cached model must not turn
    // "model unavailable" tests into multi-gigabyte inference runs.
    if cfg!(test) {
        return None;
    }
    let directory = snapshot_dir(&hub_dir()?, model_id, revision);
    directory.is_dir().then_some(directory)
}

/// The local Hugging Face hub cache, where the model is looked up and downloaded to.
fn hub_dir() -> Option<PathBuf> {
    std::env::var_os("HF_HUB_CACHE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HF_HOME").map(|home| PathBuf::from(home).join("hub")))
        // Apps started from the Windows shell get no HOME, only USERPROFILE; home_dir covers both.
        .or_else(|| std::env::home_dir().map(|home| home.join(".cache").join("huggingface").join("hub")))
}

fn snapshot_dir(hub: &Path, model_id: &str, revision: &str) -> PathBuf {
    hub.join(format!("models--{}", model_id.replace('/', "--")))
        .join("snapshots")
        .join(revision)
}

/// Whether the model the runtime would load is present, and where a download goes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ModelLocation {
    Installed,
    /// The default model is missing; the app can download it into this snapshot directory.
    Missing {
        snapshot: PathBuf,
    },
    /// A configured model directory or model override that the app does not manage.
    Unmanaged,
}

pub(crate) fn model_location(config_dir: &Path) -> Result<ModelLocation, SoundEmbeddingError> {
    let runtime = resolve_runtime(config_dir)?;
    if let Some(model_dir) = runtime.model_dir {
        return Ok(if model_dir.is_dir() {
            ModelLocation::Installed
        } else {
            ModelLocation::Unmanaged
        });
    }
    if cached_model_dir(&runtime.model_id, &runtime.revision).is_some() {
        return Ok(ModelLocation::Installed);
    }
    if runtime.model_id != DEFAULT_MODEL_ID || runtime.revision != DEFAULT_REVISION {
        return Ok(ModelLocation::Unmanaged);
    }
    Ok(
        hub_dir().map_or(ModelLocation::Unmanaged, |hub| ModelLocation::Missing {
            snapshot: snapshot_dir(&hub, DEFAULT_MODEL_ID, DEFAULT_REVISION),
        }),
    )
}

/// Hugging Face repository and revision of the model the app downloads.
pub(crate) const fn default_model() -> (&'static str, &'static str) {
    (DEFAULT_MODEL_ID, DEFAULT_REVISION)
}

fn loaded_embedder<'a>(
    engine: &'a mut MutexGuard<'static, Option<LoadedEngine>>,
    runtime: &ResolvedRuntime,
) -> Result<&'a mut Embedder, SoundEmbeddingError> {
    let model_dir = runtime
        .model_dir
        .clone()
        .or_else(|| cached_model_dir(&runtime.model_id, &runtime.revision))
        .ok_or_else(|| {
            error(
                "not_available",
                "local EmbeddingGemma 2 model is not installed",
            )
        })?;
    let reusable = engine.as_ref().is_some_and(|loaded| {
        loaded.model_dir == model_dir && loaded.preference == runtime.preference
    });
    if !reusable {
        **engine = None;
        let embedder = Embedder::load(&model_dir, runtime.preference).map_err(engine_error)?;
        **engine = Some(LoadedEngine {
            model_dir,
            preference: runtime.preference,
            embedder,
            last_used: Instant::now(),
        });
        start_idle_watcher();
    }
    let loaded = engine.as_mut().expect("engine was loaded above");
    loaded.last_used = Instant::now();
    Ok(&mut loaded.embedder)
}

/// Releases the model once nobody has used it for [`IDLE_UNLOAD`].
fn start_idle_watcher() {
    if IDLE_WATCHER_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let spawned = thread::Builder::new()
        .name("float-embedding-idle".to_owned())
        .spawn(|| {
            loop {
                thread::sleep(Duration::from_secs(15));
                if let Ok(mut engine) = ENGINE.try_lock()
                    && engine
                        .as_ref()
                        .is_some_and(|loaded| loaded.last_used.elapsed() >= IDLE_UNLOAD)
                {
                    *engine = None;
                }
            }
        });
    if spawned.is_err() {
        IDLE_WATCHER_STARTED.store(false, Ordering::Release);
    }
}

fn engine_error(failure: EngineError) -> SoundEmbeddingError {
    match failure {
        EngineError::MissingModel(_) => error(
            "not_available",
            "local EmbeddingGemma 2 model files are incomplete",
        ),
        EngineError::Load(_) => error(
            "not_available",
            "local EmbeddingGemma 2 model could not be loaded",
        ),
        EngineError::Inference(_) => error("inference_failed", "embedding inference failed"),
        EngineError::InvalidOutput => error(
            "invalid_model_output",
            "model returned an invalid embedding",
        ),
        EngineError::InvalidInput(message) => error("invalid_input", message),
    }
}

fn validate_runtime_config(config: &RuntimeConfig) -> Result<(), SoundEmbeddingError> {
    if config
        .model_dir
        .as_ref()
        .is_some_and(|directory| !directory.is_absolute())
        || config
            .device
            .as_deref()
            .is_some_and(|device| !matches!(device, "auto" | "cpu"))
        || config
            .model_id
            .as_ref()
            .is_some_and(|model_id| model_id.trim().is_empty())
        || config
            .revision
            .as_ref()
            .is_some_and(|revision| !is_immutable_revision(revision))
    {
        return Err(error(
            "configuration_invalid",
            "embedding runtime configuration is invalid",
        ));
    }
    Ok(())
}

fn is_immutable_revision(revision: &str) -> bool {
    revision.len() == 40
        && revision
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Waits for the shared model. Index batches also wait while a text query is
/// queued; a still-blocked gate after `max_wait` reports `busy`.
fn wait_for_worker_gate(
    max_wait: Duration,
    yield_to_queries: bool,
) -> Result<MutexGuard<'static, Option<LoadedEngine>>, SoundEmbeddingError> {
    let started = Instant::now();
    loop {
        if !yield_to_queries || QUERY_WAITERS.load(Ordering::Acquire) == 0 {
            match acquire_gate(&ENGINE) {
                Err(busy) if busy.code == "busy" && started.elapsed() < max_wait => {}
                result => return result,
            }
        } else if started.elapsed() >= max_wait {
            return Err(error("busy", "another embedding request is running"));
        }
        thread::sleep(GATE_POLL);
    }
}

fn acquire_gate<T>(gate: &Mutex<T>) -> Result<MutexGuard<'_, T>, SoundEmbeddingError> {
    match gate.try_lock() {
        Ok(guard) => Ok(guard),
        Err(std::sync::TryLockError::WouldBlock) => {
            Err(error("busy", "another embedding request is running"))
        }
        // A panic inside inference leaves no partial state worth protecting.
        Err(std::sync::TryLockError::Poisoned(poisoned)) => Ok(poisoned.into_inner()),
    }
}

fn load_runtime_config(config_dir: &Path) -> Result<Option<RuntimeConfig>, SoundEmbeddingError> {
    let path = config_dir
        .join("sound-library")
        .join("embedding-runtime.json");
    if std::fs::metadata(&path).is_ok_and(|metadata| metadata.len() > 16 * 1024) {
        return Err(error(
            "configuration_invalid",
            "embedding runtime configuration is too large",
        ));
    }
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|_| {
            error(
                "configuration_invalid",
                "embedding runtime configuration is invalid",
            )
        }),
        Err(io_error) if io_error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(error(
            "configuration_unavailable",
            "embedding runtime configuration cannot be read",
        )),
    }
}

fn error(code: &str, message: &str) -> SoundEmbeddingError {
    SoundEmbeddingError {
        code: code.to_owned(),
        message: message.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn embedding(revision: &str, prompt: Option<&str>) -> SoundEmbedding {
        let mut vector = vec![0.0; EMBEDDING_DIMENSIONS];
        vector[0] = 1.0;
        SoundEmbedding {
            space_profile: SPACE_PROFILE.to_owned(),
            vector,
            model_id: "google/embeddinggemma-2".into(),
            revision: revision.into(),
            dimensions: EMBEDDING_DIMENSIONS,
            normalization: "l2".into(),
            prompt: prompt.map(str::to_owned),
            preprocessing: None,
        }
    }

    #[test]
    fn audio_and_query_share_space_across_input_metadata() {
        let audio = embedding("914f7f89142e33e77833254d9c9b90c3cef7303b", None);
        let query = embedding(
            "914f7f89142e33e77833254d9c9b90c3cef7303b",
            Some("Retrieval-query"),
        );
        assert!(audio.same_space(&query));
        assert!(query.validate().is_ok());
    }

    #[test]
    fn incompatible_revision_and_bad_vectors_are_rejected() {
        let audio = embedding("a", None);
        assert!(!audio.same_space(&embedding("b", Some("Retrieval-query"))));
        let mut invalid = audio;
        invalid.vector[0] = f32::NAN;
        assert_eq!(invalid.validate().unwrap_err().code, "invalid_model_output");
    }

    #[test]
    fn text_boundary_and_missing_audio_are_classified() {
        let directory = tempfile::tempdir().unwrap();
        assert_eq!(
            embed_text_for(directory.path(), " \n ").unwrap_err().code,
            "invalid_input"
        );
        assert_eq!(
            embed_audio_for(directory.path(), Path::new("/definitely/missing.wav"))
                .unwrap_err()
                .code,
            "invalid_input"
        );
    }

    #[test]
    fn runtime_settings_are_optional_but_validated() {
        let directory = tempfile::tempdir().unwrap();
        assert!(load_runtime_config(directory.path()).unwrap().is_none());
        let runtime_dir = directory.path().join("sound-library");
        std::fs::create_dir_all(&runtime_dir).unwrap();
        let path = runtime_dir.join("embedding-runtime.json");
        // Files written for the former Python worker keep loading.
        std::fs::write(
            &path,
            r#"{"python":"/opt/embedding/bin/python","revision":"914f7f89142e33e77833254d9c9b90c3cef7303b","timeout_seconds":42}"#,
        )
        .unwrap();
        let legacy = load_runtime_config(directory.path()).unwrap().unwrap();
        assert!(validate_runtime_config(&legacy).is_ok());
        // `/opt/...` has no drive prefix and is therefore not absolute on Windows.
        let model_dir = directory.path().join("models").join("embeddinggemma-2");
        std::fs::write(
            &path,
            serde_json::json!({"model_dir": model_dir, "device": "cpu"}).to_string(),
        )
        .unwrap();
        let config = load_runtime_config(directory.path()).unwrap().unwrap();
        assert_eq!(config.model_dir, Some(model_dir));
        assert!(validate_runtime_config(&config).is_ok());
        for invalid in [
            r#"{"model_dir":"relative/model"}"#,
            r#"{"device":"npu"}"#,
            r#"{"revision":"main"}"#,
        ] {
            std::fs::write(&path, invalid).unwrap();
            let config = load_runtime_config(directory.path()).unwrap().unwrap();
            assert_eq!(
                validate_runtime_config(&config).unwrap_err().code,
                "configuration_invalid",
                "{invalid}"
            );
        }
    }

    #[test]
    fn missing_local_model_is_not_available() {
        let directory = tempfile::tempdir().unwrap();
        let runtime_dir = directory.path().join("sound-library");
        std::fs::create_dir_all(&runtime_dir).unwrap();
        let model_dir = directory.path().join("no-model");
        std::fs::create_dir(&model_dir).unwrap();
        std::fs::write(
            runtime_dir.join("embedding-runtime.json"),
            serde_json::json!({"model_dir": model_dir}).to_string(),
        )
        .unwrap();
        assert_eq!(
            embed_text_for(directory.path(), "warm pad")
                .unwrap_err()
                .code,
            "not_available"
        );
    }

    #[test]
    fn concurrent_embedding_is_reported_as_busy() {
        let gate = Mutex::new(());
        let _guard = acquire_gate(&gate).unwrap();
        assert_eq!(acquire_gate(&gate).unwrap_err().code, "busy");
    }

    #[test]
    fn index_batches_yield_the_worker_to_queued_queries() {
        let waiting = QueryWaiter::register();
        let blocked = wait_for_worker_gate(Duration::from_millis(60), true);
        assert_eq!(
            blocked.err().map(|error| error.code).as_deref(),
            Some("busy")
        );
        // Other tests may hold the shared gate for a real worker run.
        let query = wait_for_worker_gate(Duration::from_secs(120), false).unwrap();
        drop(query);
        drop(waiting);
        assert!(wait_for_worker_gate(Duration::from_secs(120), true).is_ok());
    }
}
