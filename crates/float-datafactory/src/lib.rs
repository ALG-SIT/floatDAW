#![deny(missing_docs)]
#![forbid(unsafe_code)]

//! Float Offline Synthesis Pair Generation Crate (A-line Datafactory).
//!
//! Provides sampling of command batches, offline rendering via float-engine,
//! analysis of audio results, and JSONL persistence.

pub mod dataset;
pub mod mix_restore;
pub mod persistence;
pub mod pipeline;
pub mod sampler;
pub mod sources;
