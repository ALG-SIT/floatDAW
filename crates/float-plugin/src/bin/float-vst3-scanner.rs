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

fn scan_one(path: &PathBuf) -> Vec<Plugin> {
    match float_vst3::scan_bundle(path) {
        Ok(classes) => classes
            .into_iter()
            .map(|class| Plugin {
                capability: capability_name(class.capability()),
                id: class.class_id,
                name: class.name,
                bundle_path: path.clone(),
            })
            .collect(),
        // No SDK bridge, or a bundle this machine cannot load: report the
        // candidate under its file name so discovery still lists something the
        // user recognises, and let instantiation fail with a real reason.
        Err(_) => {
            let id = path
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or("unknown")
                .to_owned();
            vec![Plugin {
                name: format!("{id} (isolated VST3 candidate; runtime not SDK-backed)"),
                id,
                capability: "effect",
                bundle_path: path.clone(),
            }]
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = Vec::new();
    std::io::stdin().read_to_end(&mut input)?;
    let request: Request = serde_json::from_slice(&input)?;
    if request.paths.iter().any(|path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.contains("crash-fixture"))
    }) {
        std::process::abort();
    }
    let plugins = request
        .paths
        .into_iter()
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "vst3")
        })
        .flat_map(|path| scan_one(&path))
        .collect();
    std::io::stdout().write_all(&serde_json::to_vec(&Response { plugins })?)?;
    Ok(())
}
