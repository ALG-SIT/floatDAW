//! Isolated VST3 bundle metadata scanner.
//!
//! Scanning loads plug-in code, so it runs here and never in the engine or UI
//! process. Without the SDK bridge the scanner still answers, reporting each
//! candidate bundle by file name so the rest of the system degrades instead of
//! failing.

use std::io::{Read, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
struct Request {
    paths: Vec<PathBuf>,
}

#[derive(Serialize)]
struct Response {
    plugins: Vec<Plugin>,
    failures: Vec<String>,
}

#[derive(Serialize)]
struct Plugin {
    id: String,
    name: String,
    capability: &'static str,
    bundle_path: PathBuf,
}

fn capability_name(capability: float_vst3::Vst3Capability) -> &'static str {
    match capability {
        float_vst3::Vst3Capability::Effect => "effect",
        float_vst3::Vst3Capability::Instrument => "instrument",
        float_vst3::Vst3Capability::MidiEffect => "midi_effect",
    }
}

fn scan_one(path: &PathBuf) -> Result<Vec<Plugin>, String> {
    float_vst3::scan_bundle(path)
        .map(|classes| {
            classes
                .into_iter()
                .map(|class| Plugin {
                    capability: capability_name(class.capability()),
                    id: class.class_id,
                    name: class.name,
                    bundle_path: path.clone(),
                })
                .collect()
        })
        .map_err(|_| "The bundle cannot be loaded by this VST3 scanner build".to_owned())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().nth(1).as_deref() == Some("--capabilities") {
        println!(
            "{}",
            serde_json::json!({
                "schema_version": 1,
                "vst3_sdk_bridge": float_vst3::sdk_bridge_available(),
            })
        );
        return Ok(());
    }
    // Vendor logging must never share the machine-readable response pipe.
    // Preserve it before loading a module, just as the audio sandbox does.
    #[cfg(any(target_os = "macos", windows))]
    let mut stdout = float_plugin_sandbox::separate_plugin_stdout()?;
    #[cfg(not(any(target_os = "macos", windows)))]
    let mut stdout = std::io::stdout();
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input)?;
    let request: Request = serde_json::from_slice(&input)?;
    let mut plugins = Vec::new();
    let mut failures = Vec::new();
    for path in request
        .paths
        .into_iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "vst3"))
    {
        match scan_one(&path) {
            Ok(found) => plugins.extend(found),
            Err(error) => failures.push(error),
        }
    }
    stdout.write_all(&serde_json::to_vec(&Response { plugins, failures })?)?;
    stdout.flush()?;
    // Module/factory owners have been released by scan_bundle. As in the
    // audio child, skip process-exit static destructors after flushing the
    // response. NI's Qt globals can crash here even after a successful scan.
    float_plugin_sandbox::exit_plugin_child(Ok(()))
}
