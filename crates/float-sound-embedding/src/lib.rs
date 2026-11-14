//! In-process EmbeddingGemma 2 embeddings for Float DAW's sound search.
//!
//! Audio and search text are mapped into one 768-dimensional space by a candle port of
//! the model, or by its ONNX export on ONNX Runtime where candle has no GPU path (Windows,
//! through DirectML). Inference prefers the GPU and falls back to the CPU; the vectors
//! match the reference `sentence-transformers` implementation.

#[allow(missing_docs, clippy::all, clippy::pedantic)]
pub mod gemma;

pub mod engine;
#[cfg(any(windows, feature = "onnx"))]
mod onnx;
#[cfg(any(windows, feature = "onnx"))]
mod onnx_dml;
pub mod preprocess;

pub use engine::{ComputeDevice, DevicePreference, EMBEDDING_DIMENSIONS, Embedder, EngineError};
