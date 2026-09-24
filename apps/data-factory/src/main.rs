//! data-factory CLI for offline synthesis pair generation.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use clap::{Parser, Subcommand};
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::PathBuf;

use float_datafactory::dataset::{load_journal_training_examples, write_training_jsonl};
use float_datafactory::persistence::{read_jsonl, write_jsonl};
use float_datafactory::pipeline::generate_pair;

/// CLI arguments for data-factory jobs.
#[derive(Parser, Debug)]
#[command(author, version, about = "Generates offline synthesis pairs deterministically", long_about = None)]
struct Args {
    /// Optional job subcommand. With no subcommand, generates synthesis pairs.
    #[command(subcommand)]
    command: Option<Command>,

    /// Number of pairs to generate.
    #[arg(short, long, default_value_t = 10)]
    count: usize,

    /// Initial seed for deterministic generation.
    #[arg(short, long, default_value_t = 42)]
    seed: u64,

    /// Path to the output JSONL file.
    #[arg(short, long)]
    output: Option<PathBuf>,
}

/// Data-factory job subcommands.
#[derive(Subcommand, Debug)]
enum Command {
    /// Export unified training examples from A-line pairs and/or a B-line project journal.
    ExportTraining {
        /// Existing synthesis-pair JSONL to include as A-line examples.
        #[arg(long)]
        synthetic_jsonl: Option<PathBuf>,

        /// Project directory containing refine_journal.jsonl to include as B-line examples.
        #[arg(long)]
        project_dir: Option<PathBuf>,

        /// Path to the unified training JSONL output.
        #[arg(short, long)]
        output: PathBuf,
    },
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    match args.command {
        Some(Command::ExportTraining {
            synthetic_jsonl,
            project_dir,
            output,
        }) => export_training(synthetic_jsonl, project_dir, output)?,
        None => generate_synthesis_pairs(args.count, args.seed, args.output)?,
    }
    Ok(())
}

fn generate_synthesis_pairs(
    count: usize,
    seed: u64,
    output: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    let output = output.ok_or("missing required output path; pass -o/--output")?;
    // Reject a seed range that would wrap before generating anything: `seed + i`
    // overflowed (a panic in debug builds, silently repeated seeds in release).
    if count > 0 {
        u64::try_from(count - 1)
            .ok()
            .and_then(|last| seed.checked_add(last))
            .ok_or("seed + count exceeds the u64 seed range")?;
    }
    println!(
        "Generating {} synthesis pairs starting with seed {}...",
        count, seed
    );

    let mut pairs = Vec::with_capacity(count);
    for i in 0..count {
        let current_seed = seed + i as u64; // bounded by the range check above
        let pair = generate_pair(current_seed)?;
        pairs.push(pair);
    }

    println!("Saving pairs to {:?}", output);

    // Ensure parent directories exist
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let file = File::create(&output)?;
    let mut writer = BufWriter::new(file);
    write_jsonl(&mut writer, &pairs)?;
    // Dropping a BufWriter swallows the final flush error (e.g. a full disk),
    // which would report success for a truncated JSONL file.
    writer.flush()?;

    println!("Successfully generated and saved {} pairs.", count);
    Ok(())
}

fn export_training(
    synthetic_jsonl: Option<PathBuf>,
    project_dir: Option<PathBuf>,
    output: PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut examples = Vec::new();
    if let Some(path) = synthetic_jsonl {
        let file = File::open(&path)?;
        let reader = BufReader::new(file);
        let pairs = read_jsonl(reader)?;
        examples.extend(float_datafactory::dataset::synthesis_pairs_to_training_examples(&pairs));
        println!(
            "Loaded {} synthetic A examples from {:?}",
            pairs.len(),
            path
        );
    }

    if let Some(path) = project_dir {
        let loaded = load_journal_training_examples(&path);
        println!(
            "Loaded {} real B examples from {:?} (truncated={}, skipped_missing_analysis={})",
            loaded.examples.len(),
            path,
            loaded.truncated,
            loaded.skipped_missing_analysis
        );
        examples.extend(loaded.examples);
    }

    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = File::create(&output)?;
    let mut writer = BufWriter::new(file);
    write_training_jsonl(&mut writer, &examples)?;
    writer.flush()?;
    println!(
        "Successfully exported {} unified training examples to {:?}.",
        examples.len(),
        output
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::generate_synthesis_pairs;

    #[test]
    fn seed_range_overflow_is_an_error_not_a_panic() {
        let output = std::env::temp_dir().join(format!(
            "float-data-factory-overflow-{}.jsonl",
            std::process::id()
        ));
        let result = generate_synthesis_pairs(2, u64::MAX, Some(output.clone()));
        let _ = std::fs::remove_file(&output);
        assert!(result.is_err());
    }
}
