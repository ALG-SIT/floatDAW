//! Shared Agent operations for third-party plug-in sounds (ADR-0111).

use crate::facade::{DesktopError, DesktopFacade};
use crate::plugin_catalog::PluginCatalogEntry;
use crate::plugin_presets::{self, PluginPreset, PresetHeader, PresetSource};
use float_core::{ApplyContext, Batch, Command, InstanceId, LoadPluginPreset, ProjectRevision};
use float_tools::{AgentToolDescription, ToolError, ToolErrorCode, ToolResult};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

const DEFAULT_LIMIT: usize = 30;
const MAX_LIMIT: usize = 100;
/// A scan older than this is refreshed on the next query.
const INDEX_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListArgs {
    /// Plug-in ID or name, for example "Massive X". Omit to search every plug-in.
    #[serde(default)]
    plugin: Option<String>,
    /// Words that must all appear in the preset name, bank, or tags, for example "dark bass".
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LoadArgs {
    /// Plug-in instance to load the sound into.
    instance_id: InstanceId,
    /// `preset_id` from list_plugin_presets.
    preset_id: String,
    expected_revision: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SaveArgs {
    /// Plug-in instance whose current sound is saved.
    instance_id: InstanceId,
    /// Name of the saved sound, for example "Grand Piano (Alicia's Keys)". It must
    /// not be in use: a saved sound is never overwritten by this operation.
    name: String,
}

fn description<T: JsonSchema>(name: &str, description: &str) -> AgentToolDescription {
    AgentToolDescription {
        method: name.to_owned(),
        description: description.to_owned(),
        parameters: serde_json::to_value(schemars::schema_for!(T))
            .unwrap_or_else(|_| json!({"type":"object", "additionalProperties":false})),
    }
}

pub(crate) fn descriptions() -> Vec<AgentToolDescription> {
    vec![
        description::<ListArgs>(
            "list_plugin_presets",
            "List sounds that load into installed third-party plug-ins without opening their window: NKS presets (Massive X, Super 8, UJAM, UAD, Waves, iZotope ...), VST3 presets, and sounds saved with save_plugin_preset. Filter by plug-in and words.",
        ),
        description::<LoadArgs>(
            "load_plugin_preset",
            "Load a sound from list_plugin_presets into a plug-in instance of the same plug-in, as one undoable edit.",
        ),
        description::<SaveArgs>(
            "save_plugin_preset",
            "Save the current sound of a third-party VST3 plug-in instance under a name so it can be loaded later without opening the plug-in window. Use it after the user chose a sound in a sample player such as Kontakt.",
        ),
    ]
}

pub(crate) fn requires_execution(method: &str) -> Option<bool> {
    Some(match method {
        "list_plugin_presets" => false,
        "load_plugin_preset" | "save_plugin_preset" => true,
        _ => return None,
    })
}

/// Scanned preset headers, shared by every caller in this process.
type Index = (PathBuf, Instant, SystemTime, Vec<PresetHeader>);
static INDEX: Mutex<Option<Index>> = Mutex::new(None);

/// Latest change to the sound library folder or one of its plug-in folders,
/// so sounds copied in by hand appear without waiting for the cache to expire.
fn library_changed(config_dir: &Path) -> Option<SystemTime> {
    let library = config_dir.join(plugin_presets::LIBRARY_DIR);
    let mut latest = std::fs::metadata(&library).ok()?.modified().ok()?;
    for entry in std::fs::read_dir(&library).ok()?.flatten() {
        if let Ok(modified) = entry.metadata().and_then(|metadata| metadata.modified()) {
            latest = latest.max(modified);
        }
    }
    Some(latest)
}

fn headers(config_dir: &Path, refresh: bool) -> Vec<PresetHeader> {
    let mut index = INDEX
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let changed = library_changed(config_dir);
    let fresh = index.as_ref().is_some_and(|(dir, scanned, scanned_at, _)| {
        dir == config_dir
            && scanned.elapsed() < INDEX_TTL
            && !refresh
            && changed.is_none_or(|changed| changed < *scanned_at)
    });
    if !fresh {
        let scanned_at = SystemTime::now();
        *index = Some((
            config_dir.to_owned(),
            Instant::now(),
            scanned_at,
            plugin_presets::scan(config_dir),
        ));
    }
    index
        .as_ref()
        .map(|(_, _, _, headers)| headers.clone())
        .unwrap_or_default()
}

fn invalid(field: &str, message: impl Into<String>) -> ToolError {
    ToolError::new(ToolErrorCode::Validation, message).with_detail("field", json!(field))
}

fn desktop_error(error: impl std::fmt::Display) -> ToolError {
    ToolError::new(ToolErrorCode::Internal, error.to_string())
}

fn map_error(error: DesktopError) -> ToolError {
    match error {
        DesktopError::Tool(error) => error,
        DesktopError::Service(float_engine::EngineServiceThreadError::Service(
            float_engine::EngineServiceError::Command(float_core::CommandError::StaleDraft {
                base,
                current,
            }),
        )) => ToolError::new(
            ToolErrorCode::StaleDraft,
            "The project changed before the sound was loaded. Nothing was changed.",
        )
        .with_detail("expected_revision", json!(base))
        .with_detail("current_revision", json!(current)),
        other => ToolError::new(ToolErrorCode::Internal, other.to_string()),
    }
}

fn decode<T: for<'de> Deserialize<'de>>(params: Value) -> ToolResult<T> {
    serde_json::from_value(params).map_err(|error| {
        ToolError::new(
            ToolErrorCode::Validation,
            format!("Operation parameters are invalid. ({error})"),
        )
    })
}

/// Executes one plug-in sound operation.
pub(crate) fn call(
    facade: &DesktopFacade,
    plugins: &[PluginCatalogEntry],
    config_dir: &Path,
    method: &str,
    params: Value,
    context: ApplyContext,
) -> ToolResult<Value> {
    match method {
        "list_plugin_presets" => list(plugins, config_dir, decode(params)?),
        "load_plugin_preset" => load(facade, plugins, config_dir, decode(params)?, context),
        "save_plugin_preset" => save(facade, plugins, config_dir, decode(params)?),
        _ => Err(ToolError::new(
            ToolErrorCode::NotFound,
            "Unknown plug-in sound operation.",
        )),
    }
}

fn plugin_filter<'a>(
    plugins: &'a [PluginCatalogEntry],
    wanted: &str,
) -> Vec<&'a PluginCatalogEntry> {
    let wanted = wanted.trim().to_lowercase();
    let exact: Vec<_> = plugins
        .iter()
        .filter(|plugin| plugin.id.to_lowercase() == wanted || plugin.name.to_lowercase() == wanted)
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    plugins
        .iter()
        .filter(|plugin| plugin.name.to_lowercase().contains(&wanted))
        .collect()
}

fn matches_words(preset: &PluginPreset, query: &str) -> bool {
    let haystack = format!(
        "{} {} {} {}",
        preset.name,
        preset.bank.join(" "),
        preset.tags.join(" "),
        preset.plugin_name
    )
    .to_lowercase();
    query
        .to_lowercase()
        .split_whitespace()
        .all(|word| haystack.contains(word))
}

fn sample_player(name: &str) -> bool {
    let name = name.to_lowercase();
    ["kontakt", "komplete kontrol", "battery"]
        .iter()
        .any(|player| name.contains(player))
}

fn list(plugins: &[PluginCatalogEntry], config_dir: &Path, args: ListArgs) -> ToolResult<Value> {
    let limit = args.limit.unwrap_or(DEFAULT_LIMIT);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(invalid(
            "limit",
            format!("limit must be between 1 and {MAX_LIMIT}."),
        ));
    }
    let selected = args
        .plugin
        .as_deref()
        .map(|wanted| plugin_filter(plugins, wanted));
    if let (Some(wanted), Some(selected)) = (args.plugin.as_deref(), &selected)
        && selected.is_empty()
    {
        return Err(ToolError::new(
            ToolErrorCode::NotFound,
            format!("No installed plug-in matches \"{wanted}\"."),
        )
        .with_detail("field", json!("plugin"))
        .with_hint("Call list_sounds to see installed plug-ins."));
    }
    let mut presets = plugin_presets::resolve(&headers(config_dir, false), plugins);
    if let Some(selected) = &selected {
        presets.retain(|preset| selected.iter().any(|plugin| plugin.id == preset.plugin_id));
    }
    if let Some(query) = args
        .query
        .as_deref()
        .filter(|query| !query.trim().is_empty())
    {
        presets.retain(|preset| matches_words(preset, query));
    }
    presets.sort_by(|left, right| {
        (left.source != PresetSource::Library)
            .cmp(&(right.source != PresetSource::Library))
            .then_with(|| left.plugin_name.cmp(&right.plugin_name))
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });
    let total = presets.len();
    let offset = args.offset.unwrap_or(0).min(total);
    let mut by_plugin = std::collections::BTreeMap::<&str, usize>::new();
    for preset in &presets {
        *by_plugin.entry(preset.plugin_name.as_str()).or_default() += 1;
    }
    let page: Vec<Value> = presets
        .iter()
        .skip(offset)
        .take(limit)
        .map(|preset| {
            json!({
                "preset_id": preset.preset_id,
                "name": preset.name,
                "plugin_id": preset.plugin_id,
                "plugin": preset.plugin_name,
                "source": preset.source,
                "bank": preset.bank,
                "tags": preset.tags,
            })
        })
        .collect();
    let mut result = json!({
        "total": total,
        "returned": page.len(),
        "next_offset": (offset + page.len() < total).then_some(offset + page.len()),
        "plugins": by_plugin.iter().map(|(name, count)| json!({"plugin": name, "presets": count})).collect::<Vec<_>>(),
        "presets": page,
    });
    let players: Vec<&str> = selected
        .iter()
        .flatten()
        .filter(|plugin| sample_player(&plugin.name))
        .map(|plugin| plugin.name.as_str())
        .collect();
    if !players.is_empty() {
        result["note"] = json!(format!(
            "{} keeps its instruments in encrypted library files that only the plug-in itself can open, so its sounds come only from states it produced: saved sounds here, or VST3 presets. When none fits, the user picks an instrument once in the plug-in window and save_plugin_preset keeps it for later requests.",
            players.join(", ")
        ));
    }
    Ok(result)
}

fn find_header(config_dir: &Path, preset_id: &str) -> Option<PresetHeader> {
    let find = |headers: Vec<PresetHeader>| {
        headers
            .into_iter()
            .find(|header| plugin_presets::preset_id(&header.path) == preset_id)
    };
    find(headers(config_dir, false)).or_else(|| find(headers(config_dir, true)))
}

fn load(
    facade: &DesktopFacade,
    plugins: &[PluginCatalogEntry],
    config_dir: &Path,
    args: LoadArgs,
    context: ApplyContext,
) -> ToolResult<Value> {
    let header = find_header(config_dir, args.preset_id.trim()).ok_or_else(|| {
        ToolError::new(ToolErrorCode::NotFound, "No preset has this preset_id.")
            .with_detail("field", json!("preset_id"))
            .with_hint("Call list_plugin_presets and use one of its preset_id values.")
    })?;
    let preset = plugin_presets::resolve(std::slice::from_ref(&header), plugins)
        .pop()
        .ok_or_else(|| {
            ToolError::new(
                ToolErrorCode::NotAvailable,
                "The plug-in this preset belongs to is not installed or is disabled.",
            )
        })?;
    let (project, _) = facade.project_snapshot().map_err(map_error)?;
    let effect = project
        .tracks()
        .iter()
        .flat_map(|track| track.chain())
        .find(|effect| effect.id() == args.instance_id)
        .ok_or_else(|| invalid("instance_id", "No plug-in instance has this ID."))?;
    let instance_plugin = crate::agent_music_operations::qualified_id(effect.plugin_id());
    if !instance_plugin.eq_ignore_ascii_case(&preset.plugin_id) {
        return Err(invalid(
            "preset_id",
            format!(
                "This preset is for {}, but the instance runs {}.",
                preset.plugin_name, instance_plugin
            ),
        )
        .with_hint("Load it into an instance of the same plug-in, or set that plug-in as the instrument first."));
    }
    let state = plugin_presets::read_state(&header)
        .map_err(|message| ToolError::new(ToolErrorCode::NotAvailable, message))?;
    let state_ref =
        float_persist::store_plugin_state(facade.project_dir(), &state).map_err(desktop_error)?;
    let commit = facade
        .apply_batch_with_context(
            Batch::new(
                format!("Load sound \"{}\"", preset.name),
                vec![Command::LoadPluginPreset(LoadPluginPreset {
                    instance: args.instance_id,
                    preset_ref: state_ref.hash,
                    clear_parameter_overrides: true,
                })],
            ),
            ProjectRevision::new(args.expected_revision),
            context,
        )
        .map_err(map_error)?;
    let saved = facade.save_project_result().is_ok();
    Ok(json!({
        "outcome": if saved { "committed" } else { "committed_save_failed" },
        "summary": format!("Loaded \"{}\" into {}.", preset.name, preset.plugin_name),
        "preset": {"preset_id": preset.preset_id, "name": preset.name, "plugin": preset.plugin_name},
        "history_entry_id": serde_json::to_value(commit.history_entry_id).unwrap_or(Value::Null),
        "base_revision": args.expected_revision,
        "revision": commit.revision,
    }))
}

fn save(
    facade: &DesktopFacade,
    plugins: &[PluginCatalogEntry],
    config_dir: &Path,
    args: SaveArgs,
) -> ToolResult<Value> {
    let file_name = plugin_presets::library_file_name(&args.name)
        .ok_or_else(|| invalid("name", "Give the sound a name."))?;
    // Saving captures every plug-in's current state into the project. A
    // deferred or incomplete capture leaves an older state in place, which
    // must not be saved under the new name.
    let saved = facade.save_project_result().map_err(|_| {
        ToolError::new(
            ToolErrorCode::PersistenceFailed,
            "The plug-in state could not be captured because the project could not be saved.",
        )
    })?;
    if saved.plugin_state_capture_deferred || saved.plugin_state_capture_incomplete {
        return Err(ToolError::new(
            ToolErrorCode::NotAvailable,
            "The plug-in's current sound could not be captured, so nothing was saved.",
        )
        .with_hint("Stop playback and recording, then try again."));
    }
    let (project, _) = facade.project_snapshot().map_err(map_error)?;
    let effect = project
        .tracks()
        .iter()
        .flat_map(|track| track.chain())
        .find(|effect| effect.id() == args.instance_id)
        .ok_or_else(|| invalid("instance_id", "No plug-in instance has this ID."))?;
    let plugin_id = crate::agent_music_operations::qualified_id(effect.plugin_id());
    let Some(class) = plugin_id.strip_prefix("vst3:") else {
        return Err(invalid(
            "instance_id",
            "Only VST3 plug-ins can be saved as sounds. Use the VST3 version of this plug-in.",
        ));
    };
    let state_ref = effect.state_ref().ok_or_else(|| {
        ToolError::new(
            ToolErrorCode::NotAvailable,
            "The plug-in did not report its state. Open its window once, then try again.",
        )
    })?;
    let state =
        float_persist::load_plugin_state(facade.project_dir(), state_ref).map_err(desktop_error)?;
    let plugin_name = plugins
        .iter()
        .find(|plugin| plugin.id.eq_ignore_ascii_case(&plugin_id))
        .map_or_else(|| class.to_owned(), |plugin| plugin.name.clone());
    let folder = config_dir.join(plugin_presets::LIBRARY_DIR).join(
        plugin_presets::library_file_name(&plugin_name).map_or_else(
            || class.to_owned(),
            |name| name.trim_end_matches(".vstpreset").to_owned(),
        ),
    );
    std::fs::create_dir_all(&folder).map_err(desktop_error)?;
    let path = folder.join(&file_name);
    let name_taken = || {
        invalid(
            "name",
            format!(
                "A saved {plugin_name} sound is already named \"{}\".",
                args.name.trim()
            ),
        )
        .with_hint("Choose another name. Saved sounds are not overwritten.")
    };
    if path.exists() {
        return Err(name_taken());
    }
    // Publish with a hard link so a sound saved concurrently under the same
    // name is never replaced.
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(
        &temporary,
        plugin_presets::encode_vst3_preset(class, &state),
    )
    .map_err(desktop_error)?;
    let published = std::fs::hard_link(&temporary, &path);
    let _ = std::fs::remove_file(&temporary);
    match published {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Err(name_taken()),
        Err(error) => return Err(desktop_error(error)),
    }
    headers(config_dir, true);
    Ok(json!({
        "preset_id": plugin_presets::preset_id(&path),
        "name": path.file_stem().map(|stem| stem.to_string_lossy().into_owned()),
        "plugin": plugin_name,
        "bytes": state.len(),
    }))
}
