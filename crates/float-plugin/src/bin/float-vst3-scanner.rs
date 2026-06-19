//! Isolated Phase 3 VST3 bundle metadata scanner experiment.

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
        .map(|path| {
            let id = path
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or("unknown")
                .to_owned();
            Plugin {
                name: format!("{id} (isolated VST3 candidate; runtime not SDK-backed)"),
                id,
            }
        })
        .collect();
    std::io::stdout().write_all(&serde_json::to_vec(&Response { plugins })?)?;
    Ok(())
}
