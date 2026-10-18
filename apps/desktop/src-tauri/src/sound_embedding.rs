//! Local-only audio and text embeddings for sound-library search.
//!
//! These synchronous helpers must only run on a bounded background task, never
//! on the audio thread. The Python process is deliberately short-lived so model
//! initialization and inference cannot leak into RT callbacks.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

const EMBEDDING_DIMENSIONS: usize = 768;
const MAX_AUDIO_BATCH: usize = 4;
const SPACE_PROFILE: &str = "float-sound-search-v1";
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(180);
const WORKER_SOURCE: &str = include_str!("../../../../scripts/sound_embedding_worker.py");
static EMBEDDING_WORKER_GATE: OnceLock<Mutex<()>> = OnceLock::new();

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
    python: PathBuf,
    timeout: Duration,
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
}

/// Resolves the active audio-vector identity using the same settings as inference.
pub(crate) fn active_audio_space_for(
    config_dir: &Path,
) -> Result<SoundEmbeddingSpace, SoundEmbeddingError> {
    Ok(resolve_runtime(config_dir)?.space())
}

/// Embeds a local audio file using the cached EmbeddingGemma 2 model.
///
/// The caller must schedule this work away from real-time audio and apply its
/// own concurrency bound. Missing Python dependencies or a missing cached model
/// return a structured `not_available` error without network access.
pub(crate) fn embed_audio_for(
    config_dir: &Path,
    path: &Path,
) -> Result<SoundEmbedding, SoundEmbeddingError> {
    embed_audio_with_cancel(config_dir, path, None)
}

/// Embeds a bounded batch of local audio files with one model initialization.
pub(crate) fn embed_audio_batch_for(
    config_dir: &Path,
    paths: &[PathBuf],
) -> Result<Vec<SoundEmbedding>, SoundEmbeddingError> {
    if paths.is_empty() || paths.len() > MAX_AUDIO_BATCH {
        return Err(error(
            "invalid_input",
            "audio batch must contain 1 to 4 files",
        ));
    }
    let mut canonical = Vec::with_capacity(paths.len());
    for path in paths {
        if !path.is_file() {
            return Err(error("invalid_input", "audio file does not exist"));
        }
        canonical.push(
            path.canonicalize()
                .map_err(|_| error("invalid_input", "audio path cannot be resolved"))?,
        );
    }
    request_batch_for(
        config_dir,
        serde_json::json!({
            "operation": "embed_audio_batch",
            "paths": canonical.iter().map(|path| path.to_string_lossy()).collect::<Vec<_>>(),
        }),
    )
}

/// Embeds audio with cooperative child-process cancellation for background capture.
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
    if cancelled.is_some_and(|token| token.load(Ordering::Acquire)) {
        return Err(error("cancelled", "embedding request was cancelled"));
    }
    if !path.is_file() {
        return Err(error("invalid_input", "audio file does not exist"));
    }
    let path = path
        .canonicalize()
        .map_err(|_| error("invalid_input", "audio path cannot be resolved"))?;
    request_for_cancelable(
        config_dir,
        serde_json::json!({
            "operation": "embed_audio",
            "path": path.to_string_lossy().into_owned()
        }),
        cancelled,
    )
}

/// Embeds a natural-language retrieval query in the model's shared audio space.
///
/// The caller must schedule this work away from real-time audio and apply its
/// own concurrency bound.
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
    request_for(
        config_dir,
        serde_json::json!({ "operation": "embed_text", "text": text }),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeConfig {
    python: PathBuf,
    model_id: Option<String>,
    revision: Option<String>,
    timeout_seconds: Option<u64>,
}

fn request_for(
    config_dir: &Path,
    request: serde_json::Value,
) -> Result<SoundEmbedding, SoundEmbeddingError> {
    request_for_cancelable(config_dir, request, None)
}

fn request_for_cancelable(
    config_dir: &Path,
    request: serde_json::Value,
    cancelled: Option<&AtomicBool>,
) -> Result<SoundEmbedding, SoundEmbeddingError> {
    if cancelled.is_some_and(|token| token.load(Ordering::Acquire)) {
        return Err(error("cancelled", "embedding request was cancelled"));
    }
    let _worker_guard = acquire_worker_gate()?;
    let runtime = resolve_runtime(config_dir)?;
    let mut embeddings = request_with_timeout(
        request,
        runtime.python,
        runtime.model_id,
        runtime.revision,
        runtime.timeout,
        cancelled,
    )?;
    if embeddings.len() != 1 {
        return Err(error(
            "invalid_model_output",
            "embedding worker returned an unexpected vector count",
        ));
    }
    Ok(embeddings.remove(0))
}

fn request_batch_for(
    config_dir: &Path,
    request: serde_json::Value,
) -> Result<Vec<SoundEmbedding>, SoundEmbeddingError> {
    let _worker_guard = acquire_worker_gate()?;
    let runtime = resolve_runtime(config_dir)?;
    let embeddings = request_with_timeout(
        request,
        runtime.python,
        runtime.model_id,
        runtime.revision,
        runtime.timeout,
        None,
    )?;
    if embeddings.is_empty() || embeddings.len() > MAX_AUDIO_BATCH {
        return Err(error(
            "invalid_model_output",
            "embedding worker returned an unexpected vector count",
        ));
    }
    Ok(embeddings)
}

fn resolve_runtime(config_dir: &Path) -> Result<ResolvedRuntime, SoundEmbeddingError> {
    let runtime_config = load_runtime_config(config_dir)?;
    if let Some(config) = &runtime_config {
        validate_runtime_config(config)?;
    }
    let python = std::env::var_os("FLOAT_EMBEDDING_PYTHON")
        .map(PathBuf::from)
        .or_else(|| runtime_config.as_ref().map(|config| config.python.clone()))
        .unwrap_or_else(|| PathBuf::from("python3"));
    let env_timeout = std::env::var("FLOAT_EMBEDDING_TIMEOUT_SECS")
        .ok()
        .map(|value| value.parse::<u64>())
        .transpose()
        .map_err(|_| {
            error(
                "configuration_invalid",
                "embedding timeout override must be an integer",
            )
        })?;
    let timeout_seconds = env_timeout
        .or_else(|| {
            runtime_config
                .as_ref()
                .and_then(|config| config.timeout_seconds)
        })
        .unwrap_or(DEFAULT_TIMEOUT.as_secs());
    if !(1..=600).contains(&timeout_seconds) {
        return Err(error(
            "configuration_invalid",
            "embedding timeout must be between 1 and 600 seconds",
        ));
    }
    let timeout = Duration::from_secs(timeout_seconds);
    let model_id = std::env::var("FLOAT_EMBEDDINGGEMMA_MODEL")
        .ok()
        .or_else(|| {
            runtime_config
                .as_ref()
                .and_then(|config| config.model_id.clone())
        })
        .unwrap_or_else(|| "google/embeddinggemma-2".to_owned());
    let revision = std::env::var("FLOAT_EMBEDDINGGEMMA_REVISION")
        .ok()
        .or_else(|| {
            runtime_config
                .as_ref()
                .and_then(|config| config.revision.clone())
        })
        .unwrap_or_else(|| "914f7f89142e33e77833254d9c9b90c3cef7303b".to_owned());
    if model_id.trim().is_empty() || !is_immutable_revision(&revision) {
        return Err(error(
            "configuration_invalid",
            "embedding model id or revision override is invalid",
        ));
    }
    Ok(ResolvedRuntime {
        python,
        timeout,
        model_id,
        revision,
    })
}

fn acquire_worker_gate() -> Result<MutexGuard<'static, ()>, SoundEmbeddingError> {
    acquire_gate(EMBEDDING_WORKER_GATE.get_or_init(|| Mutex::new(())))
}

fn acquire_gate(gate: &Mutex<()>) -> Result<MutexGuard<'_, ()>, SoundEmbeddingError> {
    match gate.try_lock() {
        Ok(guard) => Ok(guard),
        Err(std::sync::TryLockError::WouldBlock) => {
            Err(error("busy", "another embedding request is running"))
        }
        Err(std::sync::TryLockError::Poisoned(_)) => Err(error(
            "worker_failed",
            "embedding worker gate is unavailable",
        )),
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

fn validate_runtime_config(config: &RuntimeConfig) -> Result<(), SoundEmbeddingError> {
    if !config.python.is_absolute()
        || config
            .timeout_seconds
            .is_some_and(|seconds| !(1..=600).contains(&seconds))
        || config
            .model_id
            .as_ref()
            .is_some_and(|model| model.trim().is_empty())
        || config
            .revision
            .as_ref()
            .is_some_and(|revision| !is_immutable_revision(revision))
    {
        return Err(error(
            "configuration_invalid",
            "embedding runtime settings have invalid values",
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

fn request_with_timeout(
    request: serde_json::Value,
    python: PathBuf,
    model_id: String,
    revision: String,
    timeout: Duration,
    cancelled: Option<&AtomicBool>,
) -> Result<Vec<SoundEmbedding>, SoundEmbeddingError> {
    if cancelled.is_some_and(|token| token.load(Ordering::Acquire)) {
        return Err(error("cancelled", "embedding request was cancelled"));
    }
    let serialized = serde_json::to_vec(&request)
        .map_err(|_| error("invalid_input", "embedding request could not be encoded"))?;
    let mut child = Command::new(python)
        .arg("-c")
        .arg(WORKER_SOURCE)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("HF_HUB_OFFLINE", "1")
        .env("TRANSFORMERS_OFFLINE", "1")
        .env("HF_HUB_DISABLE_TELEMETRY", "1")
        .env("FLOAT_EMBEDDINGGEMMA_MODEL", model_id)
        .env("FLOAT_EMBEDDINGGEMMA_REVISION", revision)
        .spawn()
        .map_err(|_| {
            error(
                "not_available",
                "configured Python interpreter could not be started",
            )
        })?;

    let stdout = child.stdout.take().ok_or_else(|| {
        let _ = child.kill();
        let _ = child.wait();
        error("worker_failed", "embedding worker output is unavailable")
    })?;
    let reader = thread::spawn(move || {
        let mut output = Vec::with_capacity(4096);
        let mut buffer = [0_u8; 4096];
        let mut oversized = false;
        let mut stream = stdout;
        loop {
            let count = stream.read(&mut buffer).map_err(|_| ())?;
            if count == 0 {
                break;
            }
            let remaining = MAX_RESPONSE_BYTES.saturating_sub(output.len());
            output.extend_from_slice(&buffer[..count.min(remaining)]);
            oversized |= count > remaining;
        }
        if oversized { Err(()) } else { Ok(output) }
    });

    if let Some(mut stdin) = child.stdin.take()
        && stdin.write_all(&serialized).is_err()
    {
        let _ = child.kill();
        let _ = child.wait();
        let _ = reader.join();
        return Err(error(
            "worker_failed",
            "embedding worker did not accept the request",
        ));
    }

    let started = Instant::now();
    let status = loop {
        if cancelled.is_some_and(|token| token.load(Ordering::Acquire)) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return Err(error("cancelled", "embedding request was cancelled"));
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < timeout => thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(error("timeout", "embedding worker exceeded its time limit"));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(error(
                    "worker_failed",
                    "embedding worker status could not be read",
                ));
            }
        }
    };
    let output = reader
        .join()
        .map_err(|_| error("worker_failed", "embedding worker output reader failed"))?
        .map_err(|_| {
            error(
                "invalid_model_output",
                "embedding worker response exceeded the size limit",
            )
        })?;
    if !status.success() {
        return Err(error(
            "worker_failed",
            "embedding worker exited unsuccessfully",
        ));
    }
    let envelope: WorkerResponse = serde_json::from_slice(&output)
        .map_err(|_| error("worker_failed", "embedding worker returned invalid JSON"))?;
    if !envelope.ok {
        return Err(envelope.error.unwrap_or_else(|| {
            error(
                "worker_failed",
                "embedding worker returned an unspecified error",
            )
        }));
    }
    let embeddings = envelope
        .embeddings
        .or_else(|| envelope.embedding.map(|embedding| vec![embedding]))
        .ok_or_else(|| {
            error(
                "invalid_model_output",
                "embedding worker omitted its vector",
            )
        })?;
    for embedding in &embeddings {
        embedding.validate()?;
    }
    Ok(embeddings)
}

#[derive(Deserialize)]
struct WorkerResponse {
    ok: bool,
    #[serde(default)]
    embedding: Option<SoundEmbedding>,
    #[serde(default)]
    embeddings: Option<Vec<SoundEmbedding>>,
    error: Option<SoundEmbeddingError>,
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
        std::fs::write(
            &path,
            r#"{"python":"/opt/embedding/bin/python","revision":"914f7f89142e33e77833254d9c9b90c3cef7303b","timeout_seconds":42}"#,
        )
        .unwrap();
        let config = load_runtime_config(directory.path()).unwrap().unwrap();
        assert_eq!(config.python, PathBuf::from("/opt/embedding/bin/python"));
        assert_eq!(config.timeout_seconds, Some(42));
        assert!(validate_runtime_config(&config).is_ok());
        std::fs::write(&path, r#"{"python":"python3","timeout_seconds":0}"#).unwrap();
        let invalid = load_runtime_config(directory.path()).unwrap().unwrap();
        assert_eq!(
            validate_runtime_config(&invalid).unwrap_err().code,
            "configuration_invalid"
        );
    }

    #[test]
    fn concurrent_embedding_is_reported_as_busy() {
        let gate = Mutex::new(());
        let _guard = acquire_gate(&gate).unwrap();
        assert_eq!(acquire_gate(&gate).unwrap_err().code, "busy");
    }

    #[cfg(unix)]
    #[test]
    fn timed_out_worker_is_killed_and_reaped() {
        let directory = tempfile::tempdir().unwrap();
        let pid_path = directory.path().join("worker.pid");
        let executable = directory.path().join("slow-python");
        let pid_literal = serde_json::to_string(&pid_path.to_string_lossy()).unwrap();
        std::fs::write(
            &executable,
            format!(
                "#!/usr/bin/env python3\nfrom pathlib import Path\nimport os, time\nPath({pid_literal}).write_text(str(os.getpid()))\nprint('ready', flush=True)\ntime.sleep(60)\n"
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();

        let result = request_with_timeout(
            serde_json::json!({ "operation": "embed_text", "text": "timeout test" }),
            executable,
            "google/embeddinggemma-2".into(),
            "914f7f89142e33e77833254d9c9b90c3cef7303b".into(),
            Duration::from_secs(2),
            None,
        );
        assert_eq!(result.unwrap_err().code, "timeout");
        let pid = std::fs::read_to_string(pid_path).unwrap();
        let alive = std::process::Command::new("kill")
            .args(["-0", pid.trim()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        assert!(!alive, "timed-out embedding worker must be reaped");
    }

    #[cfg(unix)]
    #[test]
    fn cancelled_worker_is_killed_and_reaped() {
        let directory = tempfile::tempdir().unwrap();
        let pid_path = directory.path().join("worker.pid");
        let executable = directory.path().join("slow-python");
        let pid_literal = serde_json::to_string(&pid_path.to_string_lossy()).unwrap();
        std::fs::write(
            &executable,
            format!(
                "#!/usr/bin/env python3\nfrom pathlib import Path\nimport os, time\nPath({pid_literal}).write_text(str(os.getpid()))\nprint('ready', flush=True)\ntime.sleep(60)\n"
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();

        let cancelled = std::sync::Arc::new(AtomicBool::new(false));
        let trigger = std::sync::Arc::clone(&cancelled);
        let pid_file = pid_path.clone();
        let cancel_thread = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !pid_file.exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            trigger.store(true, Ordering::Release);
        });
        let result = request_with_timeout(
            serde_json::json!({ "operation": "embed_text", "text": "cancel test" }),
            executable,
            "google/embeddinggemma-2".into(),
            "914f7f89142e33e77833254d9c9b90c3cef7303b".into(),
            Duration::from_secs(30),
            Some(&cancelled),
        );
        cancel_thread.join().unwrap();
        assert_eq!(result.unwrap_err().code, "cancelled");
        let pid = std::fs::read_to_string(pid_path).unwrap();
        let alive = std::process::Command::new("kill")
            .args(["-0", pid.trim()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        assert!(!alive, "cancelled embedding worker must be reaped");
    }
}
