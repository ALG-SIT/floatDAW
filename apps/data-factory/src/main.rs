//! data-factory CLI for offline synthesis pair generation.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use clap::Parser;
use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;

use float_datafactory::persistence::write_jsonl;
use float_datafactory::pipeline::generate_pair;

/// CLI arguments for synthesis pair generation.
#[derive(Parser, Debug)]
#[command(author, version, about = "Generates offline synthesis pairs deterministically", long_about = None)]
struct Args {
    /// Number of pairs to generate.
    #[arg(short, long, default_value_t = 10)]
    count: usize,

    /// Initial seed for deterministic generation.
    #[arg(short, long, default_value_t = 42)]
    seed: u64,

    /// Path to the output JSONL file.
    #[arg(short, long)]
    output: PathBuf,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();

    println!(
        "Generating {} synthesis pairs starting with seed {}...",
        args.count, args.seed
    );

    let mut pairs = Vec::with_capacity(args.count);
    for i in 0..args.count {
        let current_seed = args.seed + i as u64;
        let pair = generate_pair(current_seed)?;
        pairs.push(pair);
    }

    println!("Saving pairs to {:?}", args.output);

    // Ensure parent directories exist
    if let Some(parent) = args.output.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let file = File::create(&args.output)?;
    let mut writer = BufWriter::new(file);
    write_jsonl(&mut writer, &pairs)?;

    println!("Successfully generated and saved {} pairs.", args.count);
    Ok(())
}
