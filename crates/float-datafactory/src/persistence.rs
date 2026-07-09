//! Serialization and persistence logic for data-factory synthesis pairs.
//!
//! Provides the JSONL file writing and reading helpers and defines the schema format.

use float_core::Batch;
use float_dsp::AnalysisSummary;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, Write};

/// Version of the synthesis pair schema.
pub const SCHEMA_VERSION: u32 = 1;

/// Metadata describing the synthesized test signal.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct SignalInfo {
    /// Sample rate of the synthesized signal.
    pub sample_rate: u32,
    /// Length of the synthesized signal in samples.
    pub length_samples: u64,
    /// Description of the signal generator (e.g. "sine_wave", "noise").
    pub generator_type: String,
}

/// A pair containing the input project metadata or signal info,
/// the command batch applied, and the analysis of the output signal.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct SynthesisPair {
    /// Schema version for compatibility.
    pub schema_version: u32,
    /// Seed used to generate this pair.
    pub seed: u64,
    /// Initial signal info (e.g., sample rate, length, generation details).
    pub input_signal_info: SignalInfo,
    /// The applied command batch.
    pub command_batch: Batch,
    /// Analysis summary of the audio BEFORE applying the batch.
    pub analysis_before: AnalysisSummary,
    /// Analysis summary of the audio AFTER applying the batch.
    pub analysis_after: AnalysisSummary,
}

/// Writes a slice of synthesis pairs to a JSONL writer.
///
/// # Errors
///
/// Returns a `std::io::Error` if serialization or writing fails.
pub fn write_jsonl<W: Write>(
    writer: &mut W,
    pairs: &[SynthesisPair],
) -> Result<(), std::io::Error> {
    for pair in pairs {
        let serialized = serde_json::to_string(pair)?;
        writeln!(writer, "{}", serialized)?;
    }
    Ok(())
}

/// Reads synthesis pairs from a JSONL reader.
///
/// # Errors
///
/// Returns a `std::io::Error` if reading or deserialization fails.
pub fn read_jsonl<R: BufRead>(reader: R) -> Result<Vec<SynthesisPair>, std::io::Error> {
    let mut pairs = Vec::new();
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let pair: SynthesisPair = serde_json::from_str(&line)?;
        pairs.push(pair);
    }
    Ok(pairs)
}
