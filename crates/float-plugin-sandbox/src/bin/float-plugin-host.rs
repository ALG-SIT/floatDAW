//! Minimal child process used by the Phase 4 sandbox supervisor tests.

#[cfg(not(feature = "vst3-child"))]
compile_error!("vst3-child feature is NOT enabled in float-plugin-host binary!");

use std::io::{BufRead, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if args.len() < 2 || args[0] != "--tenant" {
        std::process::exit(2);
    }
    #[cfg(feature = "vst3-child")]
    if args.len() >= 6 && args[2] == "--audio-shm" && args[4] == "--vst3-bundle" {
        // `--vst3-class` selects one Audio Module Class of a multi-class bundle.
        let class_id = (args.len() == 8 && args[6] == "--vst3-class").then(|| args[7].as_str());
        return float_plugin_sandbox::run_vst3_audio_child(&args[3], &args[5], class_id)
            .map_err(|error| Box::new(error) as Box<dyn std::error::Error>);
    }
    #[cfg(feature = "au-child")]
    if args.len() == 6 && args[2] == "--audio-shm" && args[4] == "--au-id" {
        return float_plugin_sandbox::run_au_audio_child(&args[3], &args[5])
            .map_err(|error| Box::new(error) as Box<dyn std::error::Error>);
    }
    if args.len() == 4 && args[2] == "--audio-shm" {
        if args[1] == "builtin-test:dev.floatdaw.sandbox-hang" {
            return float_plugin_sandbox::run_hung_audio_child(&args[3])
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
