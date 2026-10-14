//! Process-isolated ONNX Runtime ML worker.

use std::io::{self, ErrorKind, Read};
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

const MAX_LOADED_SESSIONS: usize = 8;
const MAX_CACHED_MODEL_BYTES: usize = 512 * 1024 * 1024;
const MAX_MODEL_BYTES: usize = 256 * 1024 * 1024;
const MAX_AUDIO_SAMPLES: usize = 32 * 1024 * 1024;
const MAX_EMBEDDING_WINDOWS: usize = 4096;
const MAX_EMBEDDING_OUTPUT_VALUES: usize = 32 * 1024;
const MAX_ONNX_PROTOBUF_FIELDS_PER_MESSAGE: usize = 65_536;
const MAX_ONNX_PROTOBUF_FIELDS_TOTAL: usize = 1_000_000;
const MAX_ONNX_PROTOBUF_DEPTH: usize = 64;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    run_stdio_worker(env!("CARGO_PKG_VERSION"))?;
    Ok(())
}

struct WorkerState {
    worker_version: String,
    capabilities: WorkerCapabilities,
    sessions: float_ml::BoundedCache<String, LoadedSession>,
    embedding_invocations: u64,
}

struct LoadedSession {
    session: Session,
    ep_id: String,
    model_bytes: usize,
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
            sessions: float_ml::BoundedCache::new(MAX_LOADED_SESSIONS, MAX_CACHED_MODEL_BYTES),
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
            let weight = loaded.model_bytes;
            self.sessions.insert(session_key.clone(), loaded, weight);
        }
        let loaded = self
            .sessions
            .get_mut(&session_key)
            .ok_or_else(|| "embedding session cache did not retain loaded session".to_owned())?;

        let input_shape = loaded
            .session
            .inputs()
            .first()
            .and_then(|input| input.dtype().tensor_shape());
        if loaded.session.inputs().len() != 1
            || !input_shape.is_some_and(|shape| shape.len() == 2 && (shape[0] == 1 || shape[0] < 0))
        {
            return Err(
                "embedding model must accept a single mono waveform tensor [1, samples]".to_owned(),
            );
        }
        validate_declared_embedding_output(&loaded.session)?;
        let width = declared_feature_width(&loaded.session).unwrap_or(input.len());
        if width == 0 {
            return Err("embedding input is empty".to_owned());
        }
        let window_count = checked_embedding_window_count(input.len(), width)?;
        // Fixed-width models process every window. Dynamic-width models see the full input.
        // Repeat the final valid sample and pool by real sample count. This
        // preserves constant signals while keeping a short tail proportional.
        let mut vector: Vec<f64> = Vec::new();
        for window in input.chunks(width).take(window_count) {
            let mut padded = window.to_vec();
            padded.resize(width, *window.last().expect("audio input is non-empty"));
            let tensor = Tensor::from_array(([1_usize, width], padded.into_boxed_slice()))
                .map_err(|error| error.to_string())?;
            let outputs = loaded
                .session
                .run(ort::inputs![tensor])
                .map_err(|error| error.to_string())?;
            let output = outputs
                .iter()
                .next()
                .ok_or_else(|| "embedding model has no output".to_owned())?
                .1;
            let (_, data) = output
                .try_extract_tensor::<f32>()
                .map_err(|error| error.to_string())?;
            validate_embedding_output_len(data.len())?;
            if vector.is_empty() {
                vector.resize(data.len(), 0.0);
            }
            if data.len() != vector.len()
                || data.is_empty()
                || data.iter().any(|value| !value.is_finite())
            {
                return Err("embedding model returned invalid output".to_owned());
            }
            for (sum, value) in vector.iter_mut().zip(data) {
                *sum += f64::from(*value) * window.len() as f64;
            }
        }
        let vector = vector
            .into_iter()
            .map(|value| (value / input.len() as f64) as f32)
            .collect();
        self.embedding_invocations = self.embedding_invocations.saturating_add(1);
        let cache_key = embedding_cache_key(
            job.input.proxy_hash(),
            &job.model.model_id,
            &job.model.model_version,
            &loaded.ep_id,
        );
        Ok(EmbeddingOutput {
            vector,
            model_id: job.model.model_id,
            model_version: job.model.model_version,
            ep_id: loaded.ep_id.clone(),
            cache_key,
            cache_hit: false,
        })
    }

    fn param_inference(&mut self, job: ParamInferenceJob) -> Result<ParamInferenceOutput, String> {
        if job.features.is_empty() {
            return Err("invalid feature dimension: empty feature vector".to_owned());
        }

        let session_key = format!(
            "{}\0{}\0{}",
            job.model.model_id,
            job.model.model_version,
            job.model.model_path.display()
        );
        if !self.sessions.contains_key(&session_key) {
            let loaded = build_session_with_fallback(&job.model.model_path)?;
            let weight = loaded.model_bytes;
            self.sessions.insert(session_key.clone(), loaded, weight);
        }
        let loaded = self.sessions.get_mut(&session_key).ok_or_else(|| {
            "param inference session cache did not retain loaded session".to_owned()
        })?;

        // The model file owns the feature contract (18 inputs for the legacy
        // v1 model, 14 for mix-restore v2), so check against its declared
        // input width instead of a hard-coded constant.
        let feature_count = job.features.len();
        if let Some(expected) = declared_feature_width(&loaded.session)
            && expected != feature_count
        {
            return Err(format!(
                "invalid feature dimension: model expects {expected}, got {feature_count}"
            ));
        }
        let tensor =
            Tensor::from_array(([1_usize, feature_count], job.features.into_boxed_slice()))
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
            let weight = loaded.model_bytes;
            self.sessions.insert(session_key.clone(), loaded, weight);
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
            WorkerRequest::Denoise { id, job } => match state.denoise(job) {
                Ok(output) => write_frame(&mut writer, &WorkerResponse::Denoise { id, output })?,
                Err(message) => write_frame(
                    &mut writer,
                    &WorkerResponse::Error {
                        id: Some(id),
                        message,
                    },
                )?,
            },
            WorkerRequest::Separate { id, job } => match state.separate(job) {
                Ok(output) => write_frame(&mut writer, &WorkerResponse::Separation { id, output })?,
                Err(message) => write_frame(
                    &mut writer,
                    &WorkerResponse::Error {
                        id: Some(id),
                        message,
                    },
                )?,
            },
            WorkerRequest::ParamInference { id, job } => match state.param_inference(job) {
                Ok(output) => {
                    write_frame(&mut writer, &WorkerResponse::ParamInference { id, output })?
                }
                Err(message) => write_frame(
                    &mut writer,
                    &WorkerResponse::Error {
                        id: Some(id),
                        message,
                    },
                )?,
            },
            WorkerRequest::RefineInference { id, job } => match state.refine_inference(job) {
                Ok(output) => {
                    write_frame(&mut writer, &WorkerResponse::RefineInference { id, output })?
                }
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

/// Width of the first input's last axis when the model declares it statically.
fn declared_feature_width(session: &Session) -> Option<usize> {
    let shape = session.inputs().first()?.dtype().tensor_shape()?;
    let width = *shape.last()?;
    usize::try_from(width).ok().filter(|width| *width > 0)
}

fn validate_declared_embedding_output(session: &Session) -> Result<(), String> {
    let Some(shape) = session
        .outputs()
        .first()
        .and_then(|output| output.dtype().tensor_shape())
    else {
        return Ok(());
    };
    validate_declared_embedding_output_shape(shape)
}

fn validate_declared_embedding_output_shape(shape: &[i64]) -> Result<(), String> {
    let mut values = 1_usize;
    for dimension in shape.iter() {
        // Dynamic axes contribute a minimum extent of one. Continue scanning
        // so a later static axis cannot bypass the pre-inference output bound.
        let minimum_dimension = if *dimension < 0 {
            1
        } else {
            usize::try_from(*dimension)
                .map_err(|_| "embedding output dimension exceeds supported size".to_owned())?
        };
        values = values
            .checked_mul(minimum_dimension)
            .ok_or_else(|| "embedding output dimension exceeds supported size".to_owned())?;
        validate_embedding_output_len(values)?;
    }
    Ok(())
}

fn validate_embedding_output_len(values: usize) -> Result<(), String> {
    if values == 0 || values > MAX_EMBEDDING_OUTPUT_VALUES {
        return Err(format!(
            "embedding output exceeds limit: {values} values (maximum {MAX_EMBEDDING_OUTPUT_VALUES})"
        ));
    }
    Ok(())
}

fn checked_embedding_window_count(input_len: usize, width: usize) -> Result<usize, String> {
    if input_len == 0 {
        return Err("embedding input is empty".to_owned());
    }
    if width == 0 {
        return Err("embedding workload rejected: model input width is zero".to_owned());
    }
    if width > MAX_AUDIO_SAMPLES {
        return Err(format!(
            "embedding workload rejected: model input width {width} exceeds {MAX_AUDIO_SAMPLES} samples"
        ));
    }
    let window_count = input_len.div_ceil(width);
    if window_count > MAX_EMBEDDING_WINDOWS {
        return Err(format!(
            "embedding workload rejected: {window_count} windows exceeds limit {MAX_EMBEDDING_WINDOWS}"
        ));
    }
    Ok(window_count)
}

#[derive(Clone, Copy)]
struct ProtoField<'a> {
    number: u32,
    wire: u8,
    bytes: Option<&'a [u8]>,
    varint: u64,
}

struct OnnxProtoValidator {
    remaining_fields: usize,
}

impl OnnxProtoValidator {
    fn new() -> Self {
        Self {
            remaining_fields: MAX_ONNX_PROTOBUF_FIELDS_TOTAL,
        }
    }

    fn fields<'a>(&mut self, bytes: &'a [u8]) -> Result<Vec<ProtoField<'a>>, String> {
        let mut fields = Vec::new();
        let mut cursor = 0;
        while cursor < bytes.len() {
            if fields.len() >= MAX_ONNX_PROTOBUF_FIELDS_PER_MESSAGE {
                return Err(
                    "ONNX protobuf validation limit exceeded: fields per message".to_owned(),
                );
            }
            if self.remaining_fields == 0 {
                return Err("ONNX protobuf validation limit exceeded: total fields".to_owned());
            }
            let tag = read_varint(bytes, &mut cursor)?;
            let number = u32::try_from(tag >> 3).map_err(|_| "invalid ONNX protobuf tag")?;
            let wire = (tag & 7) as u8;
            if number == 0 {
                return Err("invalid ONNX protobuf field number".to_owned());
            }
            let mut field = ProtoField {
                number,
                wire,
                bytes: None,
                varint: 0,
            };
            match wire {
                0 => field.varint = read_varint(bytes, &mut cursor)?,
                1 => {
                    cursor = cursor
                        .checked_add(8)
                        .filter(|end| *end <= bytes.len())
                        .ok_or_else(|| "truncated ONNX protobuf".to_owned())?
                }
                2 => {
                    let length = usize::try_from(read_varint(bytes, &mut cursor)?)
                        .map_err(|_| "invalid ONNX protobuf length")?;
                    let end = cursor
                        .checked_add(length)
                        .filter(|end| *end <= bytes.len())
                        .ok_or_else(|| "truncated ONNX protobuf".to_owned())?;
                    field.bytes = Some(&bytes[cursor..end]);
                    cursor = end;
                }
                5 => {
                    cursor = cursor
                        .checked_add(4)
                        .filter(|end| *end <= bytes.len())
                        .ok_or_else(|| "truncated ONNX protobuf".to_owned())?
                }
                _ => return Err("unsupported ONNX protobuf wire type".to_owned()),
            }
            self.remaining_fields -= 1;
            fields.push(field);
        }
        Ok(fields)
    }
}

fn read_varint(bytes: &[u8], cursor: &mut usize) -> Result<u64, String> {
    let mut value = 0_u64;
    for shift in (0..70).step_by(7) {
        let byte = *bytes
            .get(*cursor)
            .ok_or_else(|| "truncated ONNX protobuf".to_owned())?;
        *cursor += 1;
        if shift == 63 && byte > 1 {
            return Err("invalid ONNX protobuf varint".to_owned());
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err("invalid ONNX protobuf varint".to_owned())
}

fn external_tensor(bytes: &[u8], validator: &mut OnnxProtoValidator) -> Result<bool, String> {
    Ok(validator.fields(bytes)?.iter().any(|field| {
        (field.number == 13 && field.wire == 2)
            || (field.number == 14 && field.wire == 0 && field.varint == 1)
    }))
}

fn check_onnx_depth(depth: usize) -> Result<(), String> {
    if depth > MAX_ONNX_PROTOBUF_DEPTH {
        return Err("ONNX protobuf validation limit exceeded: nesting depth".to_owned());
    }
    Ok(())
}

fn external_sparse_tensor(
    bytes: &[u8],
    validator: &mut OnnxProtoValidator,
    depth: usize,
) -> Result<bool, String> {
    check_onnx_depth(depth)?;
    for field in validator.fields(bytes)? {
        if field.wire == 2 {
            if field.number == 1 && external_tensor(field.bytes.unwrap(), validator)? {
                return Ok(true);
            }
            if field.number == 2 && external_tensor(field.bytes.unwrap(), validator)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn external_attribute(
    bytes: &[u8],
    validator: &mut OnnxProtoValidator,
    depth: usize,
) -> Result<bool, String> {
    check_onnx_depth(depth)?;
    for field in validator.fields(bytes)? {
        let Some(value) = field.bytes else { continue };
        let found = match field.number {
            5 | 10 => external_tensor(value, validator)?,
            6 | 11 => external_graph(value, validator, depth + 1)?,
            22 | 23 => external_sparse_tensor(value, validator, depth + 1)?,
            _ => false,
        };
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

fn external_node(
    bytes: &[u8],
    validator: &mut OnnxProtoValidator,
    depth: usize,
) -> Result<bool, String> {
    check_onnx_depth(depth)?;
    for field in validator.fields(bytes)? {
        if field.number == 5
            && field.wire == 2
            && external_attribute(field.bytes.unwrap(), validator, depth + 1)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn external_function(
    bytes: &[u8],
    validator: &mut OnnxProtoValidator,
    depth: usize,
) -> Result<bool, String> {
    check_onnx_depth(depth)?;
    for field in validator.fields(bytes)? {
        if field.wire != 2 {
            continue;
        }
        let value = field.bytes.unwrap();
        let found = match field.number {
            7 => external_node(value, validator, depth + 1)?,
            11 => external_attribute(value, validator, depth + 1)?,
            _ => false,
        };
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

fn external_graph(
    bytes: &[u8],
    validator: &mut OnnxProtoValidator,
    depth: usize,
) -> Result<bool, String> {
    check_onnx_depth(depth)?;
    for field in validator.fields(bytes)? {
        if field.wire != 2 {
            continue;
        }
        let value = field.bytes.unwrap();
        let found = match field.number {
            1 => external_node(value, validator, depth + 1)?,
            5 => external_tensor(value, validator)?,
            15 => external_sparse_tensor(value, validator, depth + 1)?,
            _ => false,
        };
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Rejects ONNX external tensor data before ORT can load files outside the bounded model blob.
fn model_contains_external_data(model: &[u8]) -> Result<bool, String> {
    let mut validator = OnnxProtoValidator::new();
    for field in validator.fields(model)? {
        if field.wire != 2 {
            continue;
        }
        let value = field.bytes.unwrap();
        let found = match field.number {
            7 => external_graph(value, &mut validator, 1)?,
            25 => external_function(value, &mut validator, 1)?,
            20 => {
                let mut found = false;
                for entry in validator.fields(value)? {
                    if entry.wire == 2 && matches!(entry.number, 1 | 2) {
                        found |= external_graph(entry.bytes.unwrap(), &mut validator, 1)?;
                    }
                }
                found
            }
            _ => false,
        };
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

fn build_session_with_fallback(model_path: &Path) -> Result<LoadedSession, String> {
    let metadata = std::fs::metadata(model_path)
        .map_err(|_| "model file is unavailable".to_owned())?
        .len();
    if metadata == 0 || metadata > MAX_MODEL_BYTES as u64 {
        return Err("model file exceeds the 256 MiB limit or is empty".to_owned());
    }
    let file =
        std::fs::File::open(model_path).map_err(|_| "model file is unavailable".to_owned())?;
    let mut model = Vec::with_capacity(metadata as usize);
    file.take((MAX_MODEL_BYTES as u64) + 1)
        .read_to_end(&mut model)
        .map_err(|_| "model file is unavailable".to_owned())?;
    if model.is_empty() || model.len() > MAX_MODEL_BYTES {
        return Err("model file exceeds the 256 MiB limit or is empty".to_owned());
    }
    if model_contains_external_data(&model)? {
        return Err("ONNX models with external tensor data are not supported".to_owned());
    }
    let model_bytes = model.len();
    if std::env::consts::OS == "macos"
        && std::env::var_os("FLOAT_ML_WORKER_DEBUG_FAIL_ACCEL_EP").is_none()
    {
        match build_coreml_session(&model) {
            Ok(session) => {
                return Ok(LoadedSession {
                    session,
                    ep_id: "CoreML".to_owned(),
                    model_bytes,
                });
            }
            Err(_error) => {}
        }
    }

    let session = build_cpu_session(&model)?;
    Ok(LoadedSession {
        session,
        ep_id: "CPU".to_owned(),
        model_bytes,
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
fn build_coreml_session(model: &[u8]) -> Result<Session, String> {
    Session::builder()
        .map_err(|error| error.to_string())?
        .with_execution_providers([ep::CoreML::default()
            .with_model_format(ep::coreml::ModelFormat::MLProgram)
            .build()
            .error_on_failure()])
        .map_err(|error| error.to_string())?
        .commit_from_memory(model)
        .map_err(|error| error.to_string())
}

fn build_cpu_session(model: &[u8]) -> Result<Session, String> {
    Session::builder()
        .map_err(|error| error.to_string())?
        .with_execution_providers([ep::CPU::default().build().error_on_failure()])
        .map_err(|error| error.to_string())?
        .commit_from_memory(model)
        .map_err(|error| error.to_string())
}

fn load_embedding_input(input: &EmbeddingInput) -> Result<Vec<f32>, String> {
    let audio = match input {
        EmbeddingInput::Pcm {
            samples,
            sample_rate_hz,
            channels,
            ..
        } => validate_audio(AudioBuffer {
            samples: samples.clone(),
            sample_rate_hz: *sample_rate_hz,
            channels: *channels,
        })?,
        EmbeddingInput::WavPath { path, .. } => read_wav(path)?,
    };
    if audio.samples.is_empty() {
        return Err("embedding input is empty".to_owned());
    }
    // The audio embedding contract is mono waveform [batch, samples].
    Ok(audio
        .samples
        .chunks_exact(usize::from(audio.channels))
        .map(|frame| frame.iter().sum::<f32>() / f32::from(audio.channels))
        .collect())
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
    if reader.len() as usize > MAX_AUDIO_SAMPLES {
        return Err("decoded audio exceeds the 32 million sample limit".to_owned());
    }
    let integer_scale = 2.0_f32.powi(i32::from(spec.bits_per_sample) - 1);
    let samples = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string()),
        hound::SampleFormat::Int if spec.bits_per_sample <= 16 => reader
            .samples::<i16>()
            .map(|sample| sample.map(|value| f32::from(value) / integer_scale))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string()),
        hound::SampleFormat::Int => reader
            .samples::<i32>()
            .map(|sample| sample.map(|value| value as f32 / integer_scale))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string()),
    }?;
    validate_audio(AudioBuffer {
        samples,
        sample_rate_hz: spec.sample_rate,
        channels: spec.channels,
    })
}

fn validate_audio(audio: AudioBuffer) -> Result<AudioBuffer, String> {
    if audio.samples.len() > MAX_AUDIO_SAMPLES {
        return Err("decoded audio exceeds the 32 million sample limit".to_owned());
    }
    if audio.channels == 0 {
        return Err("audio channel count must be greater than zero".to_owned());
    }
    if audio.sample_rate_hz == 0 {
        return Err("audio sample rate must be greater than zero".to_owned());
    }
    if audio.samples.iter().any(|sample| !sample.is_finite()) {
        return Err("audio samples must be finite".to_owned());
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
            stem("mid", vocal, input.sample_rate_hz, input.channels),
            stem("side", accompaniment, input.sample_rate_hz, input.channels),
        ];
    }

    vec![
        stem(
            "mid",
            input.samples.clone(),
            input.sample_rate_hz,
            input.channels,
        ),
        stem(
            "side",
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

#[cfg(test)]
mod audio_input_tests {
    use super::*;
    #[test]
    fn embedding_input_uses_all_frames_and_validates_audio() {
        let input = EmbeddingInput::Pcm {
            samples: vec![1.0; 32],
            sample_rate_hz: 48_000,
            channels: 2,
            proxy_hash: "all".to_owned(),
        };
        assert_eq!(load_embedding_input(&input).unwrap(), vec![1.0; 16]);
        let invalid = EmbeddingInput::Pcm {
            samples: vec![f32::NAN],
            sample_rate_hz: 48_000,
            channels: 1,
            proxy_hash: "bad".to_owned(),
        };
        assert!(load_embedding_input(&invalid).is_err());
    }
    fn temporary_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "float-ml-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    #[test]
    fn oversized_model_is_rejected_before_runtime_load() {
        let path = temporary_path("oversized.onnx");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(MAX_MODEL_BYTES as u64 + 1).unwrap();
        let result = build_session_with_fallback(&path);
        std::fs::remove_file(path).unwrap();
        assert!(result.err().unwrap().contains("256 MiB"));
    }

    #[test]
    fn external_tensor_data_is_rejected_and_embedded_fixture_is_accepted() {
        fn varint(mut value: u64) -> Vec<u8> {
            let mut output = Vec::new();
            while value >= 0x80 {
                output.push((value as u8) | 0x80);
                value >>= 7;
            }
            output.push(value as u8);
            output
        }
        fn message_field(number: u8, value: &[u8]) -> Vec<u8> {
            let mut output = varint(u64::from(number) << 3 | 2);
            output.extend(varint(value.len() as u64));
            output.extend(value);
            output
        }
        fn enum_field(number: u8, value: u64) -> Vec<u8> {
            let mut output = varint(u64::from(number) << 3);
            output.extend(varint(value));
            output
        }

        let fixture = std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../crates/float-ml/tests/fixtures/tiny_embedding.onnx"),
        )
        .unwrap();
        assert!(!model_contains_external_data(&fixture).unwrap());

        let mut tensor = enum_field(14, 1); // TensorProto.data_location = EXTERNAL.
        tensor.extend(message_field(13, b"")); // TensorProto.external_data.
        let graph = message_field(5, &tensor); // GraphProto.initializer.
        let model = message_field(7, &graph); // ModelProto.graph.
        assert!(model_contains_external_data(&model).unwrap());

        let attribute = message_field(5, &tensor); // AttributeProto.t.
        let node = message_field(5, &attribute); // NodeProto.attribute.
        let function = message_field(7, &node); // FunctionProto.node.
        let model_function = message_field(25, &function); // ModelProto.functions.
        assert!(model_contains_external_data(&model_function).unwrap());
    }

    #[test]
    fn embedding_window_limits_reject_huge_widths_and_call_counts() {
        assert_eq!(checked_embedding_window_count(9, 8).unwrap(), 2);
        assert!(
            checked_embedding_window_count(1, MAX_AUDIO_SAMPLES + 1)
                .unwrap_err()
                .contains("input width")
        );
        assert!(
            checked_embedding_window_count(MAX_AUDIO_SAMPLES, 8)
                .unwrap_err()
                .contains("windows exceeds limit")
        );
    }

    #[test]
    fn embedding_output_dimension_is_bounded_before_accumulation() {
        assert!(validate_embedding_output_len(1).is_ok());
        assert!(validate_embedding_output_len(MAX_EMBEDDING_OUTPUT_VALUES).is_ok());
        assert!(
            validate_embedding_output_len(MAX_EMBEDDING_OUTPUT_VALUES + 1)
                .unwrap_err()
                .contains("embedding output exceeds limit")
        );
        assert!(validate_declared_embedding_output_shape(&[-1, 16]).is_ok());
        assert!(
            validate_declared_embedding_output_shape(&[-1, 100_000_000])
                .unwrap_err()
                .contains("embedding output exceeds limit")
        );
    }

    #[test]
    fn onnx_validator_bounds_field_allocations_and_nested_graph_depth() {
        let mut repeated_fields =
            Vec::with_capacity((MAX_ONNX_PROTOBUF_FIELDS_PER_MESSAGE + 1) * 2);
        for _ in 0..=MAX_ONNX_PROTOBUF_FIELDS_PER_MESSAGE {
            repeated_fields.extend([8, 0]); // field 1, varint 0
        }
        assert!(
            model_contains_external_data(&repeated_fields)
                .unwrap_err()
                .contains("fields per message")
        );

        fn message_field(number: u8, value: &[u8]) -> Vec<u8> {
            fn varint(mut value: u64) -> Vec<u8> {
                let mut output = Vec::new();
                while value >= 0x80 {
                    output.push((value as u8) | 0x80);
                    value >>= 7;
                }
                output.push(value as u8);
                output
            }
            let mut output = varint(u64::from(number) << 3 | 2);
            output.extend(varint(value.len() as u64));
            output.extend(value);
            output
        }

        let mut nested_graph = Vec::new();
        for _ in 0..=MAX_ONNX_PROTOBUF_DEPTH {
            let attribute = message_field(6, &nested_graph); // AttributeProto.g.
            let node = message_field(5, &attribute); // NodeProto.attribute.
            nested_graph = message_field(1, &node); // GraphProto.node.
        }
        let nested_model = message_field(7, &nested_graph); // ModelProto.graph.
        assert!(
            model_contains_external_data(&nested_model)
                .unwrap_err()
                .contains("nesting depth")
        );

        // Each FunctionProto remains below its per-message limit, while the
        // total number of fields across one model exceeds the shared budget.
        let mut function_with_many_names = Vec::new();
        for _ in 0..60_000 {
            function_with_many_names.extend(message_field(1, &[])); // FunctionProto.name.
        }
        let mut many_functions_model = Vec::new();
        for _ in 0..17 {
            many_functions_model.extend(message_field(25, &function_with_many_names));
            // ModelProto.functions.
        }
        assert!(
            model_contains_external_data(&many_functions_model)
                .unwrap_err()
                .contains("total fields")
        );
    }

    #[test]
    fn wav_integer_depth_preserves_audio_amplitude() {
        let path = temporary_path("24bit.wav");
        let mut writer = hound::WavWriter::create(
            &path,
            hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 24,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        writer.write_sample(4_194_304_i32).unwrap();
        writer.write_sample(-8_388_608_i32).unwrap();
        writer.finalize().unwrap();
        let audio = read_wav(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(audio.samples, vec![0.5, -1.0]);
    }

    #[test]
    fn mid_side_names_describe_the_transform_and_stems_reconstruct_input() {
        let audio = AudioBuffer {
            samples: vec![0.8, -0.2, 0.3, 0.7],
            sample_rate_hz: 48_000,
            channels: 2,
        };
        let stems = mid_side_two_stem(&audio);
        assert_eq!(stems[0].name, "mid");
        assert_eq!(stems[1].name, "side");
        for ((mid, side), source) in stems[0]
            .audio
            .samples
            .iter()
            .zip(&stems[1].audio.samples)
            .zip(audio.samples)
        {
            assert!((mid + side - source).abs() < 1e-6);
        }
    }
}
