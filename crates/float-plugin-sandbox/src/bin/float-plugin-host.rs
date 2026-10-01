//! Minimal child process used by the Phase 4 sandbox supervisor tests.

#[cfg(not(feature = "vst3-child"))]
compile_error!("vst3-child feature is NOT enabled in float-plugin-host binary!");

use std::io::{BufRead, Write};
use std::time::Duration;

fn option_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].as_str())
}

fn preparation_options(args: &[String]) -> float_plugin_sandbox::SandboxPrepareOptions {
    let mut options = float_plugin_sandbox::SandboxPrepareOptions::default();
    if let Some(value) = option_value(args, "--sample-rate").and_then(|value| value.parse().ok()) {
        options.sample_rate = value;
    }
    if let Some(value) = option_value(args, "--max-block").and_then(|value| value.parse().ok()) {
        options.max_block_frames = value;
    }
    options.startup_timeout = Duration::from_secs(2);
    options
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    float_plugin_sandbox::initialize_plugin_host_app();
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.len() < 2 || args[0] != "--tenant" {
        std::process::exit(2);
    }
    #[cfg(feature = "vst3-child")]
    if args.len() >= 6 && args[2] == "--audio-shm" && args[4] == "--vst3-bundle" {
        // `--vst3-class` selects one Audio Module Class of a multi-class bundle.
        let class_id = option_value(&args, "--vst3-class");
        float_plugin_sandbox::exit_plugin_child(
            float_plugin_sandbox::run_vst3_audio_child_with_options(
                &args[3],
                &args[5],
                class_id,
                preparation_options(&args),
            ),
        );
    }
    #[cfg(feature = "au-child")]
    if args.len() >= 6 && args[2] == "--audio-shm" && args[4] == "--au-id" {
        float_plugin_sandbox::exit_plugin_child(
            float_plugin_sandbox::run_au_audio_child_with_options(
                &args[3],
                &args[5],
                preparation_options(&args),
            ),
        );
    }
    if args.len() == 4 && args[2] == "--audio-shm" {
        if args[1] == "builtin-test:dev.floatdaw.sandbox-hang" {
            return float_plugin_sandbox::run_hung_audio_child(&args[3])
                .map_err(|error| Box::new(error) as Box<dyn std::error::Error>);
        }
        if args[1] == "builtin-test:dev.floatdaw.sandbox-midi-probe" {
            return float_plugin_sandbox::run_midi_probe_child(&args[3])
                .map_err(|error| Box::new(error) as Box<dyn std::error::Error>);
        }
        if args[1] == "builtin-test:dev.floatdaw.sandbox-multibus" {
            return float_plugin_sandbox::run_multibus_audio_child(&args[3])
                .map_err(|error| Box::new(error) as Box<dyn std::error::Error>);
        }
        return float_plugin_sandbox::run_audio_child(&args[3])
            .map_err(|error| Box::new(error) as Box<dyn std::error::Error>);
    }
    println!("ready");
    std::io::stdout().flush()?;
    for line in std::io::stdin().lock().lines() {
        if line?.trim() == "quit" {
            break;
        }
    }
    Ok(())
}
