//! Isolated plug-in metadata scanner for VST3 bundles and, with `--clap`, CLAP files.
//!
//! Scanning loads plug-in code, so it runs here and never in the engine or UI
//! process. Without the SDK bridge the scanner still answers, reporting each
//! candidate bundle by file name so the rest of the system degrades instead of
//! failing. One CLAP file per request keeps a crash attributable to that file.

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

/// Reads every descriptor of one CLAP file. The failure is a fixed category
/// code, so no path or vendor text crosses the pipe.
fn scan_one_clap(path: &PathBuf, plugins: &mut Vec<Plugin>, failures: &mut Vec<String>) {
    match float_clap_host_adapter::scan_clap_binary(path) {
        Ok(scan) => {
            plugins.extend(scan.descriptors.into_iter().map(|descriptor| Plugin {
                capability: match float_plugin::clap_capability(&descriptor.features) {
                    float_plugin::PluginCapability::Effect => "effect",
                    float_plugin::PluginCapability::Instrument => "instrument",
                    float_plugin::PluginCapability::MidiEffect => "midi_effect",
                },
                id: descriptor.id,
                name: descriptor.name,
                bundle_path: path.clone(),
            }));
            failures.extend(
                scan.rejected
                    .into_iter()
                    .map(|failure| failure.code().to_owned()),
            );
        }
        Err(failure) => failures.push(failure.code().to_owned()),
    }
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
    let clap = std::env::args().any(|argument| argument == "--clap");
    let extension = if clap { "clap" } else { "vst3" };
    let mut plugins = Vec::new();
    let mut failures = Vec::new();
    for path in request.paths.into_iter().filter(|path| {
        path.extension().is_some_and(|ext| {
            // The parent's CLAP search is case-insensitive (`X.CLAP`), so the child
            // must accept what it was handed; the VST3 comparison is unchanged.
            if clap {
                ext.eq_ignore_ascii_case(extension)
            } else {
                ext == extension
            }
        })
    }) {
        if clap {
            scan_one_clap(&path, &mut plugins, &mut failures);
            continue;
        }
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
