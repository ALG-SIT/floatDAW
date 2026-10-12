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
    /// Current project revision returned by query_state. Reject saving a newer sound.
    expected_revision: u64,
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

fn desktop_error(_error: impl std::fmt::Display) -> ToolError {
    ToolError::new(
        ToolErrorCode::Internal,
        "The sound could not be stored or read.",
    )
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
            "The project changed before the sound operation. Nothing was changed.",
        )
        .with_detail("expected_revision", json!(base))
        .with_detail("current_revision", json!(current)),
        _ => ToolError::new(
            ToolErrorCode::Internal,
            "The sound operation could not be completed.",
        ),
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
        "save_plugin_preset" => save(facade, plugins, config_dir, decode(params)?, context),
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

/// Resolves bundle-path IDs used by older projects to a VST3 class ID.
fn canonical_plugin_id(id: &str, plugins: &[PluginCatalogEntry]) -> ToolResult<String> {
    let Some(class) = id.strip_prefix("vst3:") else {
        return Ok(id.to_owned());
    };
    let valid_class =
        |class: &str| class.len() == 32 && class.bytes().all(|b| b.is_ascii_hexdigit());
    if valid_class(class) {
        return Ok(id.to_owned());
    }
    let mut matching = plugins.iter().filter(|plugin| {
        plugin.backend == float_plugin::BackendKind::Vst3
            && plugin.bundle_path.as_deref() == Some(Path::new(class))
            && plugin.id.strip_prefix("vst3:").is_some_and(valid_class)
    });
    if let Some(plugin) = matching.next()
        && matching.next().is_none()
    {
        return Ok(plugin.id.clone());
    }
    Err(ToolError::new(
        ToolErrorCode::NotAvailable,
        "The plug-in's class ID could not be resolved. Rescan installed plug-ins and try again.",
    ))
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
    let instance_plugin = canonical_plugin_id(
        &crate::agent_music_operations::qualified_id(effect.plugin_id()),
        plugins,
    )?;
    if !instance_plugin.eq_ignore_ascii_case(&preset.plugin_id) {
        return Err(invalid(
            "preset_id",
            format!(
                "This preset is for {}, but the instance runs {}.",
                preset.plugin_name, "another plug-in"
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
            context.clone(),
        )
        .map_err(map_error)?;
    let saved = facade
        .save_project_result_with_context(Some(context.clone()))
        .is_ok();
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
    context: ApplyContext,
) -> ToolResult<Value> {
    let file_name = plugin_presets::library_file_name(&args.name)
        .ok_or_else(|| invalid("name", "Give the sound a name."))?;
    let (project, inspected_revision) = facade.project_snapshot().map_err(map_error)?;
    if inspected_revision.get() != args.expected_revision {
        return Err(map_error(DesktopError::Service(
            float_engine::EngineServiceThreadError::Service(
                float_engine::EngineServiceError::Command(float_core::CommandError::StaleDraft {
                    base: args.expected_revision,
                    current: inspected_revision.get(),
                }),
            ),
        )));
    }
    let effect = project
        .tracks()
        .iter()
        .flat_map(|track| track.chain())
        .find(|effect| effect.id() == args.instance_id)
        .ok_or_else(|| invalid("instance_id", "No plug-in instance has this ID."))?;
    let plugin_id = canonical_plugin_id(
        &crate::agent_music_operations::qualified_id(effect.plugin_id()),
        plugins,
    )?;
    let Some(class) = plugin_id.strip_prefix("vst3:") else {
        return Err(invalid(
            "instance_id",
            "Only VST3 plug-ins can be saved as sounds. Use the VST3 version of this plug-in.",
        ));
    };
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
    // Saving captures every plug-in's current state into the project. A
    // deferred or incomplete capture leaves an older state in place, which
    // must not be saved under the new name.
    let saved = facade
        .save_project_result_with_context_at_revision(Some(context), Some(inspected_revision))
        .map_err(|error| match error {
            DesktopError::Service(float_engine::EngineServiceThreadError::Service(
                float_engine::EngineServiceError::Command(float_core::CommandError::StaleDraft {
                    ..
                }),
            )) => map_error(error),
            _ => ToolError::new(
                ToolErrorCode::PersistenceFailed,
                "The plug-in state could not be captured because the project could not be saved.",
            ),
        })?;
    if saved.plugin_state_capture_deferred || saved.plugin_state_capture_incomplete {
        return Err(ToolError::new(
            ToolErrorCode::NotAvailable,
            "The plug-in's current sound could not be captured, so nothing was saved.",
        )
        .with_hint("Stop playback and recording, then try again."));
    }
    // Capture may advance the revision, so read the state reference again.
    let (captured_project, captured_revision) = facade.project_snapshot().map_err(map_error)?;
    if captured_revision != saved.manifest().project_revision() {
        return Err(ToolError::new(
            ToolErrorCode::StaleDraft,
            "The project changed before its captured sound was saved. Try again.",
        ));
    }
    let captured_effect = captured_project
        .tracks()
        .iter()
        .flat_map(|track| track.chain())
        .find(|effect| effect.id() == args.instance_id)
        .ok_or_else(|| invalid("instance_id", "No plug-in instance has this ID."))?;
    if canonical_plugin_id(
        &crate::agent_music_operations::qualified_id(captured_effect.plugin_id()),
        plugins,
    )? != plugin_id
    {
        return Err(ToolError::new(
            ToolErrorCode::StaleDraft,
            "The plug-in changed before its sound was saved.",
        ));
    }
    let state_ref = captured_effect.state_ref().ok_or_else(|| {
        ToolError::new(
            ToolErrorCode::NotAvailable,
            "The plug-in did not report its state. Open its window once, then try again.",
        )
    })?;
    let state =
        float_persist::load_plugin_state(facade.project_dir(), state_ref).map_err(desktop_error)?;
    // Publish with a hard link so a sound saved concurrently under the same
    // name is never replaced.
    std::fs::create_dir_all(&folder).map_err(desktop_error)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog(id: &str, bundle: &str) -> PluginCatalogEntry {
        PluginCatalogEntry {
            id: id.into(),
            backend: float_plugin::BackendKind::Vst3,
            name: "Test synth".into(),
            role: float_plugin::PluginCapability::Instrument,
            available: true,
            availability_reason: None,
            enabled: true,
            bundle_path: Some(PathBuf::from(bundle)),
        }
    }

    #[test]
    fn legacy_bundle_ids_resolve_only_to_an_unambiguous_valid_class() {
        let id = "vst3:5653544E694B386B6F6E74616B742038";
        let bundle = "/Library/Audio/Plug-Ins/VST3/Test.vst3";
        let plugins = [catalog(id, bundle)];
        assert_eq!(
            canonical_plugin_id(&format!("vst3:{bundle}"), &plugins).unwrap(),
            id
        );
        assert_eq!(canonical_plugin_id(id, &[]).unwrap(), id);
        assert!(canonical_plugin_id("vst3:/missing.vst3", &plugins).is_err());
        assert!(
            canonical_plugin_id(
                &format!("vst3:{bundle}"),
                &[catalog("vst3:invalid", bundle)]
            )
            .is_err()
        );
        assert!(
            canonical_plugin_id(
                &format!("vst3:{bundle}"),
                &[
                    plugins[0].clone(),
                    catalog("vst3:00000000000000000000000000000000", bundle)
                ]
            )
            .is_err()
        );
    }

    #[test]
    fn rejected_sound_save_does_not_capture_or_persist_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("project");
        let (service, runtime, _) =
            float_tools::open_project_service(&project_dir, "test").unwrap();
        drop(runtime);
        let production_path = project_dir.join("production-state.json");
        let production_before = br#"{ "sessions": {}, "branches": {} }"#;
        std::fs::write(&production_path, production_before).unwrap();
        let api = std::sync::Arc::new(float_tools::ToolApi::new_with_draft_store(
            std::sync::Arc::clone(&service),
            "preset-test",
            float_core::PermissionLevel::ExecuteSafe,
            Some(float_tools::ProjectPersistence::new(
                project_dir.clone(),
                "test",
            )),
            float_tools::DraftStore::default(),
        ));
        let facade = DesktopFacade::new(
            std::sync::Arc::clone(&service),
            api,
            project_dir,
            "test",
            None,
            Some(0),
            std::sync::Arc::new(Mutex::new(crate::facade::BackendStatusView::default())),
        );
        let before = facade.project_snapshot().unwrap().1;
        let context = ApplyContext::execute(
            float_core::Actor::AI {
                session_id: "test".into(),
            },
            float_core::Timestamp::new(1),
            float_core::CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 1),
        );
        assert!(
            save(
                &facade,
                &[],
                dir.path(),
                SaveArgs {
                    instance_id: InstanceId::from_uuid(uuid::Uuid::new_v4()),
                    name: "Sound".into(),
                    expected_revision: before.get(),
                },
                context.clone()
            )
            .is_err()
        );
        let stale = save(
            &facade,
            &[],
            dir.path(),
            SaveArgs {
                instance_id: InstanceId::from_uuid(uuid::Uuid::new_v4()),
                name: "Sound".into(),
                expected_revision: before.get() + 1,
            },
            context.clone(),
        )
        .unwrap_err();
        assert_eq!(stale.code(), ToolErrorCode::StaleDraft);
        let stale_save = facade
            .save_project_result_with_context_at_revision(
                Some(context),
                Some(ProjectRevision::new(before.get() + 1)),
            )
            .unwrap_err();
        assert_eq!(map_error(stale_save).code(), ToolErrorCode::StaleDraft);
        assert_eq!(std::fs::read(&production_path).unwrap(), production_before);
        assert_eq!(facade.project_snapshot().unwrap().1, before);
        assert!(!dir.path().join(plugin_presets::LIBRARY_DIR).exists());
        service.shutdown_shared().unwrap();
    }

    #[test]
    fn sound_save_requires_the_inspected_revision() {
        let instance_id = InstanceId::from_uuid(uuid::Uuid::new_v4());
        assert!(
            serde_json::from_value::<SaveArgs>(json!({
                "instance_id": instance_id, "name": "Sound",
            }))
            .is_err()
        );
        let args = serde_json::from_value::<SaveArgs>(json!({
            "instance_id": instance_id, "name": "Sound", "expected_revision": 42,
        }))
        .unwrap();
        assert_eq!(args.expected_revision, 42);
    }

    #[test]
    fn persistence_and_io_errors_do_not_disclose_paths() {
        let path = "/private/project/blobs/secret-state";
        let error = float_persist::SaveError::Io {
            operation: "read",
            path: path.into(),
            source: std::io::Error::other(format!("failed at {path}")),
        };
        let result = serde_json::to_string(&desktop_error(error)).unwrap();
        assert!(!result.contains(path));
        let result = serde_json::to_string(&desktop_error(std::io::Error::other(path))).unwrap();
        assert!(!result.contains(path));
    }
}
