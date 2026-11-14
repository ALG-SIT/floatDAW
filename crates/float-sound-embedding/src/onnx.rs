//! EmbeddingGemma 2 on ONNX Runtime, for GPUs candle cannot reach.
//!
//! Runs the `onnx-community/embeddinggemma-2-ONNX` export: `audio_encoder` turns log-mel
//! frames into audio soft tokens and `model` places them at their placeholders, runs the text
//! model and returns the pooled, normalized `sentence_embedding`. Preprocessing (mel features,
//! prompts, tokenization) is the same Rust code the candle path uses, so both produce the
//! reference vectors. On Windows the GPU is reached through DirectML, which covers NVIDIA,
//! AMD and Intel GPUs alike.

use std::collections::HashMap;
use std::path::Path;

use ort::ep;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use serde::Deserialize;
use tokenizers::Tokenizer;

use crate::engine::{ComputeDevice, DevicePreference, EngineError};
use crate::gemma::audio_features::{AudioFeatureExtractor, MAX_SAMPLES};
use crate::gemma::config::Config;

/// Graphs of the ONNX layout, relative to the model directory: `(audio encoder, text model)`.
/// The fp16 export halves the weights (and the GPU memory) and runs on DirectML; the CPU
/// prefers fp32, which it computes natively. Either works on both when the other is missing.
const FP16_GRAPHS: (&str, &str) = ("onnx/audio_encoder_fp16.onnx", "onnx/model_fp16.onnx");
const FP32_GRAPHS: (&str, &str) = ("onnx/audio_encoder.onnx", "onnx/model.onnx");
/// Width of the audio soft tokens passed between the two graphs.
const AUDIO_TOKEN_WIDTH: usize = 512;
/// Windows per forward pass of both graphs.
const AUDIO_BATCH: usize = 4;
/// Longest text query, in tokens. Queries are a few words; this only guards the attention.
const MAX_QUERY_TOKENS: usize = 512;

/// True when `model_dir` holds the ONNX export rather than the safetensors checkpoint.
pub(crate) fn is_onnx_layout(model_dir: &Path) -> bool {
    graphs(model_dir, ComputeDevice::Cpu).is_some()
}

/// The graphs `device` runs from `model_dir`, when both files of one precision exist.
fn graphs(model_dir: &Path, device: ComputeDevice) -> Option<(&'static str, &'static str)> {
    let order = match device {
        ComputeDevice::DirectMl => [FP16_GRAPHS, FP32_GRAPHS],
        _ => [FP32_GRAPHS, FP16_GRAPHS],
    };
    order
        .into_iter()
        .find(|(audio, text)| model_dir.join(audio).is_file() && model_dir.join(text).is_file())
}

#[derive(Deserialize)]
struct ProcessorConfig {
    #[serde(default = "default_extractor")]
    feature_extractor: AudioFeatureExtractor,
}

fn default_extractor() -> AudioFeatureExtractor {
    AudioFeatureExtractor::default()
}

#[derive(Deserialize, Default)]
struct SentenceTransformersConfig {
    #[serde(default)]
    prompts: HashMap<String, String>,
}

/// Tokenizer, prompts and audio features: everything before the graphs.
struct Preprocessor {
    tokenizer: Tokenizer,
    extractor: AudioFeatureExtractor,
    prompts: HashMap<String, String>,
    boa: String,
    eoa: String,
    audio: String,
    pad_token_id: u32,
}

impl Preprocessor {
    fn load(model_dir: &Path) -> Result<Self, EngineError> {
        let config: Config = read_json(&model_dir.join("config.json"))?;
        let processor: ProcessorConfig = read_json(&model_dir.join("processor_config.json"))?;
        let sentence_transformers: SentenceTransformersConfig =
            match model_dir.join("config_sentence_transformers.json") {
                path if path.is_file() => read_json(&path)?,
                _ => SentenceTransformersConfig::default(),
            };
        let tokenizer = Tokenizer::from_file(model_dir.join("tokenizer.json"))
            .map_err(|error| EngineError::Load(format!("tokenizer: {error}")))?;
        let token = |id: u32| {
            tokenizer
                .id_to_token(id)
                .ok_or_else(|| EngineError::Load(format!("the tokenizer has no token {id}")))
        };
        Ok(Self {
            boa: token(config.boa_token_id)?,
            eoa: token(config.eoa_token_id)?,
            audio: token(config.audio_token_id)?,
            pad_token_id: config.text_config.pad_token_id,
            extractor: processor.feature_extractor,
            prompts: sentence_transformers.prompts,
            tokenizer,
        })
    }

    fn ids(&self, text: &str) -> Result<Vec<i64>, EngineError> {
        Ok(self
            .tokenizer
            .encode(text, true)
            .map_err(|error| EngineError::Inference(format!("tokenizer: {error}")))?
            .get_ids()
            .iter()
            .map(|&id| i64::from(id))
            .collect())
    }

    /// Token ids of an audio window: its placeholders between begin and end of audio.
    fn audio_ids(&self, samples: usize) -> Result<(Vec<i64>, usize), EngineError> {
        let tokens = self.extractor.num_soft_tokens(samples);
        if tokens == 0 {
            return Err(EngineError::InvalidInput("the audio window is too short"));
        }
        let text = format!("{}{}{}", self.boa, self.audio.repeat(tokens), self.eoa);
        Ok((self.ids(&text)?, tokens))
    }

    fn query_ids(&self, text: &str, prompt: &str) -> Result<Vec<i64>, EngineError> {
        let prompt = self
            .prompts
            .get(prompt)
            .ok_or_else(|| EngineError::Load(format!("the model has no {prompt:?} prompt")))?;
        let mut ids = self.ids(&format!("{prompt}{text}"))?;
        ids.truncate(MAX_QUERY_TOKENS);
        Ok(ids)
    }
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, EngineError> {
    let bytes = std::fs::read(path)
        .map_err(|error| EngineError::MissingModel(format!("{}: {error}", path.display())))?;
    serde_json::from_slice(&bytes)
        .map_err(|error| EngineError::Load(format!("{}: {error}", path.display())))
}

struct Sessions {
    device: ComputeDevice,
    audio: Session,
    text: Session,
}

fn sessions(model_dir: &Path, device: ComputeDevice) -> Result<Sessions, EngineError> {
    let open = |file: &str| -> Result<Session, EngineError> {
        let load = |error: ort::Error| EngineError::Load(format!("{file}: {error}"));
        let builder = Session::builder()
            .map_err(load)?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(|error| load(error.into()))?;
        let path = model_dir.join(file);
        match device {
            // DirectML needs sequential execution without memory patterns, and a graph
            // without the constructs its kernels reject (see `onnx_dml`).
            ComputeDevice::DirectMl => {
                let graph = std::fs::read(&path).map_err(|error| {
                    EngineError::MissingModel(format!("{}: {error}", path.display()))
                })?;
                let (graph, _) = crate::onnx_dml::rewrite_model(&graph)
                    .map_err(|error| EngineError::Load(format!("{file}: {error}")))?;
                let folder = path
                    .parent()
                    .unwrap_or(model_dir)
                    .to_string_lossy()
                    .into_owned();
                builder
                    .with_memory_pattern(false)
                    .map_err(|error| load(error.into()))?
                    .with_parallel_execution(false)
                    .map_err(|error| load(error.into()))?
                    // The rewritten graph is loaded from memory; its weights stay on disk.
                    .with_config_entry("session.model_external_initializers_file_folder_path", folder)
                    .map_err(|error| load(error.into()))?
                    .with_execution_providers([ep::DirectML::default().build().error_on_failure()])
                    .map_err(|error| load(error.into()))?
                    .commit_from_memory(&graph)
                    .map_err(load)
            }
            _ => builder
                .with_execution_providers([ep::CPU::default().build().error_on_failure()])
                .map_err(|error| load(error.into()))?
                .commit_from_file(path)
                .map_err(load),
        }
    };
    let (audio, text) = graphs(model_dir, device)
        .ok_or_else(|| EngineError::MissingModel(FP32_GRAPHS.1.to_owned()))?;
    Ok(Sessions {
        device,
        audio: open(audio)?,
        text: open(text)?,
    })
}

/// The ONNX export loaded on DirectML, or on the CPU when DirectML is unavailable or fails.
pub(crate) struct OnnxEmbedder {
    model_dir: std::path::PathBuf,
    preprocessor: Preprocessor,
    sessions: Sessions,
    /// Why DirectML was not used, when it was tried and the CPU took over.
    gpu_error: Option<String>,
}

impl OnnxEmbedder {
    pub(crate) fn load(
        model_dir: &Path,
        preference: DevicePreference,
    ) -> Result<Self, EngineError> {
        if graphs(model_dir, ComputeDevice::Cpu).is_none() {
            return Err(EngineError::MissingModel(FP32_GRAPHS.1.to_owned()));
        }
        for file in ["config.json", "tokenizer.json"] {
            if !model_dir.join(file).is_file() {
                return Err(EngineError::MissingModel(file.to_owned()));
            }
        }
        let preprocessor = Preprocessor::load(model_dir)?;
        let mut gpu_error = None;
        let sessions = match preference {
            DevicePreference::Auto if cfg!(windows) => {
                match sessions(model_dir, ComputeDevice::DirectMl) {
                    Ok(sessions) => sessions,
                    Err(error) => {
                        gpu_error = Some(error.to_string());
                        sessions(model_dir, ComputeDevice::Cpu)?
                    }
                }
            }
            _ => sessions(model_dir, ComputeDevice::Cpu)?,
        };
        Ok(Self {
            model_dir: model_dir.to_path_buf(),
            preprocessor,
            sessions,
            gpu_error,
        })
    }

    pub(crate) fn device(&self) -> ComputeDevice {
        self.sessions.device
    }

    pub(crate) fn gpu_error(&self) -> Option<&str> {
        self.gpu_error.as_deref()
    }

    pub(crate) fn embed_audio(
        &mut self,
        windows: &[&[f32]],
    ) -> Result<(Vec<Vec<f32>>, ComputeDevice), EngineError> {
        self.run(|preprocessor, sessions| embed_audio(preprocessor, sessions, windows))
    }

    pub(crate) fn embed_query(
        &mut self,
        text: &str,
        prompt: &str,
    ) -> Result<(Vec<f32>, ComputeDevice), EngineError> {
        let (mut rows, device) = self.run(|preprocessor, sessions| {
            let ids = preprocessor.query_ids(text, prompt)?;
            run_text(sessions, &[ids], preprocessor.pad_token_id, Vec::new())
        })?;
        Ok((rows.remove(0), device))
    }

    /// Runs `infer`; a DirectML failure reloads the graphs on the CPU and keeps using them,
    /// so one bad kernel does not fail every later request.
    fn run(
        &mut self,
        mut infer: impl FnMut(&Preprocessor, &mut Sessions) -> Result<Vec<Vec<f32>>, EngineError>,
    ) -> Result<(Vec<Vec<f32>>, ComputeDevice), EngineError> {
        match infer(&self.preprocessor, &mut self.sessions) {
            Ok(rows) => Ok((rows, self.sessions.device)),
            Err(error) if self.sessions.device == ComputeDevice::Cpu => Err(error),
            Err(EngineError::InvalidInput(message)) => Err(EngineError::InvalidInput(message)),
            Err(error) => {
                self.gpu_error = Some(error.to_string());
                self.sessions = sessions(&self.model_dir, ComputeDevice::Cpu)?;
                let rows = infer(&self.preprocessor, &mut self.sessions)?;
                Ok((rows, ComputeDevice::Cpu))
            }
        }
    }
}

fn embed_audio(
    preprocessor: &Preprocessor,
    sessions: &mut Sessions,
    windows: &[&[f32]],
) -> Result<Vec<Vec<f32>>, EngineError> {
    // Batch windows of similar length together, to limit the padding.
    let mut order = (0..windows.len()).collect::<Vec<_>>();
    order.sort_by_key(|&index| std::cmp::Reverse(windows[index].len()));
    let mut vectors = vec![Vec::new(); windows.len()];
    for batch in order.chunks(AUDIO_BATCH) {
        let clips = batch
            .iter()
            .map(|&index| &windows[index][..windows[index].len().min(MAX_SAMPLES)])
            .collect::<Vec<_>>();
        // Token ids first: they reject windows too short to embed before any inference.
        let ids = clips
            .iter()
            .map(|clip| preprocessor.audio_ids(clip.len()).map(|(ids, _)| ids))
            .collect::<Result<Vec<_>, _>>()?;
        let tokens = run_audio(preprocessor, sessions, &clips)?;
        let rows = run_text(sessions, &ids, preprocessor.pad_token_id, tokens)?;
        for (&index, row) in batch.iter().zip(rows) {
            vectors[index] = row;
        }
    }
    Ok(vectors)
}

/// Audio soft tokens of `clips`, concatenated in clip order: `(tokens, 512)` row-major.
fn run_audio(
    preprocessor: &Preprocessor,
    sessions: &mut Sessions,
    clips: &[&[f32]],
) -> Result<Vec<f32>, EngineError> {
    let extractor = &preprocessor.extractor;
    let padded = clips.iter().map(|clip| clip.len()).max();
    let mut features = Vec::new();
    let mut mask = Vec::new();
    let mut frames = 0;
    let mut expected_tokens = 0;
    for clip in clips {
        let extracted = extractor
            .extract(clip, padded)
            .map_err(|error| EngineError::Inference(format!("audio features: {error}")))?;
        frames = extracted.num_frames;
        expected_tokens += extracted.num_soft_tokens;
        mask.extend((0..extracted.num_frames).map(|frame| frame < extracted.num_valid_frames));
        features.extend(extracted.features);
    }
    let inference = |error: ort::Error| EngineError::Inference(error.to_string());
    let features = Tensor::from_array((
        [clips.len(), frames, extractor.feature_size],
        features.into_boxed_slice(),
    ))
    .map_err(inference)?;
    let mask =
        Tensor::from_array(([clips.len(), frames], mask.into_boxed_slice())).map_err(inference)?;
    let outputs = sessions
        .audio
        .run(ort::inputs!["input_features" => features, "input_features_mask" => mask])
        .map_err(inference)?;
    let (shape, data) = outputs["audio_features"]
        .try_extract_tensor::<f32>()
        .map_err(inference)?;
    if shape.len() != 2
        || shape[1] != AUDIO_TOKEN_WIDTH as i64
        || shape[0] != expected_tokens as i64
    {
        return Err(EngineError::Inference(format!(
            "audio encoder returned {shape:?}, expected [{expected_tokens}, {AUDIO_TOKEN_WIDTH}]"
        )));
    }
    Ok(data.to_vec())
}

/// `(rows, 512)` soft tokens. `from_array` rejects empty tensors, so modalities without
/// tokens get an allocated zero-row tensor instead.
fn soft_tokens(data: Vec<f32>) -> ort::Result<Tensor<f32>> {
    let rows = data.len() / AUDIO_TOKEN_WIDTH;
    if rows == 0 {
        return Tensor::new(
            &ort::memory::Allocator::default(),
            [0usize, AUDIO_TOKEN_WIDTH],
        );
    }
    Tensor::from_array(([rows, AUDIO_TOKEN_WIDTH], data.into_boxed_slice()))
}

/// Sentence embeddings of token sequences padded into one batch, with `audio_tokens` filling
/// their audio placeholders in order.
fn run_text(
    sessions: &mut Sessions,
    sequences: &[Vec<i64>],
    pad_token_id: u32,
    audio_tokens: Vec<f32>,
) -> Result<Vec<Vec<f32>>, EngineError> {
    let inference = |error: ort::Error| EngineError::Inference(error.to_string());
    let length = sequences.iter().map(Vec::len).max().unwrap_or(0);
    let mut ids = Vec::with_capacity(sequences.len() * length);
    let mut attention = Vec::with_capacity(sequences.len() * length);
    for sequence in sequences {
        ids.extend_from_slice(sequence);
        ids.extend(std::iter::repeat_n(
            i64::from(pad_token_id),
            length - sequence.len(),
        ));
        attention.extend(std::iter::repeat_n(1i64, sequence.len()));
        attention.extend(std::iter::repeat_n(0i64, length - sequence.len()));
    }
    let shape = [sequences.len(), length];
    let outputs = sessions
        .text
        .run(ort::inputs![
            "input_ids" => Tensor::from_array((shape, ids.into_boxed_slice())).map_err(inference)?,
            "attention_mask" => Tensor::from_array((shape, attention.into_boxed_slice())).map_err(inference)?,
            "image_features" => soft_tokens(Vec::new()).map_err(inference)?,
            "video_features" => soft_tokens(Vec::new()).map_err(inference)?,
            "audio_features" => soft_tokens(audio_tokens).map_err(inference)?,
        ])
        .map_err(inference)?;
    let (shape, data) = outputs["sentence_embedding"]
        .try_extract_tensor::<f32>()
        .map_err(inference)?;
    let width = crate::engine::EMBEDDING_DIMENSIONS;
    if shape.len() != 2 || shape[0] != sequences.len() as i64 || shape[1] != width as i64 {
        return Err(EngineError::Inference(format!(
            "text model returned {shape:?}, expected [{}, {width}]",
            sequences.len()
        )));
    }
    data.chunks(width)
        .map(|row| crate::engine::normalized(row.to_vec()))
        .collect()
}
