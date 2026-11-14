//! Loaded model, device choice, and batched audio and text inference.

use std::path::{Path, PathBuf};

use candle::{DType, Device};

use crate::gemma::{EmbeddingGemma2, Input, Modalities, Options};

/// Width of every vector.
pub const EMBEDDING_DIMENSIONS: usize = 768;
/// Sentence-transformers prompt used for search queries.
pub const QUERY_PROMPT: &str = "Retrieval-query";
/// Audio windows per GPU forward pass. Measured on an M4 Max with 2-30 s loops: 2 gave
/// 79 ms per file, 4 gave 95 ms and 8 gave 138 ms, because padding grows with the batch.
const GPU_AUDIO_BATCH: usize = 2;
/// The CPU path has no padding penalty worth avoiding and benefits from wider products.
const CPU_AUDIO_BATCH: usize = 4;

/// Compute device that served a request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComputeDevice {
    /// Apple GPU through Metal.
    Metal,
    /// Windows GPU through DirectML (ONNX Runtime).
    DirectMl,
    /// CPU fallback.
    Cpu,
}

impl ComputeDevice {
    /// Stable lowercase name for status reports.
    pub fn name(self) -> &'static str {
        match self {
            Self::Metal => "metal",
            Self::DirectMl => "directml",
            Self::Cpu => "cpu",
        }
    }
}

/// Which devices the engine may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum DevicePreference {
    /// GPU first, CPU when the GPU cannot load or run the model.
    #[default]
    Auto,
    /// CPU only.
    Cpu,
}

/// Failure of the in-process embedding capability.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    /// The model directory is missing a required file.
    #[error("model files are missing: {0}")]
    MissingModel(String),
    /// The model or tokenizer could not be loaded.
    #[error("model could not be loaded: {0}")]
    Load(String),
    /// Inference failed on every available device.
    #[error("inference failed: {0}")]
    Inference(String),
    /// The model produced a vector that is not finite or not normalizable.
    #[error("model returned an invalid embedding")]
    InvalidOutput,
    /// The request itself is invalid.
    #[error("{0}")]
    InvalidInput(&'static str),
}

struct Loaded {
    device: ComputeDevice,
    model: EmbeddingGemma2,
}

/// EmbeddingGemma 2 loaded once and reused for every request.
///
/// The model directory decides the backend: the safetensors checkpoint runs on candle
/// (Metal or CPU), the ONNX export on ONNX Runtime (DirectML or CPU).
pub struct Embedder {
    preference: DevicePreference,
    backend: Backend,
}

enum Backend {
    Candle(Box<CandleEmbedder>),
    #[cfg(any(windows, feature = "onnx"))]
    Onnx(Box<crate::onnx::OnnxEmbedder>),
}

impl Embedder {
    /// Loads the audio and text towers from a local model directory laid out like the
    /// Hugging Face repository: the safetensors checkpoint (`config.json`,
    /// `model.safetensors`, `tokenizer.json`, ...) or its ONNX export (`onnx/model.onnx`).
    pub fn load(model_dir: &Path, preference: DevicePreference) -> Result<Self, EngineError> {
        #[cfg(any(windows, feature = "onnx"))]
        if crate::onnx::is_onnx_layout(model_dir) {
            return Ok(Self {
                preference,
                backend: Backend::Onnx(Box::new(crate::onnx::OnnxEmbedder::load(
                    model_dir, preference,
                )?)),
            });
        }
        Ok(Self {
            preference,
            backend: Backend::Candle(Box::new(CandleEmbedder::load(model_dir, preference)?)),
        })
    }

    /// Runs audio on `streams` GPU copies of the model at once (candle on Metal only).
    pub fn ensure_gpu_streams(&mut self, streams: usize) -> Result<(), EngineError> {
        match &mut self.backend {
            Backend::Candle(embedder) => embedder.ensure_gpu_streams(streams),
            #[cfg(any(windows, feature = "onnx"))]
            Backend::Onnx(_) => Ok(()),
        }
    }

    /// Device that serves requests until a GPU failure switches to the CPU.
    pub fn device(&self) -> ComputeDevice {
        match &self.backend {
            Backend::Candle(embedder) => embedder.device(),
            #[cfg(any(windows, feature = "onnx"))]
            Backend::Onnx(embedder) => embedder.device(),
        }
    }

    /// Why the GPU was given up for the CPU, when it was (ONNX backend only for now).
    pub fn gpu_error(&self) -> Option<&str> {
        match &self.backend {
            Backend::Candle(_) => None,
            #[cfg(any(windows, feature = "onnx"))]
            Backend::Onnx(embedder) => embedder.gpu_error(),
        }
    }

    /// Embeds 16 kHz mono windows; returns one L2-normalized vector per window.
    pub fn embed_audio(
        &mut self,
        windows: &[&[f32]],
    ) -> Result<(Vec<Vec<f32>>, ComputeDevice), EngineError> {
        if windows.is_empty() {
            return Err(EngineError::InvalidInput("no audio to embed"));
        }
        match &mut self.backend {
            Backend::Candle(embedder) => embedder.embed_audio(windows),
            #[cfg(any(windows, feature = "onnx"))]
            Backend::Onnx(embedder) => embedder.embed_audio(windows),
        }
    }

    /// Embeds search text with the retrieval-query prompt.
    pub fn embed_query(&mut self, text: &str) -> Result<(Vec<f32>, ComputeDevice), EngineError> {
        if text.trim().is_empty() {
            return Err(EngineError::InvalidInput("query text is empty"));
        }
        match &mut self.backend {
            Backend::Candle(embedder) => embedder.embed_query(text.trim()),
            #[cfg(any(windows, feature = "onnx"))]
            Backend::Onnx(embedder) => embedder.embed_query(text.trim(), QUERY_PROMPT),
        }
    }

    /// Preference the engine was loaded with.
    pub fn preference(&self) -> DevicePreference {
        self.preference
    }
}

/// The candle backend. The GPU model is loaded first; a CPU copy is loaded only after the
/// GPU fails, and requests then recompute on the CPU.
struct CandleEmbedder {
    model_dir: PathBuf,
    primary: Loaded,
    /// Additional GPU copies, each on its own Metal command queue.
    extra_gpu: Vec<Loaded>,
    fallback: Option<Loaded>,
}

impl CandleEmbedder {
    fn load(model_dir: &Path, preference: DevicePreference) -> Result<Self, EngineError> {
        for file in ["config.json", "model.safetensors", "tokenizer.json"] {
            if !model_dir.join(file).is_file() {
                return Err(EngineError::MissingModel(file.to_owned()));
            }
        }
        let primary = match preference {
            DevicePreference::Auto => match gpu_device() {
                Some(device) => load_on(model_dir, ComputeDevice::Metal, device)
                    .or_else(|_| load_on(model_dir, ComputeDevice::Cpu, Device::Cpu))?,
                None => load_on(model_dir, ComputeDevice::Cpu, Device::Cpu)?,
            },
            DevicePreference::Cpu => load_on(model_dir, ComputeDevice::Cpu, Device::Cpu)?,
        };
        Ok(Self {
            model_dir: model_dir.to_path_buf(),
            primary,
            extra_gpu: Vec::new(),
            fallback: None,
        })
    }

    /// Runs audio on `streams` GPU copies of the model at once.
    ///
    /// candle submits one Metal device's work on a single command queue, so threads sharing
    /// a model do not overlap. Separate copies do: on an M4 Max two copies embedded 24 loops
    /// at 62 ms per file instead of 78 ms, and a third added nothing. Each copy holds about
    /// 2.3 GB, so only bulk indexing asks for more than one.
    fn ensure_gpu_streams(&mut self, streams: usize) -> Result<(), EngineError> {
        if self.primary.device != ComputeDevice::Metal || self.fallback.is_some() {
            return Ok(());
        }
        while self.extra_gpu.len() + 1 < streams {
            let Some(device) = gpu_device() else {
                return Ok(());
            };
            self.extra_gpu
                .push(load_on(&self.model_dir, ComputeDevice::Metal, device)?);
        }
        Ok(())
    }

    fn device(&self) -> ComputeDevice {
        self.fallback
            .as_ref()
            .map_or(self.primary.device, |loaded| loaded.device)
    }

    fn embed_audio(
        &mut self,
        windows: &[&[f32]],
    ) -> Result<(Vec<Vec<f32>>, ComputeDevice), EngineError> {
        let inputs = windows
            .iter()
            .map(|window| Input::audio(window.to_vec()))
            .collect::<Vec<_>>();
        if self.fallback.is_none() && !self.extra_gpu.is_empty() && inputs.len() > 1 {
            match self.embed_on_streams(&inputs) {
                Ok(vectors) => return Ok((vectors, ComputeDevice::Metal)),
                // Recompute on the CPU through the single-stream path below.
                Err(_) => self.extra_gpu.clear(),
            }
        }
        // One call lets the model sort windows by length before batching, so a batch
        // pads short windows only up to similar lengths.
        self.run(|loaded| rows(loaded.model.encode(&inputs, None)))
    }

    /// Splits windows across the GPU copies, balancing total samples, and keeps input order.
    fn embed_on_streams(&self, inputs: &[Input]) -> Result<Vec<Vec<f32>>, EngineError> {
        let streams = std::iter::once(&self.primary)
            .chain(&self.extra_gpu)
            .collect::<Vec<_>>();
        let mut order = (0..inputs.len()).collect::<Vec<_>>();
        order.sort_by_key(|&index| std::cmp::Reverse(audio_len(&inputs[index])));
        let mut shares = vec![(0usize, Vec::new()); streams.len()];
        for index in order {
            let lightest = shares
                .iter_mut()
                .min_by_key(|(load, _)| *load)
                .expect("at least one stream");
            lightest.0 += audio_len(&inputs[index]);
            lightest.1.push(index);
        }
        let results = std::thread::scope(|scope| {
            let handles = streams
                .iter()
                .zip(&shares)
                .filter(|(_, (_, indices))| !indices.is_empty())
                .map(|(loaded, (_, indices))| {
                    scope.spawn(move || {
                        let share = indices
                            .iter()
                            .map(|&index| inputs[index].clone())
                            .collect::<Vec<_>>();
                        rows(loaded.model.encode(&share, None)).map(|rows| (indices, rows))
                    })
                })
                .collect::<Vec<_>>();
            handles
                .into_iter()
                .map(|handle| {
                    handle.join().unwrap_or_else(|_| {
                        Err(EngineError::Inference("GPU stream panicked".to_owned()))
                    })
                })
                .collect::<Vec<_>>()
        });
        let mut vectors = vec![Vec::new(); inputs.len()];
        for result in results {
            let (indices, rows) = result?;
            for (&index, row) in indices.iter().zip(rows) {
                vectors[index] = row;
            }
        }
        Ok(vectors)
    }

    fn embed_query(&mut self, text: &str) -> Result<(Vec<f32>, ComputeDevice), EngineError> {
        let (mut vectors, device) =
            self.run(|loaded| rows(loaded.model.encode_text(&[text], QUERY_PROMPT)))?;
        Ok((vectors.remove(0), device))
    }

    fn run(
        &mut self,
        mut infer: impl FnMut(&Loaded) -> Result<Vec<Vec<f32>>, EngineError>,
    ) -> Result<(Vec<Vec<f32>>, ComputeDevice), EngineError> {
        if let Some(fallback) = &self.fallback {
            return infer(fallback).map(|vectors| (vectors, fallback.device));
        }
        match infer(&self.primary) {
            Ok(vectors) => Ok((vectors, self.primary.device)),
            Err(error) if self.primary.device == ComputeDevice::Cpu => Err(error),
            Err(_) => {
                // A GPU kernel failed or produced non-finite values: recompute on the CPU and
                // keep using it, so one bad kernel does not fail every later request.
                let cpu = load_on(&self.model_dir, ComputeDevice::Cpu, Device::Cpu)?;
                let vectors = infer(&cpu)?;
                self.fallback = Some(cpu);
                Ok((vectors, ComputeDevice::Cpu))
            }
        }
    }
}

/// Averages L2-normalized window vectors of one file and renormalizes the mean.
pub fn mean_of_windows(windows: &[Vec<f32>]) -> Result<Vec<f32>, EngineError> {
    if windows.is_empty() {
        return Err(EngineError::InvalidInput("no windows to average"));
    }
    let mut mean = vec![0.0f64; EMBEDDING_DIMENSIONS];
    for window in windows {
        if window.len() != EMBEDDING_DIMENSIONS {
            return Err(EngineError::InvalidOutput);
        }
        for (sum, value) in mean.iter_mut().zip(window) {
            *sum += f64::from(*value);
        }
    }
    normalized(mean.into_iter().map(|value| value as f32).collect())
}

fn audio_len(input: &Input) -> usize {
    input
        .parts()
        .iter()
        .map(|part| match part {
            crate::gemma::embedder::Part::Audio(samples) => samples.len(),
            _ => 0,
        })
        .sum()
}

fn gpu_device() -> Option<Device> {
    if candle::utils::metal_is_available() {
        Device::new_metal(0).ok()
    } else {
        None
    }
}

fn load_on(model_dir: &Path, kind: ComputeDevice, device: Device) -> Result<Loaded, EngineError> {
    let options = Options {
        device,
        dtype: DType::F32,
        batch_size: match kind {
            ComputeDevice::Cpu => CPU_AUDIO_BATCH,
            _ => GPU_AUDIO_BATCH,
        },
        modalities: Modalities {
            vision: false,
            audio: true,
        },
        ..Options::default()
    };
    let model = EmbeddingGemma2::from_dir(model_dir, options)
        .map_err(|error| EngineError::Load(error.to_string()))?;
    Ok(Loaded {
        device: kind,
        model,
    })
}

fn rows(tensor: Result<candle::Tensor, crate::gemma::Error>) -> Result<Vec<Vec<f32>>, EngineError> {
    let rows = tensor
        .and_then(|tensor| Ok(tensor.to_dtype(DType::F32)?.to_vec2::<f32>()?))
        .map_err(|error| EngineError::Inference(error.to_string()))?;
    rows.into_iter().map(normalized).collect()
}

pub(crate) fn normalized(vector: Vec<f32>) -> Result<Vec<f32>, EngineError> {
    if vector.len() != EMBEDDING_DIMENSIONS || vector.iter().any(|value| !value.is_finite()) {
        return Err(EngineError::InvalidOutput);
    }
    let norm = vector
        .iter()
        .map(|value| f64::from(*value).powi(2))
        .sum::<f64>()
        .sqrt();
    if !norm.is_finite() || norm <= 1e-12 {
        return Err(EngineError::InvalidOutput);
    }
    Ok(vector
        .into_iter()
        .map(|value| (f64::from(value) / norm) as f32)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_mean_is_renormalized() {
        let mut a = vec![0.0; EMBEDDING_DIMENSIONS];
        a[0] = 1.0;
        let mut b = vec![0.0; EMBEDDING_DIMENSIONS];
        b[1] = 1.0;
        let mean = mean_of_windows(&[a.clone(), b, a]).unwrap();
        assert!((mean[0] - 2.0 / 5f32.sqrt()).abs() < 1e-6);
        assert!((mean[1] - 1.0 / 5f32.sqrt()).abs() < 1e-6);
    }

    #[test]
    fn invalid_vectors_are_rejected() {
        assert!(normalized(vec![0.0; EMBEDDING_DIMENSIONS]).is_err());
        assert!(normalized(vec![f32::NAN; EMBEDDING_DIMENSIONS]).is_err());
        assert!(normalized(vec![1.0; 3]).is_err());
        assert!(mean_of_windows(&[]).is_err());
    }

    #[test]
    fn missing_model_files_are_reported_before_loading() {
        let directory = tempfile::tempdir().unwrap();
        let error = Embedder::load(directory.path(), DevicePreference::Cpu)
            .err()
            .unwrap();
        assert!(matches!(error, EngineError::MissingModel(file) if file == "config.json"));
    }
}
