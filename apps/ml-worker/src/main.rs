//! Process-isolated ONNX Runtime ML worker.

use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::time::Duration;

use float_ml::{
    EmbeddingInput, EmbeddingJob, EmbeddingOutput, EpDetectionMode, ExecutionProviderCandidate,
    WorkerCapabilities, WorkerRequest, WorkerResponse, embedding_cache_key, read_frame,
    static_capabilities, write_frame,
};
use ort::ep::{self, ExecutionProvider};
use ort::session::Session;
use ort::value::Tensor;

const FIXTURE_INPUT_SAMPLES: usize = 8;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    run_stdio_worker(env!("CARGO_PKG_VERSION"))?;
    Ok(())
}

struct WorkerState {
    worker_version: String,
    capabilities: WorkerCapabilities,
    sessions: HashMap<String, LoadedSession>,
    embedding_invocations: u64,
}

struct LoadedSession {
    session: Session,
    ep_id: String,
}

impl WorkerState {
    fn new(worker_version: &str) -> Self {
        let capabilities = runtime_capabilities(worker_version)
            .unwrap_or_else(|_| static_capabilities(worker_version));
        Self {
            worker_version: worker_version.to_owned(),
            capabilities,
            sessions: HashMap::new(),
            embedding_invocations: 0,
        }
    }

    fn capabilities(&self) -> WorkerCapabilities {
        let mut capabilities = self.capabilities.clone();
        capabilities.worker_version.clone_from(&self.worker_version);
        capabilities
    }

    fn embed(&mut self, job: EmbeddingJob) -> Result<EmbeddingOutput, String> {
        let input = load_embedding_input(&job.input)?;
        let session_key = session_key(&job);
        if !self.sessions.contains_key(&session_key) {
            let loaded = build_session_with_fallback(&job.model.model_path)?;
            self.sessions.insert(session_key.clone(), loaded);
        }
        let loaded = self
            .sessions
            .get_mut(&session_key)
            .ok_or_else(|| "embedding session cache did not retain loaded session".to_owned())?;

        let tensor =
            Tensor::from_array(([1_usize, FIXTURE_INPUT_SAMPLES], input.into_boxed_slice()))
                .map_err(|error| error.to_string())?;
        let outputs = loaded
            .session
            .run(ort::inputs![tensor])
            .map_err(|error| error.to_string())?;
        let output = &outputs[0];
        let (_, data) = output
            .try_extract_tensor::<f32>()
            .map_err(|error| error.to_string())?;
        self.embedding_invocations = self.embedding_invocations.saturating_add(1);
        let cache_key = embedding_cache_key(
            job.input.proxy_hash(),
            &job.model.model_id,
            &job.model.model_version,
            &loaded.ep_id,
        );
        Ok(EmbeddingOutput {
            vector: data.to_vec(),
            model_id: job.model.model_id,
            model_version: job.model.model_version,
            ep_id: loaded.ep_id.clone(),
            cache_key,
            cache_hit: false,
        })
    }
}

fn run_stdio_worker(worker_version: &str) -> Result<(), Box<dyn std::error::Error>> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    let mut state = WorkerState::new(worker_version);

    loop {
        let request = match read_frame::<WorkerRequest, _>(&mut reader) {
            Ok(request) => request,
            Err(float_ml::MlError::Io(error)) if error.kind() == ErrorKind::UnexpectedEof => break,
            Err(float_ml::MlError::Io(error)) if error.kind() == ErrorKind::Interrupted => {
                continue;
            }
            Err(error) => {
                write_frame(
                    &mut writer,
                    &WorkerResponse::Error {
                        id: None,
                        message: error.to_string(),
                    },
                )?;
                continue;
            }
        };

        match request {
            WorkerRequest::Handshake { protocol_version } => {
                if protocol_version == float_ml::IPC_PROTOCOL_VERSION {
                    write_frame(
                        &mut writer,
                        &WorkerResponse::Handshake {
                            capabilities: state.capabilities(),
                        },
                    )?;
                } else {
                    write_frame(
                        &mut writer,
                        &WorkerResponse::Error {
                            id: None,
                            message: format!("unsupported protocol version {protocol_version}"),
                        },
                    )?;
                }
            }
            WorkerRequest::NoOp { id } => {
                write_frame(&mut writer, &WorkerResponse::NoOpAck { id })?;
            }
            WorkerRequest::Echo { id, payload } => {
                write_frame(&mut writer, &WorkerResponse::Echo { id, payload })?;
            }
            WorkerRequest::Shutdown { id } => {
                write_frame(&mut writer, &WorkerResponse::ShutdownAck { id })?;
                break;
            }
            WorkerRequest::DebugCrash { .. } => {
                std::process::exit(86);
            }
            WorkerRequest::DebugSleep { id, millis } => {
                std::thread::sleep(Duration::from_millis(millis));
                write_frame(&mut writer, &WorkerResponse::NoOpAck { id })?;
            }
            WorkerRequest::Embed { id, job } => match state.embed(job) {
                Ok(output) => write_frame(&mut writer, &WorkerResponse::Embedding { id, output })?,
                Err(message) => write_frame(
                    &mut writer,
                    &WorkerResponse::Error {
                        id: Some(id),
                        message,
                    },
                )?,
            },
            WorkerRequest::DebugEmbeddingInvocationCount { id } => {
                write_frame(
                    &mut writer,
                    &WorkerResponse::DebugEmbeddingInvocationCount {
                        id,
                        count: state.embedding_invocations,
                    },
                )?;
            }
        }
    }

    Ok(())
}

fn runtime_capabilities(worker_version: &str) -> Result<WorkerCapabilities, String> {
    let os = std::env::consts::OS.to_owned();
    let mut providers = Vec::new();
    let mut planned_provider_order = Vec::new();

    if std::env::consts::OS == "macos" {
        planned_provider_order.push("CoreML".to_owned());
        let coreml = ep::CoreML::default();
        let available = coreml.is_available().map_err(|error| error.to_string())?;
        providers.push(ExecutionProviderCandidate {
            name: "CoreML".to_owned(),
            detected: available,
            detail: if available {
                "ONNX Runtime reports CoreMLExecutionProvider is available".to_owned()
            } else {
                "ONNX Runtime does not list CoreMLExecutionProvider; CPU fallback will be used"
                    .to_owned()
            },
        });
    }

    planned_provider_order.push("CPU".to_owned());
    let cpu = ep::CPU::default();
    providers.push(ExecutionProviderCandidate {
        name: "CPU".to_owned(),
        detected: cpu.is_available().map_err(|error| error.to_string())?,
        detail: "ONNX Runtime CPUExecutionProvider fallback".to_owned(),
    });

    let selected_execution_provider = providers
        .iter()
        .find(|provider| provider.detected)
        .map(|provider| provider.name.clone())
        .or_else(|| Some("CPU".to_owned()));

    Ok(WorkerCapabilities {
        worker_version: worker_version.to_owned(),
        protocol_version: float_ml::IPC_PROTOCOL_VERSION,
        os,
        execution_providers: providers,
        planned_provider_order,
        ep_detection: EpDetectionMode::RuntimeProbe,
        selected_execution_provider,
    })
}

fn build_session_with_fallback(model_path: &Path) -> Result<LoadedSession, String> {
    if std::env::consts::OS == "macos"
        && std::env::var_os("FLOAT_ML_WORKER_DEBUG_FAIL_ACCEL_EP").is_none()
    {
        match build_coreml_session(model_path) {
            Ok(session) => {
                return Ok(LoadedSession {
                    session,
                    ep_id: "CoreML".to_owned(),
                });
            }
            Err(_error) => {}
        }
    }

    let session = build_cpu_session(model_path)?;
    Ok(LoadedSession {
        session,
        ep_id: "CPU".to_owned(),
    })
}

fn build_coreml_session(model_path: &Path) -> Result<Session, String> {
    Session::builder()
        .map_err(|error| error.to_string())?
        .with_execution_providers([ep::CoreML::default().build().error_on_failure()])
        .map_err(|error| error.to_string())?
        .commit_from_file(model_path)
        .map_err(|error| error.to_string())
}

fn build_cpu_session(model_path: &Path) -> Result<Session, String> {
    Session::builder()
        .map_err(|error| error.to_string())?
        .with_execution_providers([ep::CPU::default().build().error_on_failure()])
        .map_err(|error| error.to_string())?
        .commit_from_file(model_path)
        .map_err(|error| error.to_string())
}

fn load_embedding_input(input: &EmbeddingInput) -> Result<Vec<f32>, String> {
    let mut samples = match input {
        EmbeddingInput::Pcm { samples, .. } => samples.clone(),
        EmbeddingInput::WavPath { path, .. } => read_wav_samples(path)?,
    };
    samples.resize(FIXTURE_INPUT_SAMPLES, 0.0);
    samples.truncate(FIXTURE_INPUT_SAMPLES);
    Ok(samples)
}

fn read_wav_samples(path: &Path) -> Result<Vec<f32>, String> {
    let mut reader = hound::WavReader::open(path).map_err(|error| error.to_string())?;
    let spec = reader.spec();
    match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string()),
        hound::SampleFormat::Int if spec.bits_per_sample <= 16 => reader
            .samples::<i16>()
            .map(|sample| sample.map(|value| f32::from(value) / f32::from(i16::MAX)))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string()),
        hound::SampleFormat::Int => reader
            .samples::<i32>()
            .map(|sample| sample.map(|value| value as f32 / i32::MAX as f32))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string()),
    }
}

fn session_key(job: &EmbeddingJob) -> String {
    format!(
        "{}\0{}\0{}",
        job.model.model_id,
        job.model.model_version,
        job.model.model_path.display()
    )
}
