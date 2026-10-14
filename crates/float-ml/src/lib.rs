//! Non-RT ML worker process supervision and IPC primitives.
//!
//! This crate deliberately has no dependency on `float-engine`. All process I/O,
//! heartbeat, and restart work is owned by Service/control code that opts into
//! this API; the audio callback path has no route to the worker.

#![deny(missing_docs)]

mod cache;
pub use cache::BoundedCache;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// IPC protocol version spoken by this crate and `apps/ml-worker`.
pub const IPC_PROTOCOL_VERSION: u32 = 1;

const MAX_FRAME_BYTES: u32 = 1024 * 1024;
const MAX_DIRECT_PCM_SAMPLES: usize = 32 * 1024;
const MAX_EMBEDDING_PCM_SAMPLES: usize = 32 * 1024 * 1024;
static TEMP_PCM_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Worker process health as observed by the non-RT supervisor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkerHealth {
    /// No request has required a child process yet.
    NotStarted,
    /// Child process is alive and responding before deadlines.
    Available,
    /// Child exited or failed an IPC/heartbeat operation.
    Crashed,
    /// Restart policy is exhausted; calls degrade without a worker.
    PermanentlyUnavailable,
    /// Shutdown was requested by the host.
    IntentionallyClosed,
}

/// One execution provider candidate reported by the worker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionProviderCandidate {
    /// Provider name, for example `CoreML`, `DirectML`, `CUDA`, or `CPU`.
    pub name: String,
    /// Whether this entry came from runtime probing or static platform declaration.
    pub detected: bool,
    /// Human-readable detail for reports and diagnostics.
    pub detail: String,
}

/// Capability payload returned by the worker handshake.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerCapabilities {
    /// Worker crate version.
    pub worker_version: String,
    /// IPC protocol version.
    pub protocol_version: u32,
    /// Operating system reported by the worker.
    pub os: String,
    /// Execution provider candidates in declared preference order.
    pub execution_providers: Vec<ExecutionProviderCandidate>,
    /// Planned provider order. This is only a declaration in task 0026.
    pub planned_provider_order: Vec<String>,
    /// Whether EP probing was performed dynamically.
    pub ep_detection: EpDetectionMode,
    /// Execution provider selected by the runtime probe for first-choice sessions.
    pub selected_execution_provider: Option<String>,
}

/// How worker capabilities were determined.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EpDetectionMode {
    /// Runtime provider probing was completed.
    RuntimeProbe,
    /// Static platform declaration was used; ONNX Runtime execution is not wired.
    StaticDeclaration,
}

/// Model identity and path used by a parameter inference job.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ParamModelSpec {
    /// Stable model family identifier, for example `audio-to-parameters`.
    pub model_id: String,
    /// Model version.
    pub model_version: String,
    /// ONNX model path used by the worker process.
    pub model_path: PathBuf,
}

/// Input payload for a parameter inference job.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParamInferenceJob {
    /// ONNX model identity and location.
    pub model: ParamModelSpec,
    /// Measured input features. The worker checks the length against the
    /// model's declared input width (18 for the legacy v1 model, 14 for
    /// mix-restore v2, ADR-0093).
    pub features: Vec<f32>,
}

/// Parameter inference output returned to non-RT callers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParamInferenceOutput {
    /// Fx parameters predicted by the model.
    pub parameters: Vec<f32>,
    /// Model identifier used for the inference.
    pub model_id: String,
    /// Model version used for the inference.
    pub model_version: String,
    /// Execution provider that produced this output.
    pub ep_id: String,
}

/// Model identity and path used by a refine inference job.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RefineModelSpec {
    /// Stable model family identifier, for example `refine-adjustment`.
    pub model_id: String,
    /// Model version.
    pub model_version: String,
    /// ONNX model path used by the worker process.
    pub model_path: PathBuf,
}

/// Input payload for a refine inference job.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RefineInferenceJob {
    /// ONNX model identity and location.
    pub model: RefineModelSpec,
    /// Measured input features (length must be 22).
    pub features: Vec<f32>,
}

/// Refine inference output returned to non-RT callers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RefineInferenceOutput {
    /// Fx parameter deltas predicted by the model (length 5).
    pub parameters: Vec<f32>,
    /// Model identifier used for the inference.
    pub model_id: String,
    /// Model version used for the inference.
    pub model_version: String,
    /// Execution provider that produced this output.
    pub ep_id: String,
}

/// Model identity and path used by an embedding inference job.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EmbeddingModelSpec {
    /// Stable model family identifier, for example `fixture-mean-pool`.
    pub model_id: String,
    /// Model version included in content-addressed cache keys.
    pub model_version: String,
    /// ONNX model path used by the worker process.
    pub model_path: PathBuf,
}

/// Input payload for an embedding inference job.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EmbeddingInput {
    /// Interleaved PCM samples supplied directly over IPC.
    Pcm {
        /// Interleaved floating point samples.
        samples: Vec<f32>,
        /// Sample rate in Hz.
        sample_rate_hz: u32,
        /// Channel count.
        channels: u16,
        /// Content hash of the proxy/audio content chosen by the caller.
        proxy_hash: String,
    },
    /// Worker-readable wav/proxy file path.
    WavPath {
        /// Path to a wav/proxy file.
        path: PathBuf,
        /// Content hash of the proxy/audio content chosen by the caller.
        proxy_hash: String,
    },
}

/// Audio payload for offline ML/DSP jobs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AudioInput {
    /// Interleaved PCM samples supplied directly over IPC.
    Pcm {
        /// Interleaved floating point samples.
        samples: Vec<f32>,
        /// Sample rate in Hz.
        sample_rate_hz: u32,
        /// Channel count.
        channels: u16,
    },
    /// Worker-readable wav/proxy file path.
    WavPath {
        /// Path to a wav/proxy file.
        path: PathBuf,
    },
}

/// Lightweight offline denoise implementation choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DenoiseMethod {
    /// Deterministic classical noise gate used to prove the worker job path.
    ClassicalNoiseGate,
}

/// Lightweight offline source separation implementation choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeparationMethod {
    /// Deterministic mid/side two-stem split for stereo material.
    MidSideTwoStem,
}

/// Complete offline denoise request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DenoiseJob {
    /// Audio input to process.
    pub input: AudioInput,
    /// Processing method. Real model-backed methods can be added later.
    pub method: DenoiseMethod,
}

/// Complete offline source separation request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeparationJob {
    /// Audio input to process.
    pub input: AudioInput,
    /// Processing method. Real model-backed methods can be added later.
    pub method: SeparationMethod,
}

/// Processed audio returned from an offline job.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProcessedAudio {
    /// Interleaved floating point samples.
    pub samples: Vec<f32>,
    /// Sample rate in Hz.
    pub sample_rate_hz: u32,
    /// Channel count.
    pub channels: u16,
}

/// One source-separation stem.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AudioStem {
    /// Stable stem label. Classical Mid/Side separation returns `mid` and `side`.
    pub name: String,
    /// Stem audio.
    pub audio: ProcessedAudio,
}

/// Denoise output returned to non-RT callers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DenoiseOutput {
    /// Processed audio.
    pub audio: ProcessedAudio,
    /// Method that produced the output.
    pub method: DenoiseMethod,
}

/// Source separation output returned to non-RT callers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SeparationOutput {
    /// Multiple output stems.
    pub stems: Vec<AudioStem>,
    /// Method that produced the output.
    pub method: SeparationMethod,
}

impl EmbeddingInput {
    /// Returns the proxy hash that participates in the embedding cache key.
    pub fn proxy_hash(&self) -> &str {
        match self {
            Self::Pcm { proxy_hash, .. } | Self::WavPath { proxy_hash, .. } => proxy_hash,
        }
    }
}

/// Complete embedding inference request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EmbeddingJob {
    /// ONNX model identity and location.
    pub model: EmbeddingModelSpec,
    /// Audio/proxy input.
    pub input: EmbeddingInput,
}

/// Embedding vector returned to non-RT callers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EmbeddingOutput {
    /// Embedding values produced by ONNX Runtime.
    pub vector: Vec<f32>,
    /// Model identifier used for the inference.
    pub model_id: String,
    /// Model version used for the inference.
    pub model_version: String,
    /// Execution provider that produced this output.
    pub ep_id: String,
    /// Content-addressed cache key for this output.
    pub cache_key: String,
    /// Whether this response came from the supervisor cache.
    pub cache_hit: bool,
}

/// Cache observability for tests and reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EmbeddingCacheStats {
    /// Number of cache entries retained by the supervisor.
    pub entries: usize,
    /// Number of embedding requests served from cache.
    pub hits: u64,
    /// Number of embedding requests that missed cache and reached the worker.
    pub misses: u64,
}

/// Requests sent from host to worker.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerRequest {
    /// Capability handshake.
    Handshake {
        /// Host IPC protocol version.
        protocol_version: u32,
    },
    /// Heartbeat/no-op request.
    NoOp {
        /// Correlation id.
        id: u64,
    },
    /// Echo request used to prove request/response transport.
    Echo {
        /// Correlation id.
        id: u64,
        /// Payload returned unchanged by the worker.
        payload: String,
    },
    /// Ask the worker to shut down gracefully over IPC.
    Shutdown {
        /// Correlation id.
        id: u64,
    },
    /// Test-only crash injection command. Not exposed to product APIs.
    DebugCrash {
        /// Correlation id.
        id: u64,
    },
    /// Test-only delay injection command. Not exposed to product APIs.
    DebugSleep {
        /// Correlation id.
        id: u64,
        /// Delay duration in milliseconds.
        millis: u64,
    },
    /// Run embedding inference. This is non-RT, asynchronous host-side work.
    Embed {
        /// Correlation id.
        id: u64,
        /// Embedding inference job.
        job: EmbeddingJob,
    },
    /// Run offline denoise. This is non-RT, asynchronous host-side work.
    Denoise {
        /// Correlation id.
        id: u64,
        /// Offline denoise job.
        job: DenoiseJob,
    },
    /// Run offline source separation. This is non-RT, asynchronous host-side work.
    Separate {
        /// Correlation id.
        id: u64,
        /// Offline separation job.
        job: SeparationJob,
    },
    /// Test-only embedding invocation counter.
    DebugEmbeddingInvocationCount {
        /// Correlation id.
        id: u64,
    },
    /// Run parameter inference.
    ParamInference {
        /// Correlation id.
        id: u64,
        /// Parameter inference job.
        job: ParamInferenceJob,
    },
    /// Run refine parameter inference.
    RefineInference {
        /// Correlation id.
        id: u64,
        /// Refine inference job.
        job: RefineInferenceJob,
    },
}

/// Responses sent from worker to host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerResponse {
    /// Capability handshake response.
    Handshake {
        /// Worker capabilities.
        capabilities: WorkerCapabilities,
    },
    /// No-op response.
    NoOpAck {
        /// Correlation id.
        id: u64,
    },
    /// Echo response.
    Echo {
        /// Correlation id.
        id: u64,
        /// Echoed payload.
        payload: String,
    },
    /// Shutdown acknowledgement.
    ShutdownAck {
        /// Correlation id.
        id: u64,
    },
    /// Error response.
    Error {
        /// Correlation id if available.
        id: Option<u64>,
        /// Worker-side message.
        message: String,
    },
    /// Embedding inference response.
    Embedding {
        /// Correlation id.
        id: u64,
        /// Embedding vector.
        output: EmbeddingOutput,
    },
    /// Denoise response.
    Denoise {
        /// Correlation id.
        id: u64,
        /// Processed audio output.
        output: DenoiseOutput,
    },
    /// Source separation response.
    Separation {
        /// Correlation id.
        id: u64,
        /// Stem output.
        output: SeparationOutput,
    },
    /// Test-only embedding invocation counter response.
    DebugEmbeddingInvocationCount {
        /// Correlation id.
        id: u64,
        /// Number of worker-side embedding computations.
        count: u64,
    },
    /// Parameter inference response.
    ParamInference {
        /// Correlation id.
        id: u64,
        /// Parameter inference output.
        output: ParamInferenceOutput,
    },
    /// Refine inference response.
    RefineInference {
        /// Correlation id.
        id: u64,
        /// Refine inference output.
        output: RefineInferenceOutput,
    },
}

/// ML worker lifecycle and IPC failures.
#[derive(Debug, Error)]
pub enum MlError {
    /// Child process I/O failed.
    #[error("ml-worker I/O failed: {0}")]
    Io(#[from] std::io::Error),
    /// JSON serialization failed.
    #[error("ml-worker JSON failed: {0}")]
    Json(#[from] serde_json::Error),
    /// The worker response was malformed or unexpected.
    #[error("ml-worker protocol error: {0}")]
    Protocol(String),
    /// The child did not answer before the configured deadline.
    #[error("ml-worker request timed out")]
    Timeout,
    /// The restart policy has moved the supervisor to permanent degradation.
    #[error("ml-worker is permanently unavailable")]
    PermanentlyUnavailable,
}

/// Restart policy for the non-RT worker supervisor.
#[derive(Clone, Debug)]
pub struct RestartPolicy {
    /// Maximum child process starts before permanent degradation.
    pub max_starts: usize,
    /// Backoff after a failed start or crashed request.
    pub backoff: Duration,
}

impl Default for RestartPolicy {
    fn default() -> Self {
        Self {
            max_starts: 3,
            backoff: Duration::from_millis(25),
        }
    }
}

/// Supervisor configuration.
#[derive(Clone, Debug)]
pub struct SupervisorConfig {
    /// Worker executable path.
    pub executable: PathBuf,
    /// Deadline for offline inference requests.
    pub request_timeout: Duration,
    /// Deadline for control requests such as heartbeat and echo.
    pub control_timeout: Duration,
    /// Grace period after SIGTERM before kill.
    pub shutdown_timeout: Duration,
    /// Restart policy.
    pub restart_policy: RestartPolicy,
    /// Environment variables passed to the child process.
    pub environment: Vec<(String, String)>,
}

impl SupervisorConfig {
    /// Creates a configuration for a worker executable.
    pub fn new(executable: impl AsRef<Path>) -> Self {
        Self {
            executable: executable.as_ref().to_path_buf(),
            // Offline jobs can process complete audio assets and invoke a
            // fixed-width model many times; control traffic remains short.
            request_timeout: Duration::from_secs(10 * 60),
            control_timeout: Duration::from_secs(2),
            shutdown_timeout: Duration::from_millis(500),
            restart_policy: RestartPolicy::default(),
            environment: Vec::new(),
        }
    }
}

/// Temporary worker-readable PCM WAV removed when an embedding request ends.
struct TempPcmWav {
    path: PathBuf,
}

impl TempPcmWav {
    fn create(samples: &[f32], sample_rate_hz: u32, channels: u16) -> Result<Self, MlError> {
        let channels_usize = usize::from(channels);
        if sample_rate_hz == 0
            || channels == 0
            || channels > u16::MAX / 4
            || samples.len() > MAX_EMBEDDING_PCM_SAMPLES
            || !samples.len().is_multiple_of(channels_usize)
            || samples.iter().any(|sample| !sample.is_finite())
        {
            return Err(MlError::Protocol(
                "embedding PCM is invalid or exceeds the 32 million sample limit".to_owned(),
            ));
        }
        let block_align = channels * 4;
        let byte_rate = sample_rate_hz
            .checked_mul(u32::from(block_align))
            .ok_or_else(|| {
                MlError::Protocol("embedding PCM sample rate is too large".to_owned())
            })?;
        let data_bytes = u32::try_from(
            samples
                .len()
                .checked_mul(4)
                .ok_or_else(|| MlError::Protocol("embedding PCM length overflow".to_owned()))?,
        )
        .map_err(|_| MlError::Protocol("embedding PCM exceeds WAV size limit".to_owned()))?;
        let riff_bytes = data_bytes
            .checked_add(36)
            .ok_or_else(|| MlError::Protocol("embedding PCM exceeds WAV size limit".to_owned()))?;

        let mut selected = None;
        for _ in 0..8 {
            let sequence = TEMP_PCM_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "float-ml-embedding-{}-{sequence}.wav",
                std::process::id()
            ));
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            match options.open(&path) {
                Ok(file) => {
                    selected = Some((path, file));
                    break;
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(MlError::Io(error)),
            }
        }
        let (path, file) = selected.ok_or_else(|| {
            MlError::Protocol("could not allocate a temporary embedding audio file".to_owned())
        })?;
        let result = (|| {
            let mut writer = BufWriter::new(file);
            writer.write_all(b"RIFF")?;
            writer.write_all(&riff_bytes.to_le_bytes())?;
            writer.write_all(b"WAVEfmt ")?;
            writer.write_all(&16_u32.to_le_bytes())?;
            writer.write_all(&3_u16.to_le_bytes())?; // IEEE float.
            writer.write_all(&channels.to_le_bytes())?;
            writer.write_all(&sample_rate_hz.to_le_bytes())?;
            writer.write_all(&byte_rate.to_le_bytes())?;
            writer.write_all(&block_align.to_le_bytes())?;
            writer.write_all(&32_u16.to_le_bytes())?;
            writer.write_all(b"data")?;
            writer.write_all(&data_bytes.to_le_bytes())?;
            for sample in samples {
                writer.write_all(&sample.to_le_bytes())?;
            }
            writer.flush()?;
            Ok::<(), std::io::Error>(())
        })();
        if let Err(error) = result {
            let _ = std::fs::remove_file(&path);
            return Err(MlError::Io(error));
        }
        Ok(Self { path })
    }
}

impl Drop for TempPcmWav {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Non-RT supervisor for the ML worker child process.
pub struct MlWorkerSupervisor {
    config: SupervisorConfig,
    session: Option<ChildSession>,
    health: WorkerHealth,
    start_count: usize,
    last_capabilities: Option<WorkerCapabilities>,
    next_id: u64,
    embedding_cache: BoundedCache<String, EmbeddingOutput>,
    embedding_ep_by_model: BoundedCache<String, String>,
    embedding_cache_hits: u64,
    embedding_cache_misses: u64,
}

impl MlWorkerSupervisor {
    /// Creates a lazy supervisor. No child process is spawned until the first request.
    pub fn new(config: SupervisorConfig) -> Self {
        Self {
            config,
            session: None,
            health: WorkerHealth::NotStarted,
            start_count: 0,
            last_capabilities: None,
            next_id: 1,
            embedding_cache: BoundedCache::new(128, 16 * 1024 * 1024),
            embedding_ep_by_model: BoundedCache::new(128, 128 * 1024),
            embedding_cache_hits: 0,
            embedding_cache_misses: 0,
        }
    }

    /// Returns whether a child process currently exists.
    pub fn is_spawned(&self) -> bool {
        self.session.is_some()
    }

    /// Returns the last observed health state.
    pub fn health(&self) -> WorkerHealth {
        self.health
    }

    /// Returns the most recent capabilities received from a worker handshake.
    pub fn last_capabilities(&self) -> Option<&WorkerCapabilities> {
        self.last_capabilities.as_ref()
    }

    /// Lazily starts the child if needed and returns worker capabilities.
    pub fn get_capabilities(&mut self) -> Result<WorkerCapabilities, MlError> {
        self.ensure_running()?;
        self.last_capabilities
            .clone()
            .ok_or_else(|| MlError::Protocol("handshake did not return capabilities".to_owned()))
    }

    /// Sends a heartbeat no-op request to the worker.
    pub fn heartbeat(&mut self) -> Result<(), MlError> {
        let id = self.next_request_id();
        match self.request(WorkerRequest::NoOp { id })? {
            WorkerResponse::NoOpAck { id: response_id } if response_id == id => Ok(()),
            other => Err(MlError::Protocol(format!(
                "unexpected heartbeat response: {other:?}"
            ))),
        }
    }

    /// Sends an echo request through the worker IPC transport.
    pub fn echo(&mut self, payload: impl Into<String>) -> Result<String, MlError> {
        let id = self.next_request_id();
        match self.request(WorkerRequest::Echo {
            id,
            payload: payload.into(),
        })? {
            WorkerResponse::Echo {
                id: response_id,
                payload,
            } if response_id == id => Ok(payload),
            other => Err(MlError::Protocol(format!(
                "unexpected echo response: {other:?}"
            ))),
        }
    }

    /// Runs or retrieves a non-RT embedding inference result.
    ///
    /// The cache key is content-addressed as BLAKE3 over
    /// `proxy_hash + model_id + model_version + ep_id`. Embeddings live in the
    /// intentional non-deterministic ML domain: accelerator math and ORT kernels
    /// may differ by EP or version, so cache hits avoid recomputation but do not
    /// make bit identity a product contract. Retention is bounded to 128 entries
    /// and 16 MiB of vector and identity data, with least recently used eviction.
    pub fn embed(&mut self, job: EmbeddingJob) -> Result<EmbeddingOutput, MlError> {
        self.ensure_running()?;
        let ep_id = self.known_embedding_ep(&job);
        let cache_key = embedding_cache_key(
            job.input.proxy_hash(),
            &job.model.model_id,
            &job.model.model_version,
            &ep_id,
        );
        if let Some(output) = self.embedding_cache.get(&cache_key) {
            self.embedding_cache_hits = self.embedding_cache_hits.saturating_add(1);
            let mut output = output.clone();
            output.cache_hit = true;
            return Ok(output);
        }

        self.embedding_cache_misses = self.embedding_cache_misses.saturating_add(1);
        let temp_pcm = match &job.input {
            EmbeddingInput::Pcm {
                samples,
                sample_rate_hz,
                channels,
                ..
            } if samples.len() > MAX_DIRECT_PCM_SAMPLES => {
                Some(TempPcmWav::create(samples, *sample_rate_hz, *channels)?)
            }
            _ => None,
        };
        let request_job = if let Some(temp_pcm) = &temp_pcm {
            let EmbeddingInput::Pcm { proxy_hash, .. } = &job.input else {
                unreachable!("temporary PCM file only exists for PCM input")
            };
            EmbeddingJob {
                model: job.model.clone(),
                input: EmbeddingInput::WavPath {
                    path: temp_pcm.path.clone(),
                    proxy_hash: proxy_hash.clone(),
                },
            }
        } else {
            job.clone()
        };
        let id = self.next_request_id();
        match self.request(WorkerRequest::Embed {
            id,
            job: request_job,
        })? {
            WorkerResponse::Embedding {
                id: response_id,
                output,
            } if response_id == id => {
                self.embedding_ep_by_model.insert(
                    embedding_model_cache_id(&job.model),
                    output.ep_id.clone(),
                    output.ep_id.len() + embedding_model_cache_id(&job.model).len(),
                );
                self.embedding_cache.insert(
                    output.cache_key.clone(),
                    output.clone(),
                    output.vector.len().saturating_mul(4)
                        + output.cache_key.len()
                        + output.model_id.len()
                        + output.model_version.len()
                        + output.ep_id.len(),
                );
                Ok(output)
            }
            WorkerResponse::Error { message, .. } => Err(MlError::Protocol(message)),
            other => Err(MlError::Protocol(format!(
                "unexpected embedding response: {other:?}"
            ))),
        }
    }

    /// Runs parameter inference in the worker process.
    pub fn param_inference(
        &mut self,
        job: ParamInferenceJob,
    ) -> Result<ParamInferenceOutput, MlError> {
        self.ensure_running()?;
        let id = self.next_request_id();
        match self.request(WorkerRequest::ParamInference { id, job })? {
            WorkerResponse::ParamInference {
                id: response_id,
                output,
            } if response_id == id => Ok(output),
            WorkerResponse::Error { message, .. } => Err(MlError::Protocol(message)),
            other => Err(MlError::Protocol(format!(
                "unexpected param inference response: {other:?}"
            ))),
        }
    }

    /// Runs refine parameter inference in the worker process.
    pub fn refine_inference(
        &mut self,
        job: RefineInferenceJob,
    ) -> Result<RefineInferenceOutput, MlError> {
        self.ensure_running()?;
        let id = self.next_request_id();
        match self.request(WorkerRequest::RefineInference { id, job })? {
            WorkerResponse::RefineInference {
                id: response_id,
                output,
            } if response_id == id => Ok(output),
            WorkerResponse::Error { message, .. } => Err(MlError::Protocol(message)),
            other => Err(MlError::Protocol(format!(
                "unexpected refine inference response: {other:?}"
            ))),
        }
    }

    /// Runs a non-RT offline denoise job in the worker process.
    pub fn denoise(&mut self, job: DenoiseJob) -> Result<DenoiseOutput, MlError> {
        let id = self.next_request_id();
        match self.request(WorkerRequest::Denoise { id, job })? {
            WorkerResponse::Denoise {
                id: response_id,
                output,
            } if response_id == id => Ok(output),
            WorkerResponse::Error { message, .. } => Err(MlError::Protocol(message)),
            other => Err(MlError::Protocol(format!(
                "unexpected denoise response: {other:?}"
            ))),
        }
    }

    /// Runs a non-RT offline source separation job in the worker process.
    pub fn separate(&mut self, job: SeparationJob) -> Result<SeparationOutput, MlError> {
        let id = self.next_request_id();
        match self.request(WorkerRequest::Separate { id, job })? {
            WorkerResponse::Separation {
                id: response_id,
                output,
            } if response_id == id => Ok(output),
            WorkerResponse::Error { message, .. } => Err(MlError::Protocol(message)),
            other => Err(MlError::Protocol(format!(
                "unexpected separation response: {other:?}"
            ))),
        }
    }

    /// Returns embedding cache counters.
    pub fn embedding_cache_stats(&self) -> EmbeddingCacheStats {
        EmbeddingCacheStats {
            entries: self.embedding_cache.len(),
            hits: self.embedding_cache_hits,
            misses: self.embedding_cache_misses,
        }
    }

    /// Injects a crash command for supervisor tests.
    pub fn debug_crash_for_test(&mut self) -> Result<(), MlError> {
        let id = self.next_request_id();
        let result = self.request(WorkerRequest::DebugCrash { id });
        match result {
            Ok(_) => Err(MlError::Protocol(
                "debug crash unexpectedly returned a response".to_owned(),
            )),
            Err(error) => Err(error),
        }
    }

    /// Injects a worker-side sleep for timeout/degradation tests.
    pub fn debug_sleep_for_test(&mut self, millis: u64) -> Result<(), MlError> {
        let id = self.next_request_id();
        let result = self.request(WorkerRequest::DebugSleep { id, millis });
        match result {
            Ok(WorkerResponse::NoOpAck { id: response_id }) if response_id == id => Ok(()),
            Ok(other) => Err(MlError::Protocol(format!(
                "unexpected debug sleep response: {other:?}"
            ))),
            Err(error) => Err(error),
        }
    }

    /// Reads the worker-side embedding invocation counter for tests.
    pub fn debug_embedding_invocation_count_for_test(&mut self) -> Result<u64, MlError> {
        let id = self.next_request_id();
        match self.request(WorkerRequest::DebugEmbeddingInvocationCount { id })? {
            WorkerResponse::DebugEmbeddingInvocationCount {
                id: response_id,
                count,
            } if response_id == id => Ok(count),
            other => Err(MlError::Protocol(format!(
                "unexpected embedding invocation count response: {other:?}"
            ))),
        }
    }

    /// Polls child process state without sending IPC.
    pub fn poll_health(&mut self) -> WorkerHealth {
        if let Some(session) = &mut self.session {
            match session.child.try_wait() {
                Ok(Some(_)) | Err(_) => {
                    self.session = None;
                    if self.health != WorkerHealth::IntentionallyClosed {
                        self.health = WorkerHealth::Crashed;
                    }
                }
                Ok(None) => {
                    if self.health != WorkerHealth::IntentionallyClosed {
                        self.health = WorkerHealth::Available;
                    }
                }
            }
        }
        self.health
    }

    /// Gracefully shuts down the worker with SIGTERM, then kills after timeout.
    pub fn shutdown(&mut self) -> Result<(), MlError> {
        self.health = WorkerHealth::IntentionallyClosed;
        if let Some(mut session) = self.session.take() {
            terminate_child(&mut session.child)?;
            wait_or_kill(&mut session.child, self.config.shutdown_timeout)?;
            drop(session.stdin);
            let _ = session.reader.join();
        }
        Ok(())
    }

    fn request(&mut self, request: WorkerRequest) -> Result<WorkerResponse, MlError> {
        self.ensure_running()?;
        let response = self.send_once(request);
        match response {
            Ok(response) => Ok(response),
            Err(error) => {
                self.mark_crashed();
                Err(error)
            }
        }
    }

    fn send_once(&mut self, request: WorkerRequest) -> Result<WorkerResponse, MlError> {
        let timeout = request_deadline(&self.config, &request);
        let session = self
            .session
            .as_mut()
            .ok_or_else(|| MlError::Protocol("worker is not running".to_owned()))?;
        write_frame(&mut session.stdin, &request)?;
        match session.rx.recv_timeout(timeout) {
            Ok(Ok(response)) => Ok(response),
            Ok(Err(error)) => Err(error),
            Err(RecvTimeoutError::Timeout) => Err(MlError::Timeout),
            Err(RecvTimeoutError::Disconnected) => Err(MlError::Protocol(
                "worker stdout reader disconnected".to_owned(),
            )),
        }
    }

    fn ensure_running(&mut self) -> Result<(), MlError> {
        self.poll_health();
        if self.health == WorkerHealth::PermanentlyUnavailable {
            return Err(MlError::PermanentlyUnavailable);
        }
        if self.session.is_some() {
            return Ok(());
        }
        if self.start_count >= self.config.restart_policy.max_starts {
            self.health = WorkerHealth::PermanentlyUnavailable;
            return Err(MlError::PermanentlyUnavailable);
        }
        if self.start_count > 0 {
            std::thread::sleep(self.config.restart_policy.backoff);
        }
        self.start_count += 1;
        let mut session = ChildSession::spawn(&self.config.executable, &self.config.environment)?;
        write_frame(
            &mut session.stdin,
            &WorkerRequest::Handshake {
                protocol_version: IPC_PROTOCOL_VERSION,
            },
        )?;
        let handshake_timeout = self.config.control_timeout.min(Duration::from_secs(2));
        let capabilities = match session.rx.recv_timeout(handshake_timeout) {
            Ok(Ok(WorkerResponse::Handshake { capabilities })) => capabilities,
            Ok(Ok(other)) => {
                let _ = session.child.kill();
                return Err(MlError::Protocol(format!(
                    "unexpected handshake response: {other:?}"
                )));
            }
            Ok(Err(error)) => {
                let _ = session.child.kill();
                return Err(error);
            }
            Err(RecvTimeoutError::Timeout) => {
                let _ = session.child.kill();
                return Err(MlError::Timeout);
            }
            Err(RecvTimeoutError::Disconnected) => {
                let _ = session.child.kill();
                return Err(MlError::Protocol(
                    "worker stdout reader disconnected".to_owned(),
                ));
            }
        };
        if capabilities.protocol_version != IPC_PROTOCOL_VERSION {
            let _ = session.child.kill();
            return Err(MlError::Protocol(format!(
                "unsupported worker protocol {}",
                capabilities.protocol_version
            )));
        }
        self.last_capabilities = Some(capabilities);
        self.health = WorkerHealth::Available;
        self.session = Some(session);
        Ok(())
    }

    fn mark_crashed(&mut self) {
        if let Some(mut session) = self.session.take() {
            let _ = session.child.kill();
            let _ = session.child.wait();
            drop(session.stdin);
            let _ = session.reader.join();
        }
        if self.start_count >= self.config.restart_policy.max_starts {
            self.health = WorkerHealth::PermanentlyUnavailable;
        } else {
            self.health = WorkerHealth::Crashed;
        }
    }

    fn next_request_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    fn known_embedding_ep(&mut self, job: &EmbeddingJob) -> String {
        self.embedding_ep_by_model
            .get(&embedding_model_cache_id(&job.model))
            .cloned()
            .or_else(|| {
                self.last_capabilities
                    .as_ref()
                    .and_then(|capabilities| capabilities.selected_execution_provider.clone())
            })
            .unwrap_or_else(|| "CPU".to_owned())
    }
}

impl Drop for MlWorkerSupervisor {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

struct ChildSession {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Result<WorkerResponse, MlError>>,
    reader: JoinHandle<()>,
}

impl ChildSession {
    fn spawn(executable: &Path, environment: &[(String, String)]) -> Result<Self, MlError> {
        let mut command = Command::new(executable);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW: the GUI host has no console, so do not let the worker open one.
            command.creation_flags(0x0800_0000);
        }
        for (key, value) in environment {
            command.env(key, value);
        }
        let mut child = command.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| MlError::Protocol("worker stdin unavailable".to_owned()))?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| MlError::Protocol("worker stdout unavailable".to_owned()))?;
        let (tx, rx) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            loop {
                match read_frame::<WorkerResponse, _>(&mut stdout) {
                    Ok(response) => {
                        if tx.send(Ok(response)).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = tx.send(Err(error));
                        break;
                    }
                }
            }
        });
        Ok(Self {
            child,
            stdin,
            rx,
            reader,
        })
    }
}

/// Computes the content-addressed embedding cache key.
pub fn embedding_cache_key(
    proxy_hash: &str,
    model_id: &str,
    model_version: &str,
    ep_id: &str,
) -> String {
    let mut hasher = blake3::Hasher::new();
    for part in [proxy_hash, model_id, model_version, ep_id] {
        hasher.update(part.as_bytes());
        hasher.update(&[0]);
    }
    hasher.finalize().to_hex().to_string()
}

fn embedding_model_cache_id(model: &EmbeddingModelSpec) -> String {
    format!(
        "{}\0{}\0{}",
        model.model_id,
        model.model_version,
        model.model_path.display()
    )
}

/// Writes one length-prefixed JSON frame.
pub fn write_frame<T: Serialize, W: Write>(writer: &mut W, value: &T) -> Result<(), MlError> {
    let payload = serde_json::to_vec(value)?;
    let len = u32::try_from(payload.len())
        .map_err(|_| MlError::Protocol("frame exceeds u32 length".to_owned()))?;
    if len > MAX_FRAME_BYTES {
        return Err(MlError::Protocol("frame exceeds maximum length".to_owned()));
    }
    writer.write_all(&len.to_be_bytes())?;
    writer.write_all(&payload)?;
    writer.flush()?;
    Ok(())
}

/// Reads one length-prefixed JSON frame.
pub fn read_frame<T: for<'de> Deserialize<'de>, R: Read>(reader: &mut R) -> Result<T, MlError> {
    let mut len_bytes = [0_u8; 4];
    reader.read_exact(&mut len_bytes)?;
    let len = u32::from_be_bytes(len_bytes);
    if len > MAX_FRAME_BYTES {
        return Err(MlError::Protocol("frame exceeds maximum length".to_owned()));
    }
    let mut payload = vec![
        0_u8;
        usize::try_from(len).map_err(|_| MlError::Protocol(
            "frame length conversion failed".to_owned()
        ))?
    ];
    reader.read_exact(&mut payload)?;
    Ok(serde_json::from_slice(&payload)?)
}

/// Returns static EP candidates for the current OS without initializing ONNX Runtime.
pub fn static_capabilities(worker_version: impl Into<String>) -> WorkerCapabilities {
    let mut providers = Vec::new();
    let os = std::env::consts::OS.to_owned();
    match std::env::consts::OS {
        "macos" => {
            providers.push(ExecutionProviderCandidate {
                name: "CoreML".to_owned(),
                detected: false,
                detail: "static declaration for Apple Neural Engine/CoreML candidate".to_owned(),
            });
            providers.push(cpu_provider());
        }
        "windows" => {
            providers.push(ExecutionProviderCandidate {
                name: "DirectML".to_owned(),
                detected: false,
                detail: "static declaration for GPU/NPU-capable DirectML candidate".to_owned(),
            });
            providers.push(ExecutionProviderCandidate {
                name: "CUDA".to_owned(),
                detected: false,
                detail: "static declaration for CUDA GPU candidate".to_owned(),
            });
            providers.push(cpu_provider());
        }
        _ => providers.push(cpu_provider()),
    }
    let selected_execution_provider = providers.last().map(|provider| provider.name.clone());
    WorkerCapabilities {
        worker_version: worker_version.into(),
        protocol_version: IPC_PROTOCOL_VERSION,
        os,
        planned_provider_order: providers
            .iter()
            .map(|provider| provider.name.clone())
            .collect(),
        execution_providers: providers,
        ep_detection: EpDetectionMode::StaticDeclaration,
        selected_execution_provider,
    }
}

fn cpu_provider() -> ExecutionProviderCandidate {
    ExecutionProviderCandidate {
        name: "CPU".to_owned(),
        detected: false,
        detail: "static declaration; no ONNX Runtime EP probing in task 0026".to_owned(),
    }
}

#[cfg(unix)]
fn terminate_child(child: &mut Child) -> Result<(), MlError> {
    let status = Command::new("/bin/kill")
        .arg("-TERM")
        .arg(child.id().to_string())
        .status()?;
    if !status.success() {
        return Err(MlError::Protocol(format!(
            "SIGTERM command failed with status {status}"
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn terminate_child(child: &mut Child) -> Result<(), MlError> {
    child.kill()?;
    Ok(())
}

fn request_deadline(config: &SupervisorConfig, request: &WorkerRequest) -> Duration {
    match request {
        WorkerRequest::NoOp { .. } | WorkerRequest::Echo { .. } => config.control_timeout,
        _ => config.request_timeout,
    }
}

fn wait_or_kill(child: &mut Child, timeout: Duration) -> Result<(), MlError> {
    let deadline = Instant::now() + timeout;
    loop {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            child.kill()?;
            let _ = child.wait()?;
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_round_trips_length_prefixed_json() {
        let request = WorkerRequest::Echo {
            id: 42,
            payload: "phase4".to_owned(),
        };
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &request).unwrap();
        assert!(bytes.len() > 4);
        let decoded: WorkerRequest = read_frame(&mut bytes.as_slice()).unwrap();
        assert_eq!(decoded, request);
    }

    #[test]
    fn static_capabilities_keep_embedding_execution_out_of_scope() {
        let capabilities = static_capabilities("test");
        assert_eq!(capabilities.protocol_version, IPC_PROTOCOL_VERSION);
        assert_eq!(
            capabilities.ep_detection,
            EpDetectionMode::StaticDeclaration
        );
        assert!(
            capabilities
                .execution_providers
                .iter()
                .any(|provider| provider.name == "CPU")
        );
    }

    #[test]
    fn supervisor_is_lazy_until_first_request() {
        let supervisor = MlWorkerSupervisor::new(SupervisorConfig::new("unused-worker"));
        assert!(!supervisor.is_spawned());
        assert_eq!(supervisor.health(), WorkerHealth::NotStarted);
        assert!(supervisor.last_capabilities().is_none());
    }

    #[test]
    fn control_deadline_stays_short_while_offline_deadline_is_bounded_but_long() {
        let config = SupervisorConfig::new("unused-worker");
        assert_eq!(config.request_timeout, Duration::from_secs(10 * 60));
        assert_eq!(config.control_timeout, Duration::from_secs(2));
        assert_eq!(
            request_deadline(&config, &WorkerRequest::NoOp { id: 1 }),
            Duration::from_secs(2)
        );
        assert_eq!(
            request_deadline(
                &config,
                &WorkerRequest::Echo {
                    id: 1,
                    payload: "ping".to_owned(),
                }
            ),
            Duration::from_secs(2)
        );
        assert_eq!(
            request_deadline(
                &config,
                &WorkerRequest::Embed {
                    id: 1,
                    job: EmbeddingJob {
                        model: EmbeddingModelSpec {
                            model_id: "test".to_owned(),
                            model_version: "1".to_owned(),
                            model_path: PathBuf::from("model.onnx"),
                        },
                        input: EmbeddingInput::WavPath {
                            path: PathBuf::from("audio.wav"),
                            proxy_hash: "content".to_owned(),
                        },
                    },
                }
            ),
            Duration::from_secs(10 * 60)
        );
    }

    #[test]
    fn large_pcm_spill_uses_float_wav_and_removes_it_on_drop() {
        let samples = vec![0.0; 400_000];
        let temporary = TempPcmWav::create(&samples, 48_000, 2).unwrap();
        let path = temporary.path.clone();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(u16::from_le_bytes([bytes[20], bytes[21]]), 3);
        assert_eq!(u16::from_le_bytes([bytes[22], bytes[23]]), 2);
        assert_eq!(bytes.len(), 44 + samples.len() * 4);
        drop(temporary);
        assert!(!path.exists());
    }
}
