//! data-factory CLI for offline synthesis pair generation.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use clap::{Parser, Subcommand};
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::PathBuf;

use float_datafactory::dataset::{load_journal_training_examples, write_training_jsonl};
use float_datafactory::mix_restore::{
    MixRestorePair, generate_source_pairs, write_mix_restore_jsonl,
};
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
    /// Generate Mix Predictor v2 restore pairs (ADR-0093).
    MixRestore {
        /// Number of procedural sources; each yields `variants` rows.
        #[arg(long, default_value_t = 100)]
        sources: u64,

        /// Perturbed rows per source.
        #[arg(long, default_value_t = 4)]
        variants: u32,

        /// Seed of the first source; sources use consecutive seeds.
        #[arg(long, default_value_t = 0)]
        first_seed: u64,

        /// Worker threads (defaults to available parallelism).
        #[arg(long)]
        jobs: Option<usize>,

        /// Path to the output JSONL file.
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
        Some(Command::MixRestore {
            sources,
            variants,
            first_seed,
            jobs,
            output,
        }) => generate_mix_restore(sources, variants, first_seed, jobs, output)?,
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
    println!(
        "Generating {} synthesis pairs starting with seed {}...",
        count, seed
    );

    let mut pairs = Vec::with_capacity(count);
    for i in 0..count {
        let current_seed = seed + i as u64;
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
    println!(
        "Successfully exported {} unified training examples to {:?}.",
        examples.len(),
        output
    );
    Ok(())
}

fn generate_mix_restore(
    sources: u64,
    variants: u32,
    first_seed: u64,
    jobs: Option<usize>,
    output: PathBuf,
) -> Result<(), Box<dyn std::error::Error>> {
    let jobs = jobs
        .or_else(|| std::thread::available_parallelism().ok().map(usize::from))
        .unwrap_or(1)
        .max(1) as u64;
    let seeds: Vec<u64> = (first_seed..first_seed + sources).collect();
    // Each worker takes every `jobs`-th seed; results are re-sorted by seed so
    // the file is identical regardless of thread count.
    let mut rows: Vec<(u64, Vec<MixRestorePair>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..jobs)
            .map(|worker| {
                let seeds = &seeds;
                scope.spawn(move || {
                    seeds
                        .iter()
                        .skip(worker as usize)
                        .step_by(jobs as usize)
                        .map(|seed| {
                            generate_source_pairs(*seed, variants)
                                .map(|pairs| (*seed, pairs))
                                .map_err(|error| format!("source {seed}: {error}"))
                        })
                        .collect::<Result<Vec<_>, String>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().map_err(|_| "worker panicked".to_owned())?)
            .collect::<Result<Vec<_>, String>>()
            .map(|chunks| chunks.into_iter().flatten().collect())
    })?;
    rows.sort_by_key(|(seed, _)| *seed);
    let pairs: Vec<MixRestorePair> = rows.into_iter().flat_map(|(_, pairs)| pairs).collect();
    let mut writer = BufWriter::new(File::create(&output)?);
    write_mix_restore_jsonl(&mut writer, &pairs)?;
    println!(
        "Generated {} mix-restore rows from {} sources into {}",
        pairs.len(),
        sources,
        output.display()
    );
    Ok(())
}
