//! Factory demo songs replayed from command manifests.
//!
//! Each demo is a directory under `factory/demos/<id>/` holding `demo.json` (an
//! ordered list of CommandBus batches) and the stems it imports. Building a demo
//! imports the media into the new project and applies every batch through the
//! CommandBus, so a demo is validated like any other edit and never needs a
//! third-party plug-in: songs made with external instruments ship as stems.
//! See `docs/adr/0099-factory-demo-manifests.md`.

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use float_core::{
    Actor, AddMediaAsset, ApplyContext, Batch, Command, CommandBus, CommandPolicy, MediaId,
    MixerState, PermissionLevel, Project, ProjectId, ProjectMeta, TempoMap, TimeSignature,
    Timestamp,
};
use serde::Deserialize;
use serde_json::Value;
use thiserror::Error;
use uuid::Uuid;

/// Factory demo identifiers in the order the project home lists them.
pub(crate) const DEMO_IDS: &[&str] = &["kaleido", "trailblazer", "fanfare", "pixel", "midnight"];

/// Environment override for the bundled `factory` resource directory.
pub const FACTORY_DIR_ENV: &str = "FLOAT_FACTORY_DIR";

/// Largest batch a manifest may apply at once.
const MAX_BATCH_COMMANDS: usize = 1024;

/// Errors raised while instantiating a factory demo.
#[derive(Debug, Error)]
pub enum DemoError {
    /// The bundled factory resources could not be located.
    #[error("the factory demo resources are not installed")]
    ResourcesMissing,
    /// The manifest could not be read or parsed.
    #[error("the factory demo manifest is invalid: {0}")]
    Manifest(String),
    /// A referenced media file could not be imported.
    #[error("a factory demo media file could not be imported")]
    Media(#[from] float_media::MediaError),
    /// A batch was rejected by the CommandBus.
    #[error("the factory demo could not be applied: {0}")]
    Apply(String),
}

#[derive(Deserialize)]
struct Manifest {
    format: u32,
    sample_rate: u32,
    media: Vec<ManifestMedia>,
    batches: Vec<ManifestBatch>,
}

#[derive(Deserialize)]
struct ManifestMedia {
    id: Uuid,
    #[serde(default)]
    file: Option<String>,
    #[serde(default)]
    factory: Option<String>,
}

#[derive(Deserialize)]
struct ManifestBatch {
    label: String,
    commands: Vec<Value>,
}

/// Whether `id` names a factory demo.
pub(crate) fn is_demo(id: &str) -> bool {
    DEMO_IDS.contains(&id)
}

/// Locates the bundled `factory` directory (stems, starter samples, manifests).
///
/// Packaged builds place it beside the executable's resources; development and
/// test builds fall back to the source tree.
pub fn factory_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = std::env::var_os(FACTORY_DIR_ENV) {
        candidates.push(PathBuf::from(dir));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("../Resources/factory"));
        candidates.push(dir.join("factory"));
        candidates.push(dir.join("../lib/Float DAW/factory"));
        candidates.push(dir.join("../lib/float-desktop/factory"));
    }
    candidates
        .push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/desktop/src-tauri/factory"));
    candidates
        .into_iter()
        .find(|dir| dir.join("demos").is_dir())
}

/// Returns the backend-qualified plug-ins a demo inserts.
pub(crate) fn required_plugins(id: &str) -> Result<Vec<String>, DemoError> {
    let manifest = read_manifest(id)?;
    let mut plugins: Vec<String> = manifest
        .batches
        .iter()
        .flat_map(|batch| &batch.commands)
        .filter(|command| command["kind"] == "insert_effect")
        .filter_map(|command| command["payload"]["plugin_id"].as_str().map(str::to_owned))
        .collect();
    plugins.sort();
    plugins.dedup();
    Ok(plugins)
}

fn read_manifest(id: &str) -> Result<Manifest, DemoError> {
    let dir = factory_dir().ok_or(DemoError::ResourcesMissing)?;
    let bytes = fs::read(dir.join("demos").join(id).join("demo.json"))
        .map_err(|_| DemoError::ResourcesMissing)?;
    let manifest: Manifest =
        serde_json::from_slice(&bytes).map_err(|error| DemoError::Manifest(error.to_string()))?;
    if manifest.format != 1 {
        return Err(DemoError::Manifest(format!(
            "unsupported format {}",
            manifest.format
        )));
    }
    Ok(manifest)
}

/// Resolves a manifest-relative path without leaving `root`.
fn contained(root: &Path, relative: &str) -> Result<PathBuf, DemoError> {
    let path = Path::new(relative);
    if relative.is_empty()
        || !path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
    {
        return Err(DemoError::Manifest(format!(
            "media path {relative:?} must stay inside the demo"
        )));
    }
    Ok(root.join(path))
}

/// Replaces every identifier with a fresh one so each new project owns its ids.
fn remap_ids(value: &mut Value, map: &mut HashMap<Uuid, Uuid>) {
    match value {
        // Whole identifiers and the parts of composite references such as
        // automation targets (`<instance>:<param>`, `track:<id>:fader`).
        Value::String(text) => {
            if text.len() < 36 {
                return;
            }
            let remapped: Vec<String> = text
                .split(':')
                .map(|part| match Uuid::parse_str(part) {
                    Ok(id) if !id.is_nil() && part.len() == 36 => {
                        map.entry(id).or_insert_with(Uuid::new_v4).to_string()
                    }
                    _ => part.to_owned(),
                })
                .collect();
            *text = remapped.join(":");
        }
        Value::Array(items) => items.iter_mut().for_each(|item| remap_ids(item, map)),
        Value::Object(fields) => fields.values_mut().for_each(|item| remap_ids(item, map)),
        _ => {}
    }
}

/// Builds a demo project in `project_dir` by importing its media and replaying its batches.
pub(crate) fn build_demo(id: &str, project_dir: &Path) -> Result<Project, DemoError> {
    let factory = factory_dir().ok_or(DemoError::ResourcesMissing)?;
    let demo_dir = factory.join("demos").join(id);
    let manifest = read_manifest(id)?;
    let rate = manifest.sample_rate;
    let meta = ProjectMeta::new(
        float_persist::SCHEMA_VERSION,
        ProjectId::from_uuid(Uuid::new_v4()),
        rate,
        TempoMap::constant(rate, 120.0).map_err(|e| DemoError::Manifest(e.to_string()))?,
        TimeSignature::new(4, 4).map_err(|e| DemoError::Manifest(e.to_string()))?,
    )
    .map_err(|e| DemoError::Manifest(e.to_string()))?;
    let project = Project::new(meta, vec![], MixerState::default(), vec![])
        .map_err(|e| DemoError::Manifest(e.to_string()))?;
    let mut bus = CommandBus::new(project);
    let mut ids = HashMap::new();

    let importer = float_media::MediaImportService::new(project_dir, rate);
    let mut media_commands = Vec::with_capacity(manifest.media.len());
    for media in &manifest.media {
        let path = match (&media.file, &media.factory) {
            (Some(file), None) => contained(&demo_dir, file)?,
            (None, Some(factory_file)) => contained(&factory, factory_file)?,
            _ => {
                return Err(DemoError::Manifest(
                    "each media entry needs exactly one of file or factory".into(),
                ));
            }
        };
        let fresh = *ids.entry(media.id).or_insert_with(Uuid::new_v4);
        let imported = importer.import_wav(&path, MediaId::from_uuid(fresh))?;
        media_commands.push(Command::AddMediaAsset(AddMediaAsset {
            asset: imported.asset().clone(),
        }));
    }
    let mut batches = Vec::with_capacity(manifest.batches.len() + 1);
    if !media_commands.is_empty() {
        batches.push(("Import demo media".to_owned(), media_commands));
    }
    for batch in manifest.batches {
        let mut commands = Vec::with_capacity(batch.commands.len());
        for mut value in batch.commands {
            remap_ids(&mut value, &mut ids);
            commands.push(
                serde_json::from_value::<Command>(value)
                    .map_err(|error| DemoError::Manifest(error.to_string()))?,
            );
        }
        batches.push((batch.label, commands));
    }
    for (index, (label, commands)) in batches.into_iter().enumerate() {
        if commands.is_empty() {
            continue;
        }
        if commands.len() > MAX_BATCH_COMMANDS {
            return Err(DemoError::Manifest(format!("batch {label:?} is too large")));
        }
        bus.apply_batch(
            Batch::new(label.clone(), commands),
            ApplyContext::execute(
                Actor::User,
                Timestamp::new(index as i64),
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, MAX_BATCH_COMMANDS),
            ),
        )
        .map_err(|error| DemoError::Apply(format!("{label}: {error}")))?;
    }
    Ok(bus.project().clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_paths_cannot_escape_their_directory() {
        let root = Path::new("/demo");
        assert!(contained(root, "stems/drums.m4a").is_ok());
        for bad in ["", "../secret", "stems/../../x", "/etc/passwd"] {
            assert!(contained(root, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn identifiers_are_remapped_consistently_and_nil_is_kept() {
        let a = Uuid::new_v4().to_string();
        let mut value = serde_json::json!({
            "track": a, "nested": [a.clone(), "00000000-0000-0000-0000-000000000000", "Drums"],
            "target": format!("{a}:filter_cutoff_hz"), "fader": format!("track:{a}:fader")
        });
        let mut map = HashMap::new();
        remap_ids(&mut value, &mut map);
        let fresh = value["track"].as_str().unwrap().to_owned();
        assert_ne!(fresh, a);
        assert_eq!(value["nested"][0], fresh.as_str());
        assert_eq!(value["nested"][1], "00000000-0000-0000-0000-000000000000");
        assert_eq!(value["nested"][2], "Drums");
        assert_eq!(
            value["target"],
            format!("{fresh}:filter_cutoff_hz").as_str()
        );
        assert_eq!(value["fader"], format!("track:{fresh}:fader").as_str());
    }
}
