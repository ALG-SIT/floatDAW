//! In-process EmbeddingGemma 2 embeddings for Float DAW's sound search.
//!
//! Audio and search text are mapped into one 768-dimensional space by a candle port of
//! the model. Inference prefers the GPU (Metal) and falls back to the CPU; the vectors
//! match the reference `sentence-transformers` implementation.

#[allow(missing_docs, clippy::all, clippy::pedantic)]
pub mod gemma;

pub mod engine;
pub mod preprocess;

pub use engine::{ComputeDevice, DevicePreference, EMBEDDING_DIMENSIONS, Embedder, EngineError};
