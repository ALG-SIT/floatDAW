//! Vendored candle implementation of EmbeddingGemma 2. See `NOTICE.md`.

pub mod audio;
pub mod audio_features;
pub mod config;
pub mod embedder;
pub mod image_processor;
mod layers;
pub mod model;
pub mod text;
pub mod vision;

pub use embedder::{EmbeddingGemma2, Error, Input, Options};
pub use model::Modalities;
