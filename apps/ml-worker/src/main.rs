//! Process-isolated ONNX Runtime ML worker.

use std::collections::HashMap;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::time::Duration;

use float_ml::{
    AudioInput, AudioStem, DenoiseJob, DenoiseMethod, DenoiseOutput, EmbeddingInput, EmbeddingJob,
    EmbeddingOutput, EpDetectionMode, ExecutionProviderCandidate, ParamInferenceJob,
    ParamInferenceOutput, ProcessedAudio, RefineInferenceJob, RefineInferenceOutput, SeparationJob,
    SeparationMethod, SeparationOutput, WorkerCapabilities, WorkerRequest, WorkerResponse,
    embedding_cache_key, read_frame, static_capabilities, write_frame,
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

struct AudioBuffer {
    samples: Vec<f32>,
    sample_rate_hz: u32,
    channels: u16,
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

    fn param_inference(&mut self, job: ParamInferenceJob) -> Result<ParamInferenceOutput, String> {
        if job.features.len() != 18 {
            return Err(format!(
                "invalid feature dimension: expected 18, got {}",
                job.features.len()
            ));
        }

        let session_key = format!(
            "{}\0{}\0{}",
            job.model.model_id,
            job.model.model_version,
            job.model.model_path.display()
        );
        if !self.sessions.contains_key(&session_key) {
            let loaded = build_session_with_fallback(&job.model.model_path)?;
            self.sessions.insert(session_key.clone(), loaded);
        }
        let loaded = self.sessions.get_mut(&session_key).ok_or_else(|| {
            "param inference session cache did not retain loaded session".to_owned()
        })?;

        let tensor = Tensor::from_array(([1_usize, 18_usize], job.features.into_boxed_slice()))
            .map_err(|error| error.to_string())?;
        let outputs = loaded
            .session
            .run(ort::inputs![tensor])
            .map_err(|error| error.to_string())?;
        let output = &outputs[0];
        let (_, data) = output
            .try_extract_tensor::<f32>()
            .map_err(|error| error.to_string())?;

        Ok(ParamInferenceOutput {
            parameters: data.to_vec(),
            model_id: job.model.model_id,
            model_version: job.model.model_version,
            ep_id: loaded.ep_id.clone(),
        })
    }

    fn refine_inference(
        &mut self,
        job: RefineInferenceJob,
    ) -> Result<RefineInferenceOutput, String> {
        if job.features.len() != 22 {
            return Err(format!(
                "invalid feature dimension: expected 22, got {}",
                job.features.len()
            ));
        }

        let session_key = format!(
            "{}\0{}\0{}",
            job.model.model_id,
            job.model.model_version,
            job.model.model_path.display()
        );
        if !self.sessions.contains_key(&session_key) {
            let loaded = build_session_with_fallback(&job.model.model_path)?;
            self.sessions.insert(session_key.clone(), loaded);
        }
        let loaded = self.sessions.get_mut(&session_key).ok_or_else(|| {
            "refine inference session cache did not retain loaded session".to_owned()
        })?;

        let tensor = Tensor::from_array(([1_usize, 22_usize], job.features.into_boxed_slice()))
            .map_err(|error| error.to_string())?;
        let outputs = loaded
            .session
            .run(ort::inputs![tensor])
            .map_err(|error| error.to_string())?;
        let output = &outputs[0];
        let (_, data) = output
            .try_extract_tensor::<f32>()
            .map_err(|error| error.to_string())?;

        Ok(RefineInferenceOutput {
            parameters: data.to_vec(),
            model_id: job.model.model_id,
            model_version: job.model.model_version,
            ep_id: loaded.ep_id.clone(),
        })
    }

    fn denoise(&self, job: DenoiseJob) -> Result<DenoiseOutput, String> {
        let input = load_audio(&job.input)?;
        let samples = match job.method {
            DenoiseMethod::ClassicalNoiseGate => classical_noise_gate(&input),
        };
        Ok(DenoiseOutput {
            audio: ProcessedAudio {
                samples,
                sample_rate_hz: input.sample_rate_hz,
                channels: input.channels,
            },
            method: job.method,
        })
    }

    fn separate(&self, job: SeparationJob) -> Result<SeparationOutput, String> {
        let input = load_audio(&job.input)?;
        let stems = match job.method {
            SeparationMethod::MidSideTwoStem => mid_side_two_stem(&input),
        };
        Ok(SeparationOutput {
            stems,
            method: job.method,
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
                // A malformed JSON body is fully consumed, and `read_frame` drains the payload
                // of a rejected oversized length prefix, so both leave the stream aligned on
                // the next frame boundary. Any other I/O failure leaves the stream in an
                // unknown state, so stop instead of parsing payload bytes as length prefixes.
                if matches!(
                    error,
                    float_ml::MlError::Json(_) | float_ml::MlError::Protocol(_)
                ) {
                    continue;
                }
                break;
            }
        };

        let (id, response, stop) = match request {
            WorkerRequest::Handshake { protocol_version } => {
                let response = if protocol_version == float_ml::IPC_PROTOCOL_VERSION {
                    WorkerResponse::Handshake {
                        capabilities: state.capabilities(),
                    }
                } else {
                    WorkerResponse::Error {
                        id: None,
                        message: format!("unsupported protocol version {protocol_version}"),
                    }
                };
                (None, response, false)
            }
            WorkerRequest::NoOp { id } => (Some(id), WorkerResponse::NoOpAck { id }, false),
            WorkerRequest::Echo { id, payload } => {
                (Some(id), WorkerResponse::Echo { id, payload }, false)
            }
            WorkerRequest::Shutdown { id } => (Some(id), WorkerResponse::ShutdownAck { id }, true),
            WorkerRequest::DebugCrash { .. } => {
                std::process::exit(86);
            }
            WorkerRequest::DebugSleep { id, millis } => {
                std::thread::sleep(Duration::from_millis(millis));
                (Some(id), WorkerResponse::NoOpAck { id }, false)
            }
            WorkerRequest::Embed { id, job } => (
                Some(id),
                job_response(id, state.embed(job), |output| WorkerResponse::Embedding {
                    id,
                    output,
                }),
                false,
            ),
            WorkerRequest::Denoise { id, job } => (
                Some(id),
                job_response(id, state.denoise(job), |output| WorkerResponse::Denoise {
                    id,
                    output,
                }),
                false,
            ),
            WorkerRequest::Separate { id, job } => (
                Some(id),
                job_response(id, state.separate(job), |output| {
                    WorkerResponse::Separation { id, output }
                }),
                false,
            ),
            WorkerRequest::ParamInference { id, job } => (
                Some(id),
                job_response(id, state.param_inference(job), |output| {
                    WorkerResponse::ParamInference { id, output }
                }),
                false,
            ),
            WorkerRequest::RefineInference { id, job } => (
                Some(id),
                job_response(id, state.refine_inference(job), |output| {
                    WorkerResponse::RefineInference { id, output }
                }),
                false,
            ),
            WorkerRequest::DebugEmbeddingInvocationCount { id } => (
                Some(id),
                WorkerResponse::DebugEmbeddingInvocationCount {
                    id,
                    count: state.embedding_invocations,
                },
                false,
            ),
        };
        write_response(&mut writer, id, &response)?;
        if stop {
            break;
        }
    }

    Ok(())
}

fn job_response<T>(
    id: u64,
    result: Result<T, String>,
    wrap: impl FnOnce(T) -> WorkerResponse,
) -> WorkerResponse {
    match result {
        Ok(output) => wrap(output),
        Err(message) => WorkerResponse::Error {
            id: Some(id),
            message,
        },
    }
}

/// Writes one response frame, answering with a request-scoped error when the
/// response itself cannot be framed.
///
/// `write_frame` rejects payloads above the IPC frame limit before writing any
/// byte, so the stream is still aligned. Propagating that error would exit the
/// worker, which the supervisor counts as a crash and eventually as permanent
/// ML degradation, merely because one job (for example separation of a long
/// WAV file) produced a large result.
fn write_response<W: io::Write>(
    writer: &mut W,
    id: Option<u64>,
    response: &WorkerResponse,
) -> Result<(), float_ml::MlError> {
    match write_frame(writer, response) {
        Err(float_ml::MlError::Protocol(message)) => write_frame(
            writer,
            &WorkerResponse::Error {
                id,
                message: format!("response could not be sent: {message}"),
            },
        ),
        other => other,
    }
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

/// Builds a CoreML-backed session.
///
/// `ModelFormat::MLProgram` is chosen over ORT's default `NeuralNetwork`. The
/// legacy NeuralNetwork path runs Apple's deprecated `MLNeuralNetworkCompiler`,
/// which SIGBUSes inside `Espresso::inner_product_kernel_cpu::get_biases()` on
/// macOS 27.2 while compiling the MatMul+Add fusion that every model here uses.
/// A native crash is not something `build_session_with_fallback` can catch —
/// it kills the worker process, so the CPU fallback below never runs and the
/// supervisor degrades ML permanently instead. MLProgram compiles the same
/// graph without entering that compiler.
///
/// MLProgram needs macOS 13 or newer. On older systems the session fails to
/// build and the caller falls back to CPU, which is the pre-existing behaviour.
fn build_coreml_session(model_path: &Path) -> Result<Session, String> {
    Session::builder()
        .map_err(|error| error.to_string())?
        .with_execution_providers([ep::CoreML::default()
            .with_model_format(ep::coreml::ModelFormat::MLProgram)
            .build()
            .error_on_failure()])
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
        EmbeddingInput::WavPath { path, .. } => read_wav(path)?.samples,
    };
    samples.resize(FIXTURE_INPUT_SAMPLES, 0.0);
    samples.truncate(FIXTURE_INPUT_SAMPLES);
    Ok(samples)
}

fn load_audio(input: &AudioInput) -> Result<AudioBuffer, String> {
    match input {
        AudioInput::Pcm {
            samples,
            sample_rate_hz,
            channels,
        } => validate_audio(AudioBuffer {
            samples: samples.clone(),
            sample_rate_hz: *sample_rate_hz,
            channels: *channels,
        }),
        AudioInput::WavPath { path } => read_wav(path),
    }
}

fn read_wav(path: &Path) -> Result<AudioBuffer, String> {
    let mut reader = hound::WavReader::open(path).map_err(|error| error.to_string())?;
    let spec = reader.spec();
    let samples = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string()),
        hound::SampleFormat::Int => {
            // hound yields integer samples in their native range (for example
            // -2^23..2^23-1 for 24-bit), so full scale is 2^(bits-1), not the
            // container type's maximum.
            if !(1..=32).contains(&spec.bits_per_sample) {
                return Err(format!(
                    "unsupported integer WAV bit depth {}",
                    spec.bits_per_sample
                ));
            }
            let full_scale = (1_u64 << (spec.bits_per_sample - 1)) as f64;
            reader
                .samples::<i32>()
                .map(|sample| sample.map(|value| (f64::from(value) / full_scale) as f32))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| error.to_string())
        }
    }?;
    validate_audio(AudioBuffer {
        samples,
        sample_rate_hz: spec.sample_rate,
        channels: spec.channels,
    })
}

fn validate_audio(audio: AudioBuffer) -> Result<AudioBuffer, String> {
    if audio.channels == 0 {
        return Err("audio channel count must be greater than zero".to_owned());
    }
    if audio.sample_rate_hz == 0 {
        return Err("audio sample rate must be greater than zero".to_owned());
    }
    if !audio
        .samples
        .len()
        .is_multiple_of(usize::from(audio.channels))
    {
        return Err("interleaved sample count is not divisible by channel count".to_owned());
    }
    Ok(audio)
}

fn classical_noise_gate(input: &AudioBuffer) -> Vec<f32> {
    if input.samples.is_empty() {
        return Vec::new();
    }

    let channels = usize::from(input.channels);
    let frame_len = ((input.sample_rate_hz as usize / 100).max(1)) * channels;
    let mut frame_rms = input
        .samples
        .chunks(frame_len)
        .map(rms)
        .filter(|value| value.is_finite())
        .collect::<Vec<_>>();
    frame_rms.sort_by(f32::total_cmp);
    let noise_floor = frame_rms
        .get(frame_rms.len().saturating_sub(1) / 5)
        .copied()
        .unwrap_or(0.0);
    let threshold = (noise_floor * 2.5).max(0.0005);

    let mut output = Vec::with_capacity(input.samples.len());
    for frame in input.samples.chunks(frame_len) {
        let frame_gain = if rms(frame) < threshold { 0.25 } else { 1.0 };
        output.extend(
            frame
                .iter()
                .map(|sample| (sample * frame_gain).clamp(-1.0, 1.0)),
        );
    }
    output
}

fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let energy = samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32;
    energy.sqrt()
}

fn mid_side_two_stem(input: &AudioBuffer) -> Vec<AudioStem> {
    if input.channels == 2 {
        let mut vocal = Vec::with_capacity(input.samples.len());
        let mut accompaniment = Vec::with_capacity(input.samples.len());
        for frame in input.samples.as_chunks::<2>().0 {
            let left = frame[0];
            let right = frame[1];
            let mid = (left + right) * 0.5;
            let side_left = (left - right) * 0.5;
            let side_right = (right - left) * 0.5;
            vocal.extend([mid, mid]);
            accompaniment.extend([side_left, side_right]);
        }
        return vec![
            stem("vocal", vocal, input.sample_rate_hz, input.channels),
            stem(
                "accompaniment",
                accompaniment,
                input.sample_rate_hz,
                input.channels,
            ),
        ];
    }

    vec![
        stem(
            "vocal",
            input.samples.clone(),
            input.sample_rate_hz,
            input.channels,
        ),
        stem(
            "accompaniment",
            vec![0.0; input.samples.len()],
            input.sample_rate_hz,
            input.channels,
        ),
    ]
}

fn stem(name: &str, samples: Vec<f32>, sample_rate_hz: u32, channels: u16) -> AudioStem {
    AudioStem {
        name: name.to_owned(),
        audio: ProcessedAudio {
            samples,
            sample_rate_hz,
            channels,
        },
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
