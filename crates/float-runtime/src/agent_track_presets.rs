//! Reusable cross-project instrument, effect-chain, and send-bus presets.

use crate::facade::{DesktopError, DesktopFacade};
use crate::plugin_catalog::PluginCatalogEntry;
use crate::plugin_sound_library;
use float_core::{
    AddTrack, ApplyContext, Batch, Command, Db, InsertEffect, InstanceId, LoadPluginPreset,
    MediaId, Pan, PluginBusPort, PluginId, ProjectRevision, SetEffectEnabled, SetEffectParam,
    SetPluginMedia, SetTrackParam, TrackId, TrackKind, TrackParam, UpsertSend,
};
use float_media::{ImportOwnership, MediaImportService};
use float_tools::{AgentToolDescription, ToolError, ToolErrorCode, ToolResult};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use uuid::Uuid;

const PRESET_DIR: &str = "track-presets";
const MANIFEST_FILE: &str = "manifest.json";
const MANIFEST_VERSION: u32 = 1;
const MAX_MANIFEST_BYTES: u64 = 3 * 1024 * 1024;
const MAX_PRESET_BYTES: u64 = 512 * 1024 * 1024;
const MAX_STATE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_MEDIA_BYTES: u64 = 256 * 1024 * 1024;
const MAX_NODES: usize = 12;
const MAX_PLUGINS_PER_NODE: usize = 32;
const MAX_BATCH_COMMANDS: usize = 64;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SaveArgs {
    track_id: TrackId,
    name: String,
    expected_revision: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ListArgs {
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
    /// Existing empty track to receive the preset. Omit to create a new track.
    #[serde(default)]
    track_id: Option<TrackId>,
    /// Name for the new track when track_id is omitted.
    #[serde(default)]
    track_name: Option<String>,
    preset_id: String,
    expected_revision: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SearchArgs {
    #[serde(default)]
    query: Option<String>,
    #[serde(default)]
    source_id: Option<String>,
    #[serde(default)]
    kind: Option<SearchKind>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum SearchKind {
    Loop,
    PluginSound,
    TrackPreset,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct TrackPreset {
    version: u32,
    preset_id: String,
    name: String,
    track_kind: TrackKind,
    mix: SavedMix,
    plugins: Vec<SavedPlugin>,
    buses: Vec<SavedBus>,
    sends: Vec<SavedSend>,
    states: Vec<SavedState>,
    media: Vec<SavedMedia>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct SavedBus {
    name: String,
    mix: SavedMix,
    plugins: Vec<SavedPlugin>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct SavedMix {
    volume: Db,
    pan: Pan,
    mute: bool,
    solo: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct SavedPlugin {
    plugin_id: PluginId,
    params: BTreeMap<String, f64>,
    enabled: bool,
    state_hash: Option<String>,
    media_slots: Vec<Option<String>>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct SavedState {
    hash: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct SavedMedia {
    source_media_id: String,
    hash: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct SavedPort {
    plugin_index: usize,
    bus: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct SavedSend {
    source_node: usize,
    destination_node: usize,
    gain: Db,
    enabled: bool,
    pre_fader: bool,
    source_output: Option<SavedPort>,
    destination_input: Option<SavedPort>,
}

fn description<T: JsonSchema>(method: &str, summary: &str) -> AgentToolDescription {
    AgentToolDescription {
        method: method.to_owned(),
        description: summary.to_owned(),
        parameters: serde_json::to_value(schemars::schema_for!(T))
            .unwrap_or_else(|_| json!({"type":"object", "additionalProperties":false})),
    }
}

pub(crate) fn descriptions() -> Vec<AgentToolDescription> {
    vec![
        description::<SaveArgs>(
            "save_track_preset",
            "Save a track's instrument and effect chain, plug-in states, sampler media, and connected send-bus chain as a reusable cross-project preset.",
        ),
        description::<ListArgs>(
            "list_track_presets",
            "Find saved track-chain presets by name and page through the local library.",
        ),
        description::<LoadArgs>(
            "load_track_preset",
            "Create a track (or use an existing empty track), restore its instrument and effect chain, and recreate the saved send buses in one revision-checked undoable edit.",
        ),
        description::<SearchArgs>(
            "search_sounds",
            "Search approved loops, captured plug-in sounds, and saved track presets together using text-to-audio or a stable loop/plugin sound/preset ID as an audio-to-audio query. Results retain their stable IDs for loading.",
        ),
    ]
}

pub(crate) fn requires_execution(method: &str) -> Option<bool> {
    match method {
        "list_track_presets" | "search_sounds" => Some(false),
        "save_track_preset" | "load_track_preset" => Some(true),
        _ => None,
    }
}

pub(crate) fn call(
    facade: &DesktopFacade,
    plugins: &[PluginCatalogEntry],
    config_dir: &Path,
    method: &str,
    params: Value,
    context: ApplyContext,
) -> ToolResult<Value> {
    match method {
        "save_track_preset" => save_track_preset(facade, config_dir, decode(params)?, context),
        "list_track_presets" => list_track_presets(config_dir, decode(params)?),
        "load_track_preset" => {
            load_track_preset(facade, plugins, config_dir, decode(params)?, context)
        }
        "search_sounds" => search_sounds(plugins, config_dir, decode(params)?),
        _ => Err(ToolError::new(
            ToolErrorCode::NotFound,
            "Unknown sound operation.",
        )),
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

fn invalid(field: &str, message: impl Into<String>) -> ToolError {
    ToolError::new(ToolErrorCode::Validation, message).with_detail("field", json!(field))
}

fn desktop_error(_error: impl std::fmt::Display) -> ToolError {
    ToolError::new(
        ToolErrorCode::Internal,
        "The sound preset could not be stored or read.",
    )
}

pub(crate) fn map_error(error: DesktopError) -> ToolError {
    if let Some(refusal) = error.graph_activation_refusal() {
        return refusal;
    }
    match error {
        DesktopError::Tool(error) => error,
        DesktopError::Service(float_engine::EngineServiceThreadError::Service(
            float_engine::EngineServiceError::Command(float_core::CommandError::StaleDraft {
                base,
                current,
            }),
        )) => ToolError::new(
            ToolErrorCode::StaleDraft,
            "The project changed before the preset operation. Nothing was changed.",
        )
        .with_detail("expected_revision", json!(base))
        .with_detail("current_revision", json!(current)),
        _ => ToolError::new(
            ToolErrorCode::Internal,
            "The sound preset operation could not be completed.",
        ),
    }
}

fn preset_root(config_dir: &Path) -> PathBuf {
    config_dir.join(PRESET_DIR)
}

fn read_preset(directory: &Path) -> Result<TrackPreset, ToolError> {
    let root = directory.parent().ok_or_else(|| {
        ToolError::new(
            ToolErrorCode::NotFound,
            "No valid track preset has this preset_id.",
        )
    })?;
    if std::fs::symlink_metadata(directory).is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
        return Err(ToolError::new(
            ToolErrorCode::NotAvailable,
            "The saved preset directory is invalid.",
        ));
    }
    let canonical_root = root.canonicalize().map_err(desktop_error)?;
    let canonical_directory = directory.canonicalize().map_err(desktop_error)?;
    if !canonical_directory.starts_with(&canonical_root)
        || canonical_directory.parent() != Some(canonical_root.as_path())
    {
        return Err(ToolError::new(
            ToolErrorCode::NotAvailable,
            "The saved preset directory is invalid.",
        ));
    }
    let manifest_path = directory.join(MANIFEST_FILE);
    if std::fs::symlink_metadata(&manifest_path)
        .is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
        return Err(ToolError::new(
            ToolErrorCode::NotAvailable,
            "The saved preset manifest is invalid.",
        ));
    }
    let metadata = std::fs::metadata(&manifest_path).map_err(desktop_error)?;
    if metadata.len() > MAX_MANIFEST_BYTES {
        return Err(ToolError::new(
            ToolErrorCode::NotAvailable,
            "The saved preset is too large to read.",
        ));
    }
    let manifest_bytes = std::fs::read(manifest_path).map_err(desktop_error)?;
    if manifest_bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(ToolError::new(
            ToolErrorCode::NotAvailable,
            "The saved preset manifest is too large.",
        ));
    }
    let preset: TrackPreset = serde_json::from_slice(&manifest_bytes).map_err(desktop_error)?;
    if preset.version != MANIFEST_VERSION
        || preset.preset_id
            != directory
                .file_name()
                .and_then(|v| v.to_str())
                .unwrap_or_default()
    {
        return Err(ToolError::new(
            ToolErrorCode::NotAvailable,
            "The saved preset metadata is invalid.",
        ));
    }
    validate_manifest(&preset)?;
    if artifact_total(directory)? > MAX_PRESET_BYTES {
        return Err(ToolError::new(
            ToolErrorCode::NotAvailable,
            "The saved preset artifacts exceed the size limit.",
        ));
    }
    Ok(preset)
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_manifest(preset: &TrackPreset) -> Result<(), ToolError> {
    if preset.buses.len() + 1 > MAX_NODES
        || preset.plugins.len() > MAX_PLUGINS_PER_NODE
        || preset
            .buses
            .iter()
            .any(|bus| bus.plugins.len() > MAX_PLUGINS_PER_NODE)
    {
        return Err(ToolError::new(
            ToolErrorCode::NotAvailable,
            "The saved preset exceeds structural limits.",
        ));
    }
    let states = preset
        .states
        .iter()
        .map(|state| state.hash.as_str())
        .collect::<HashSet<_>>();
    if states.len() != preset.states.len()
        || preset.states.iter().any(|state| !valid_hash(&state.hash))
    {
        return Err(ToolError::new(
            ToolErrorCode::NotAvailable,
            "The saved preset state index is invalid.",
        ));
    }
    let media = preset
        .media
        .iter()
        .map(|media| (media.source_media_id.as_str(), media.hash.as_str()))
        .collect::<HashMap<_, _>>();
    if media.len() != preset.media.len()
        || preset.media.iter().any(|media| {
            !valid_hash(&media.hash)
                || Uuid::parse_str(&media.source_media_id).is_err()
                || Uuid::parse_str(&media.source_media_id)
                    .is_ok_and(|id| id.to_string() != media.source_media_id)
        })
    {
        return Err(ToolError::new(
            ToolErrorCode::NotAvailable,
            "The saved preset media index is invalid.",
        ));
    }
    let nodes = std::iter::once(&preset.plugins).chain(preset.buses.iter().map(|bus| &bus.plugins));
    for plugin in nodes.flatten() {
        if plugin
            .state_hash
            .as_ref()
            .is_some_and(|hash| !states.contains(hash.as_str()))
        {
            return Err(ToolError::new(
                ToolErrorCode::NotAvailable,
                "A plug-in state or media reference is missing from the saved preset.",
            ));
        }
        for key in plugin.media_slots.iter().flatten() {
            if !media.contains_key(key.as_str()) {
                return Err(ToolError::new(
                    ToolErrorCode::NotAvailable,
                    "A plug-in media reference is missing from the saved preset.",
                ));
            }
        }
    }
    if preset.sends.iter().any(|route| {
        route.source_node > preset.buses.len()
            || route.destination_node > preset.buses.len()
            || route.source_node == route.destination_node
            || route
                .source_output
                .as_ref()
                .is_some_and(|port| port.plugin_index >= node_len(preset, route.source_node))
            || route
                .destination_input
                .as_ref()
                .is_some_and(|port| port.plugin_index >= node_len(preset, route.destination_node))
    }) {
        return Err(ToolError::new(
            ToolErrorCode::NotAvailable,
            "The saved preset send graph is invalid.",
        ));
    }
    Ok(())
}

fn artifact_total(directory: &Path) -> Result<u64, ToolError> {
    fn visit(path: &Path, root: &Path, total: &mut u64) -> Result<(), ToolError> {
        for entry in std::fs::read_dir(path).map_err(desktop_error)? {
            let entry = entry.map_err(desktop_error)?;
            let file_type = entry.file_type().map_err(desktop_error)?;
            let candidate = entry.path();
            if file_type.is_symlink() {
                return Err(ToolError::new(
                    ToolErrorCode::NotAvailable,
                    "The saved preset contains a linked artifact.",
                ));
            }
            if file_type.is_dir() {
                visit(&candidate, root, total)?;
            } else if file_type.is_file() {
                let canonical = candidate.canonicalize().map_err(desktop_error)?;
                if !canonical.starts_with(root) {
                    return Err(ToolError::new(
                        ToolErrorCode::NotAvailable,
                        "The saved preset contains an artifact outside its directory.",
                    ));
                }
                *total = total
                    .checked_add(entry.metadata().map_err(desktop_error)?.len())
                    .filter(|sum| *sum <= MAX_PRESET_BYTES)
                    .ok_or_else(|| {
                        ToolError::new(
                            ToolErrorCode::NotAvailable,
                            "The saved preset artifacts exceed the size limit.",
                        )
                    })?;
            }
        }
        Ok(())
    }
    let canonical = directory.canonicalize().map_err(desktop_error)?;
    let mut total = 0;
    visit(directory, &canonical, &mut total)?;
    Ok(total)
}

fn node_len(preset: &TrackPreset, node: usize) -> usize {
    if node == 0 {
        preset.plugins.len()
    } else {
        preset
            .buses
            .get(node - 1)
            .map_or(0, |bus| bus.plugins.len())
    }
}

fn list_track_presets(config_dir: &Path, args: ListArgs) -> ToolResult<Value> {
    let limit = args.limit.unwrap_or(30);
    let offset = args.offset.unwrap_or(0);
    if !(1..=100).contains(&limit) || offset > 1_000_000 {
        return Err(invalid(
            "limit",
            "limit must be 1-100 and offset at most 1000000.",
        ));
    }
    let query = args.query.unwrap_or_default().trim().to_lowercase();
    let mut presets = std::fs::read_dir(preset_root(config_dir))
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| read_preset(&entry.path()).ok())
        .filter(|preset| query.is_empty() || preset.name.to_lowercase().contains(&query))
        .collect::<Vec<_>>();
    presets.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then_with(|| left.preset_id.cmp(&right.preset_id))
    });
    let total = presets.len();
    let page = presets.into_iter().skip(offset).take(limit).map(|preset| json!({
        "preset_id": preset.preset_id,
        "name": preset.name,
        "track_kind": preset.track_kind,
        "plugin_count": preset.plugins.len() + preset.buses.iter().map(|bus| bus.plugins.len()).sum::<usize>(),
        "send_bus_count": preset.buses.len(),
    })).collect::<Vec<_>>();
    Ok(json!({"total":total,"returned":page.len(),"presets":page}))
}

fn save_track_preset(
    facade: &DesktopFacade,
    config_dir: &Path,
    args: SaveArgs,
    context: ApplyContext,
) -> ToolResult<Value> {
    let name = args.name.trim();
    if name.is_empty() || name.len() > 120 || name.chars().any(char::is_control) {
        return Err(invalid(
            "name",
            "name must contain 1-120 visible characters.",
        ));
    }
    let (_, revision) = facade.project_snapshot().map_err(map_error)?;
    if revision.get() != args.expected_revision {
        return Err(stale_revision(args.expected_revision, revision.get()));
    }
    let captured = facade
        .save_project_result_with_context_at_revision(Some(context), Some(revision))
        .map_err(|error| match error {
            DesktopError::Service(float_engine::EngineServiceThreadError::Service(
                float_engine::EngineServiceError::Command(float_core::CommandError::StaleDraft {
                    base,
                    current,
                }),
            )) => stale_revision(base, current),
            _ => ToolError::new(
                ToolErrorCode::PersistenceFailed,
                "Plug-in state could not be captured for the track preset.",
            ),
        })?;
    let (project, captured_revision) = facade.project_snapshot().map_err(map_error)?;
    if captured_revision != captured.manifest().project_revision() {
        return Err(ToolError::new(
            ToolErrorCode::StaleDraft,
            "The project changed while plug-in states were being captured. Try again.",
        ));
    }
    let root_track = project
        .track(args.track_id)
        .ok_or_else(|| invalid("track_id", "No track has this ID."))?;
    if matches!(root_track.kind(), TrackKind::Master) {
        return Err(invalid(
            "track_id",
            "The master track cannot be saved as a track preset. Use save_plugin_preset on each supported AU or VST3 plug-in instead.",
        ));
    }
    if std::fs::read_dir(preset_root(config_dir))
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| read_preset(&entry.path()).ok())
        .any(|preset| preset.name.eq_ignore_ascii_case(name))
    {
        return Err(invalid("name", "A preset with this name already exists."));
    }
    let mut node_tracks = vec![root_track];
    let mut node_indices = HashMap::from([(args.track_id, 0usize)]);
    let mut send_routes = Vec::new();
    let mut cursor = 0;
    while cursor < node_tracks.len() {
        if node_tracks.len() > MAX_NODES {
            return Err(invalid(
                "track_id",
                "The connected send-bus graph exceeds the preset limit.",
            ));
        }
        let source = node_tracks[cursor];
        let outgoing = project
            .mixer()
            .sends()
            .iter()
            .filter(|route| route.source == source.id())
            .cloned()
            .collect::<Vec<_>>();
        for route in &outgoing {
            let destination = project
                .track(route.destination)
                .ok_or_else(|| invalid("track_id", "A send route references a missing track."))?;
            if destination.kind() != TrackKind::Bus {
                return Err(invalid(
                    "track_id",
                    "A send-bus preset cannot include a route to a non-bus track.",
                ));
            }
            let next_index = match node_indices.get(&destination.id()) {
                Some(index) => *index,
                None => {
                    let index = node_tracks.len();
                    node_indices.insert(destination.id(), index);
                    node_tracks.push(destination);
                    index
                }
            };
            send_routes.push((cursor, next_index, route.clone()));
        }
        cursor += 1;
    }
    // Built-in chains (including every reachable send bus) are fully described
    // by the captured project snapshot. An unrelated vendor plug-in whose
    // capture failed must not prevent saving them. The preset's own vendor
    // instances still require a fresh capture; an old state_ref is not proof
    // of the current vendor sound.
    let mut vendor_instances = node_tracks
        .iter()
        .flat_map(|track| track.chain())
        .filter(|effect| effect.plugin_id().backend != float_core::PluginBackendKind::BuiltIn)
        .map(|effect| effect.id())
        .peekable();
    let needs_vendor_state = vendor_instances.peek().is_some();
    let vendor_capture_failed = vendor_instances.any(|instance| {
        captured
            .plugin_state_capture_failed_instances
            .contains(&instance)
    });
    if needs_vendor_state && (captured.plugin_state_capture_deferred || vendor_capture_failed) {
        return Err(ToolError::new(
            ToolErrorCode::NotAvailable,
            "The current plug-in sound could not be captured, so the track preset was not saved.",
        )
        .with_hint("Stop playback and recording and check plug-in health, then try again."));
    }
    let preset_id = Uuid::new_v4().to_string();
    let parent = preset_root(config_dir);
    std::fs::create_dir_all(&parent).map_err(desktop_error)?;
    let temporary = parent.join(format!(".{preset_id}.tmp"));
    let destination = parent.join(&preset_id);
    std::fs::create_dir(&temporary).map_err(desktop_error)?;
    let result = build_preset_files(
        facade,
        &project,
        name,
        &preset_id,
        &node_tracks,
        &send_routes,
        &temporary,
    );
    match result {
        Ok(preset) => {
            let bytes = serde_json::to_vec_pretty(&preset).map_err(desktop_error)?;
            if bytes.len() as u64 > MAX_MANIFEST_BYTES {
                let _ = std::fs::remove_dir_all(&temporary);
                return Err(invalid(
                    "track_id",
                    "The saved preset exceeds the size limit.",
                ));
            }
            std::fs::write(temporary.join(MANIFEST_FILE), bytes).map_err(desktop_error)?;
            if artifact_total(&temporary)? > MAX_PRESET_BYTES {
                let _ = std::fs::remove_dir_all(&temporary);
                return Err(invalid(
                    "track_id",
                    "The saved preset artifacts exceed the size limit.",
                ));
            }
            let (_, publish_revision) = facade.project_snapshot().map_err(map_error)?;
            if publish_revision != captured_revision {
                let _ = std::fs::remove_dir_all(&temporary);
                return Err(ToolError::new(
                    ToolErrorCode::StaleDraft,
                    "The project changed before the track preset was published. Try again.",
                ));
            }
            if let Err(error) = std::fs::rename(&temporary, &destination) {
                let _ = std::fs::remove_dir_all(&temporary);
                return Err(desktop_error(error));
            }
            Ok(
                json!({"preset_id":preset_id,"name":name,"track_kind":preset.track_kind,"plugin_count":preset.plugins.len()+preset.buses.iter().map(|bus|bus.plugins.len()).sum::<usize>(),"send_bus_count":preset.buses.len()}),
            )
        }
        Err(error) => {
            let _ = std::fs::remove_dir_all(&temporary);
            Err(error)
        }
    }
}

fn build_preset_files(
    facade: &DesktopFacade,
    project: &float_core::Project,
    name: &str,
    preset_id: &str,
    tracks: &[&float_core::Track],
    routes: &[(usize, usize, float_core::SendRoute)],
    directory: &Path,
) -> ToolResult<TrackPreset> {
    let mut state_hashes = HashSet::new();
    let mut media_ids = HashSet::new();
    let mut media_records = Vec::new();
    let mut artifact_bytes = 0u64;
    let mut saved_nodes = Vec::with_capacity(tracks.len());
    for track in tracks {
        if track.chain().len() > MAX_PLUGINS_PER_NODE {
            return Err(invalid(
                "track_id",
                "A plug-in chain exceeds the preset limit.",
            ));
        }
        let mut saved_plugins = Vec::with_capacity(track.chain().len());
        for effect in track.chain() {
            let state_hash = if let Some(state_ref) = effect.state_ref() {
                if !valid_hash(&state_ref.hash) {
                    return Err(ToolError::new(
                        ToolErrorCode::NotAvailable,
                        "A plug-in state reference is invalid.",
                    ));
                }
                if !state_hashes.insert(state_ref.hash.clone()) {
                    Some(state_ref.hash.clone())
                } else {
                    let source_path = facade
                        .project_dir()
                        .join(float_persist::PLUGIN_STATE_DIR)
                        .join(&state_ref.hash);
                    let metadata = std::fs::metadata(&source_path).map_err(desktop_error)?;
                    if metadata.len() > MAX_STATE_BYTES {
                        return Err(ToolError::new(
                            ToolErrorCode::NotAvailable,
                            "A plug-in state blob exceeds the size limit.",
                        ));
                    }
                    artifact_bytes = artifact_bytes
                        .checked_add(metadata.len())
                        .filter(|sum| *sum <= MAX_PRESET_BYTES)
                        .ok_or_else(|| {
                            invalid(
                                "track_id",
                                "The saved preset artifacts exceed the size limit.",
                            )
                        })?;
                    let bytes = float_persist::load_plugin_state(facade.project_dir(), state_ref)
                        .map_err(desktop_error)?;
                    if bytes.len() as u64 > MAX_STATE_BYTES
                        || blake3::hash(&bytes).to_hex().as_str() != state_ref.hash
                    {
                        return Err(ToolError::new(
                            ToolErrorCode::NotAvailable,
                            "A plug-in state blob failed verification or exceeds the size limit.",
                        ));
                    }
                    std::fs::write(directory.join(&state_ref.hash), &bytes)
                        .map_err(desktop_error)?;
                    Some(state_ref.hash.clone())
                }
            } else {
                None
            };
            let mut media_slots = Vec::with_capacity(effect.media_slots().len());
            for media_id in effect.media_slots() {
                let Some(media_id) = media_id else {
                    media_slots.push(None);
                    continue;
                };
                let key = media_id.as_uuid().to_string();
                if media_ids.insert(key.clone()) {
                    let asset = project
                        .pool()
                        .iter()
                        .find(|asset| asset.id() == *media_id)
                        .ok_or_else(|| {
                            invalid(
                                "track_id",
                                "A plug-in media slot references a missing asset.",
                            )
                        })?;
                    let source =
                        float_persist::resolve_media_ref(facade.project_dir(), asset.proxy_ref())
                            .canonicalize()
                            .map_err(desktop_error)?;
                    let project_root =
                        facade.project_dir().canonicalize().map_err(desktop_error)?;
                    if !source.starts_with(&project_root) || !source.is_file() {
                        return Err(ToolError::new(
                            ToolErrorCode::NotAvailable,
                            "A plug-in media asset is not available inside the project.",
                        ));
                    }
                    let metadata = std::fs::metadata(&source).map_err(desktop_error)?;
                    if metadata.len() > MAX_MEDIA_BYTES {
                        return Err(invalid(
                            "track_id",
                            "A plug-in media asset exceeds the preset size limit.",
                        ));
                    }
                    artifact_bytes = artifact_bytes
                        .checked_add(metadata.len())
                        .filter(|sum| *sum <= MAX_PRESET_BYTES)
                        .ok_or_else(|| {
                            invalid(
                                "track_id",
                                "The saved preset artifacts exceed the size limit.",
                            )
                        })?;
                    let bytes = std::fs::read(source).map_err(desktop_error)?;
                    if bytes.len() as u64 > MAX_MEDIA_BYTES {
                        return Err(invalid(
                            "track_id",
                            "A plug-in media asset exceeds the preset size limit.",
                        ));
                    }
                    let hash = blake3::hash(&bytes).to_hex().to_string();
                    let media_dir = directory.join("media");
                    std::fs::create_dir_all(&media_dir).map_err(desktop_error)?;
                    std::fs::write(media_dir.join(format!("{hash}.wav")), bytes)
                        .map_err(desktop_error)?;
                    media_records.push(SavedMedia {
                        source_media_id: key.clone(),
                        hash,
                    });
                }
                media_slots.push(Some(key));
            }
            saved_plugins.push(SavedPlugin {
                plugin_id: effect.plugin_id().clone(),
                params: effect.params().clone(),
                enabled: effect.enabled(),
                state_hash,
                media_slots,
            });
        }
        saved_nodes.push(saved_plugins);
    }
    let saved_sends = routes
        .iter()
        .map(|(source_node, destination_node, route)| {
            Ok(SavedSend {
                source_node: *source_node,
                destination_node: *destination_node,
                gain: route.gain,
                enabled: route.enabled,
                pre_fader: route.pre_fader,
                source_output: route
                    .source_output
                    .as_ref()
                    .map(|port| port_to_saved(port, tracks[*source_node]))
                    .transpose()?,
                destination_input: route
                    .destination_input
                    .as_ref()
                    .map(|port| port_to_saved(port, tracks[*destination_node]))
                    .transpose()?,
            })
        })
        .collect::<ToolResult<Vec<_>>>()?;
    let mut state_list = state_hashes
        .into_iter()
        .map(|hash| SavedState { hash })
        .collect::<Vec<_>>();
    state_list.sort_by(|left, right| left.hash.cmp(&right.hash));
    media_records.sort_by(|left, right| left.source_media_id.cmp(&right.source_media_id));
    Ok(TrackPreset {
        version: MANIFEST_VERSION,
        preset_id: preset_id.to_owned(),
        name: name.to_owned(),
        track_kind: tracks[0].kind(),
        mix: mix_snapshot(tracks[0]),
        plugins: saved_nodes.first().cloned().unwrap_or_default(),
        buses: tracks
            .iter()
            .skip(1)
            .zip(saved_nodes.into_iter().skip(1))
            .map(|(track, plugins)| SavedBus {
                name: track.name().to_owned(),
                mix: mix_snapshot(track),
                plugins,
            })
            .collect(),
        sends: saved_sends,
        states: state_list,
        media: media_records,
    })
}

fn mix_snapshot(track: &float_core::Track) -> SavedMix {
    SavedMix {
        volume: track.volume(),
        pan: track.pan(),
        mute: track.mute(),
        solo: track.solo(),
    }
}

fn port_to_saved(port: &PluginBusPort, track: &float_core::Track) -> ToolResult<SavedPort> {
    let plugin_index = track
        .chain()
        .iter()
        .position(|effect| effect.id() == port.instance)
        .ok_or_else(|| invalid("track_id", "A send endpoint references a missing plug-in."))?;
    Ok(SavedPort {
        plugin_index,
        bus: port.bus,
    })
}

fn stale_revision(expected: u64, current: u64) -> ToolError {
    ToolError::new(
        ToolErrorCode::StaleDraft,
        "The project changed before the preset operation. Nothing was changed.",
    )
    .with_detail("expected_revision", json!(expected))
    .with_detail("current_revision", json!(current))
}

fn load_track_preset(
    facade: &DesktopFacade,
    plugins: &[PluginCatalogEntry],
    config_dir: &Path,
    args: LoadArgs,
    context: ApplyContext,
) -> ToolResult<Value> {
    let preset_id = args.preset_id.trim();
    if Uuid::parse_str(preset_id).is_err()
        || Uuid::parse_str(preset_id).is_ok_and(|id| id.to_string() != preset_id)
    {
        return Err(invalid("preset_id", "preset_id is invalid."));
    }
    let directory = preset_root(config_dir).join(preset_id);
    let preset = read_preset(&directory).map_err(|_| {
        ToolError::new(
            ToolErrorCode::NotFound,
            "No valid track preset has this preset_id.",
        )
    })?;
    let (project, revision) = facade.project_snapshot().map_err(map_error)?;
    if revision.get() != args.expected_revision {
        return Err(stale_revision(args.expected_revision, revision.get()));
    }
    let (target_id, create_target) = if let Some(track_id) = args.track_id {
        let target = project
            .track(track_id)
            .ok_or_else(|| invalid("track_id", "No track has this ID."))?;
        if target.kind() != preset.track_kind {
            return Err(invalid(
                "track_id",
                "The preset requires a track of the same kind.",
            ));
        }
        if matches!(target.kind(), TrackKind::Master) {
            return Err(invalid(
                "track_id",
                "The master track cannot receive a track preset.",
            ));
        }
        if !target.chain().is_empty()
            || project
                .mixer()
                .sends()
                .iter()
                .any(|route| route.source == track_id)
        {
            return Err(invalid(
                "track_id",
                "Loading onto an existing track requires an empty plug-in chain with no outgoing sends. Omit track_id to create a new track.",
            ));
        }
        (track_id, false)
    } else {
        (TrackId::from_uuid(Uuid::new_v4()), true)
    };
    let mut all_nodes = Vec::with_capacity(1 + preset.buses.len());
    all_nodes.push(&preset.plugins);
    all_nodes.extend(preset.buses.iter().map(|bus| &bus.plugins));
    if all_nodes.len() > MAX_NODES
        || all_nodes
            .iter()
            .any(|node| node.len() > MAX_PLUGINS_PER_NODE)
    {
        return Err(ToolError::new(
            ToolErrorCode::NotAvailable,
            "The track preset exceeds structural limits.",
        ));
    }
    let command_count = usize::from(create_target)
        + preset.buses.len()
        + all_nodes.len() * 4
        + all_nodes
            .iter()
            .map(|node| {
                node.iter()
                    .map(|plugin| {
                        2 + plugin.params.len()
                            + plugin.state_hash.is_some() as usize
                            + plugin.media_slots.len()
                    })
                    .sum::<usize>()
            })
            .sum::<usize>()
        + preset.media.len()
        + preset.sends.len();
    if command_count > MAX_BATCH_COMMANDS {
        return Err(invalid(
            "preset_id",
            "The preset requires more than 64 commands; nothing was loaded.",
        ));
    }
    for node in &all_nodes {
        for item in node.iter() {
            require_plugin_available(&item.plugin_id, plugins)?;
        }
    }
    let mut node_ids = Vec::with_capacity(all_nodes.len());
    node_ids.push(target_id);
    node_ids.extend(
        preset
            .buses
            .iter()
            .map(|_| TrackId::from_uuid(Uuid::new_v4())),
    );
    let mut commands = Vec::new();
    if create_target {
        let track_name = args
            .track_name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(&preset.name);
        if track_name.len() > 120 || track_name.chars().any(char::is_control) {
            return Err(invalid(
                "track_name",
                "track_name must contain at most 120 visible characters.",
            ));
        }
        commands.push(Command::AddTrack(AddTrack {
            id: target_id,
            kind: preset.track_kind,
            name: track_name.to_owned(),
        }));
    }
    let node_instances = all_nodes
        .iter()
        .map(|node| {
            node.iter()
                .map(|_| InstanceId::from_uuid(Uuid::new_v4()))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    for (index, node) in all_nodes.iter().enumerate() {
        if index > 0 {
            commands.push(Command::AddTrack(AddTrack {
                id: node_ids[index],
                kind: TrackKind::Bus,
                name: preset.buses[index - 1].name.clone(),
            }));
        }
        let track = node_ids[index];
        let mix = if index == 0 {
            &preset.mix
        } else {
            &preset.buses[index - 1].mix
        };
        commands.push(Command::SetTrackParam(SetTrackParam {
            track,
            value: TrackParam::Volume(mix.volume),
        }));
        commands.push(Command::SetTrackParam(SetTrackParam {
            track,
            value: TrackParam::Pan(mix.pan),
        }));
        commands.push(Command::SetTrackParam(SetTrackParam {
            track,
            value: TrackParam::Mute(mix.mute),
        }));
        commands.push(Command::SetTrackParam(SetTrackParam {
            track,
            value: TrackParam::Solo(mix.solo),
        }));
        for (plugin_index, item) in node.iter().enumerate() {
            commands.push(Command::InsertEffect(InsertEffect {
                track,
                instance: node_instances[index][plugin_index],
                plugin_id: qualified_plugin_id(&item.plugin_id),
                at: plugin_index,
            }));
        }
    }
    // State blobs and media are validated before importing assets or committing commands.
    let mut state_refs = HashMap::new();
    for state in &preset.states {
        let path = directory.join(&state.hash);
        if std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return Err(ToolError::new(
                ToolErrorCode::NotAvailable,
                "A preset plug-in state is linked outside its directory.",
            ));
        }
        let metadata = std::fs::metadata(&path).map_err(desktop_error)?;
        if metadata.len() > MAX_STATE_BYTES {
            return Err(ToolError::new(
                ToolErrorCode::NotAvailable,
                "A preset plug-in state exceeds the size limit.",
            ));
        }
        let bytes = std::fs::read(path).map_err(desktop_error)?;
        if blake3::hash(&bytes).to_hex().as_str() != state.hash {
            return Err(ToolError::new(
                ToolErrorCode::NotAvailable,
                "A preset plug-in state failed verification.",
            ));
        }
        let reference = float_persist::store_plugin_state(facade.project_dir(), &bytes)
            .map_err(desktop_error)?;
        state_refs.insert(state.hash.clone(), reference.hash);
    }
    for (node_index, node) in all_nodes.iter().enumerate() {
        for (plugin_index, item) in node.iter().enumerate() {
            if let Some(state_hash) = &item.state_hash {
                let preset_ref = state_refs.get(state_hash).ok_or_else(|| {
                    ToolError::new(
                        ToolErrorCode::NotAvailable,
                        "A preset state reference is missing.",
                    )
                })?;
                commands.push(Command::LoadPluginPreset(LoadPluginPreset {
                    instance: node_instances[node_index][plugin_index],
                    preset_ref: preset_ref.clone(),
                    clear_parameter_overrides: true,
                }));
            }
        }
    }
    if commands.len() > MAX_BATCH_COMMANDS {
        return Err(invalid(
            "preset_id",
            "The preset requires more than 64 commands; nothing was loaded.",
        ));
    }
    // Captured states are authoritative; apply saved display parameters afterward.
    for (node_index, node) in all_nodes.iter().enumerate() {
        for (plugin_index, item) in node.iter().enumerate() {
            let instance = node_instances[node_index][plugin_index];
            for (param_id, value) in &item.params {
                commands.push(Command::SetEffectParam(SetEffectParam {
                    instance,
                    param_id: param_id.clone(),
                    value: *value,
                }));
            }
            commands.push(Command::SetEffectEnabled(SetEffectEnabled {
                instance,
                enabled: item.enabled,
            }));
        }
    }
    let importer = MediaImportService::new(facade.project_dir(), project.meta().sample_rate());
    let mut imported = HashMap::<String, float_media::ImportedMedia>::new();
    for media in &preset.media {
        if imported.contains_key(&media.source_media_id) {
            continue;
        }
        let path = directory.join("media").join(format!("{}.wav", media.hash));
        if std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            return Err(ToolError::new(
                ToolErrorCode::NotAvailable,
                "A preset sampler media file is linked outside its directory.",
            ));
        }
        let metadata = std::fs::metadata(&path).map_err(desktop_error)?;
        if metadata.len() > MAX_MEDIA_BYTES {
            return Err(ToolError::new(
                ToolErrorCode::NotAvailable,
                "A preset sampler media file exceeds the size limit.",
            ));
        }
        let bytes = std::fs::read(&path).map_err(desktop_error)?;
        if bytes.len() as u64 > MAX_MEDIA_BYTES
            || blake3::hash(&bytes).to_hex().as_str() != media.hash
        {
            return Err(ToolError::new(
                ToolErrorCode::NotAvailable,
                "A preset sampler media file failed verification.",
            ));
        }
        let media_id = MediaId::from_uuid(Uuid::new_v4());
        let asset = importer
            .import_wav_observed_revertible(
                &path,
                media_id,
                ImportOwnership::CopyOriginal,
                &float_media::NoopImportObserver,
            )
            .map_err(desktop_error)?;
        commands.push(Command::AddMediaAsset(float_core::AddMediaAsset {
            asset: asset.asset().clone(),
        }));
        imported.insert(media.source_media_id.clone(), asset);
    }
    for (node_index, node) in all_nodes.iter().enumerate() {
        for (plugin_index, item) in node.iter().enumerate() {
            for (slot, media_key) in item.media_slots.iter().enumerate() {
                let media = media_key
                    .as_ref()
                    .and_then(|key| imported.get(key))
                    .map(|asset| asset.asset().id());
                commands.push(Command::SetPluginMedia(SetPluginMedia {
                    instance: node_instances[node_index][plugin_index],
                    slot: slot as u32,
                    media,
                }));
            }
        }
    }
    for route in &preset.sends {
        if route.source_node >= node_ids.len()
            || route.destination_node >= node_ids.len()
            || route.source_node == route.destination_node
        {
            return Err(ToolError::new(
                ToolErrorCode::NotAvailable,
                "The preset send graph is invalid.",
            ));
        }
        let source = node_ids[route.source_node];
        let destination = node_ids[route.destination_node];
        commands.push(Command::UpsertSend(UpsertSend {
            source,
            destination,
            gain: route.gain,
            enabled: route.enabled,
            pre_fader: route.pre_fader,
            source_output: route
                .source_output
                .as_ref()
                .map(|port| remap_port(port, &node_instances[route.source_node]))
                .transpose()?,
            destination_input: route
                .destination_input
                .as_ref()
                .map(|port| remap_port(port, &node_instances[route.destination_node]))
                .transpose()?,
        }));
    }
    // A stale revision or rejected command drops the revertible media leases and leaves
    // the project untouched. All project changes are represented by this one batch.
    let commit = facade
        .apply_batch_with_context(
            Batch::new(format!("Load track preset \"{}\"", preset.name), commands),
            ProjectRevision::new(args.expected_revision),
            context,
        )
        .map_err(map_error)?;
    for asset in imported.values() {
        asset.retain_artifacts();
    }
    Ok(json!({
        "outcome":"committed",
        "preset_id":preset.preset_id,
        "name":preset.name,
        "track_id":target_id,
        "send_bus_tracks":node_ids.iter().skip(1).collect::<Vec<_>>(),
        "history_entry_id":commit.history_entry_id,
        "base_revision":args.expected_revision,
        "revision":commit.revision,
    }))
}

fn require_plugin_available(
    plugin_id: &PluginId,
    plugins: &[PluginCatalogEntry],
) -> ToolResult<()> {
    let id =
        crate::agent_plugin_presets::canonical_plugin_id(&qualified_plugin_id(plugin_id), plugins)?;
    let available = plugins
        .iter()
        .any(|plugin| plugin.id == id && plugin.available && plugin.enabled);
    if available {
        Ok(())
    } else {
        Err(ToolError::new(
            ToolErrorCode::NotAvailable,
            "A plug-in required by this preset is not installed or enabled.",
        )
        .with_detail("plugin_id", json!(id)))
    }
}

fn qualified_plugin_id(plugin_id: &PluginId) -> String {
    crate::agent_music_operations::qualified_id(plugin_id)
}

fn remap_port(port: &SavedPort, instances: &[InstanceId]) -> ToolResult<PluginBusPort> {
    let instance = instances.get(port.plugin_index).copied().ok_or_else(|| {
        ToolError::new(
            ToolErrorCode::NotAvailable,
            "A preset send endpoint is invalid.",
        )
    })?;
    Ok(PluginBusPort {
        instance,
        bus: port.bus,
    })
}

fn search_sounds(
    plugin_catalog: &[PluginCatalogEntry],
    config_dir: &Path,
    args: SearchArgs,
) -> ToolResult<Value> {
    let query = args
        .query
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let source_id = args
        .source_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if query.is_some() == source_id.is_some() {
        return Err(invalid(
            "query",
            "Provide exactly one of query or source_id.",
        ));
    }
    if query.is_some_and(|value| value.len() > 4_000) {
        return Err(invalid("query", "query must contain at most 4000 bytes."));
    }
    let limit = args.limit.unwrap_or(20);
    if !(1..=100).contains(&limit) {
        return Err(invalid("limit", "limit must be between 1 and 100."));
    }
    let (query_embedding, embedding_error) = if let Some(query) = query {
        if crate::sound_embedding::active_audio_space_for(config_dir).is_ok() {
            match crate::sound_embedding::embed_text_for(config_dir, query) {
                Ok(embedding) => (Some(embedding), None),
                Err(error) => (None, Some(error.code)),
            }
        } else {
            (None, Some("not_available".to_owned()))
        }
    } else {
        let id = source_id.expect("validated source_id");
        let (path, saved_embedding) = if id.starts_with("loop:") {
            (
                Some(
                    crate::loop_search::approved_path_for_id(config_dir, id).map_err(|_| {
                        ToolError::new(
                            ToolErrorCode::NotFound,
                            "No current approved loop has this stable ID.",
                        )
                        .with_detail("field", json!("source_id"))
                    })?,
                ),
                crate::loop_search::embedding_for_id(config_dir, id),
            )
        } else {
            if Uuid::parse_str(id).is_ok() {
                let preset = read_preset(&preset_root(config_dir).join(id)).map_err(|_| {
                    ToolError::new(
                        ToolErrorCode::NotFound,
                        "No valid track preset has this stable ID.",
                    )
                    .with_detail("field", json!("source_id"))
                })?;
                match find_preset_preview(config_dir, &preset) {
                    Some((path, embedding)) => (Some(path), embedding),
                    None => (None, None),
                }
            } else {
                let (manifest, _) = plugin_sound_library::captured_sound_by_id(config_dir, id)
                    .ok_or_else(|| {
                        ToolError::new(
                            ToolErrorCode::NotFound,
                            "No captured plug-in sound has this stable ID.",
                        )
                        .with_detail("field", json!("source_id"))
                    })?;
                if manifest.status != "ready" || !plugin_sound_library::is_ready(config_dir, id) {
                    return Err(ToolError::new(
                        ToolErrorCode::NotAvailable,
                        "This captured plug-in sound has no verified preview for audio search.",
                    ));
                }
                (
                    plugin_sound_library::preview_snapshot(config_dir, id).map(|(path, _)| path),
                    manifest.embedding,
                )
            }
        };
        let active_space = crate::sound_embedding::active_audio_space_for(config_dir).ok();
        match saved_embedding.filter(|embedding| {
            active_space
                .as_ref()
                .is_some_and(|space| embedding.matches_space(space))
        }) {
            Some(embedding) => (Some(embedding), None),
            None => match path {
                Some(path) => match crate::sound_embedding::embed_audio_for(config_dir, &path) {
                    Ok(embedding) => (Some(embedding), None),
                    Err(error) => (None, Some(error.code)),
                },
                None => (None, Some("preview_unavailable".to_owned())),
            },
        }
    };

    let mut results = Vec::<Value>::new();
    let query_words = query
        .unwrap_or_default()
        .to_lowercase()
        .split_whitespace()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let include_loops = args
        .kind
        .is_none_or(|kind| matches!(kind, SearchKind::Loop));
    let include_plugin_sounds = args
        .kind
        .is_none_or(|kind| matches!(kind, SearchKind::PluginSound));
    let include_track_presets = args
        .kind
        .is_none_or(|kind| matches!(kind, SearchKind::TrackPreset));

    if include_loops {
        // Text search already ranks loops by both semantic similarity and
        // lexical metadata. Running the independent embedding-only search as
        // well would revalidate every indexed path and file stamp a second
        // time. Audio queries have no lexical query, so use the vector path.
        let loop_results = if let Some(query) = query {
            crate::loop_search::search(config_dir, query, limit)
        } else if let Some(embedding) = &query_embedding {
            crate::loop_search::search_by_embedding(config_dir, embedding, limit)
        } else {
            Ok(Value::Null)
        };
        if let Ok(result) = loop_results {
            results.extend(normalize_loop_search_results(&result, source_id));
        }
    }
    if include_plugin_sounds {
        for (manifest, _) in plugin_sound_library::list_captured_sounds(config_dir) {
            if manifest.status != "ready"
                || !plugin_sound_library::is_ready(config_dir, &manifest.sound_id)
            {
                continue;
            }
            if source_id == Some(manifest.sound_id.as_str()) {
                continue;
            }
            let words = format!(
                "{} {} {} {}",
                manifest.name,
                manifest.plugin_name,
                manifest.vendor.as_deref().unwrap_or(""),
                manifest.analysis
            )
            .to_lowercase();
            let lexical =
                !query_words.is_empty() && query_words.iter().all(|word| words.contains(word));
            let similarity = query_embedding.as_ref().and_then(|query| {
                let saved = manifest.embedding.as_ref()?;
                saved
                    .same_space(query)
                    .then(|| cosine_similarity(&query.vector, &saved.vector))
                    .flatten()
            });
            if !lexical && similarity.is_none() {
                continue;
            }
            let available = crate::agent_plugin_presets::canonical_plugin_id(
                &manifest.plugin_id,
                plugin_catalog,
            )
            .ok()
            .is_some_and(|id| {
                plugin_catalog.iter().any(|plugin| {
                    plugin.id.eq_ignore_ascii_case(&id) && plugin.available && plugin.enabled
                })
            });
            results.push(json!({
                "kind":"plugin_sound",
                "stable_id":manifest.sound_id,
                "name":manifest.name,
                "plugin":manifest.plugin_name,
                "plugin_id":manifest.plugin_id,
                "ready":true,
                "usable":available,
                "availability":if available {Value::Null} else {json!("plug-in_missing_or_disabled")},
                "similarity":similarity,
                "lexical":lexical,
                "analysis":manifest.analysis,
            }));
        }
    }
    if include_track_presets {
        let presets = std::fs::read_dir(preset_root(config_dir))
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter_map(|entry| read_preset(&entry.path()).ok());
        let captured = plugin_sound_library::list_captured_sounds(config_dir);
        for preset in presets {
            if source_id == Some(preset.preset_id.as_str()) {
                continue;
            }
            let plugins = std::iter::once(&preset.plugins)
                .chain(preset.buses.iter().map(|bus| &bus.plugins))
                .flatten()
                .collect::<Vec<_>>();
            let plugin_labels = plugins
                .iter()
                .map(|plugin| plugin.plugin_id.id.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let bus_labels = preset
                .buses
                .iter()
                .map(|bus| bus.name.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let words = format!(
                "{} {:?} {} {}",
                preset.name, preset.track_kind, plugin_labels, bus_labels
            )
            .to_lowercase();
            let lexical =
                !query_words.is_empty() && query_words.iter().all(|word| words.contains(word));
            let similarity = query_embedding.as_ref().and_then(|query| {
                plugins
                    .iter()
                    .filter_map(|plugin| {
                        let hash = plugin.state_hash.as_deref()?;
                        captured
                            .iter()
                            .filter(|(sound, _)| {
                                sound.status == "ready"
                                    && sound.state_hash == hash
                                    && sound.plugin_id.ends_with(&plugin.plugin_id.id)
                            })
                            .filter_map(|(sound, _)| sound.embedding.as_ref())
                            .filter(|embedding| embedding.same_space(query))
                            .filter_map(|embedding| {
                                cosine_similarity(&query.vector, &embedding.vector)
                            })
                            .max_by(f32::total_cmp)
                    })
                    .max_by(f32::total_cmp)
            });
            if !lexical && similarity.is_none() {
                continue;
            }
            let unavailable_plugins = plugins
                .iter()
                .filter_map(|saved| {
                    require_plugin_available(&saved.plugin_id, plugin_catalog)
                        .err()
                        .map(|_| qualified_plugin_id(&saved.plugin_id))
                })
                .collect::<Vec<_>>();
            results.push(json!({"kind":"track_preset","stable_id":preset.preset_id,"name":preset.name,"track_kind":preset.track_kind,"plugin_count":plugins.len(),"send_bus_count":preset.buses.len(),"plugins_usable":unavailable_plugins.is_empty(),"unavailable_plugins":unavailable_plugins,"preview_scope":"single_plugin_state_proxy_not_full_chain","similarity":similarity,"lexical":lexical}));
        }
    }
    results.sort_by(|left, right| {
        let left_similarity = left["similarity"].as_f64();
        let right_similarity = right["similarity"].as_f64();
        right_similarity
            .is_some()
            .cmp(&left_similarity.is_some())
            .then_with(|| {
                right_similarity
                    .unwrap_or(-2.0)
                    .total_cmp(&left_similarity.unwrap_or(-2.0))
            })
            .then_with(|| {
                right["lexical"]
                    .as_bool()
                    .unwrap_or(false)
                    .cmp(&left["lexical"].as_bool().unwrap_or(false))
            })
            .then_with(|| {
                left["name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_lowercase()
                    .cmp(&right["name"].as_str().unwrap_or_default().to_lowercase())
            })
            .then_with(|| left["stable_id"].as_str().cmp(&right["stable_id"].as_str()))
    });
    results.dedup_by(|left, right| {
        left["stable_id"] == right["stable_id"] && left["kind"] == right["kind"]
    });
    let total = results.len();
    results.truncate(limit);
    let semantic = results
        .iter()
        .any(|result| result["similarity"].is_number());
    Ok(json!({
        "total":total,
        "returned":results.len(),
        "results":results,
        "query_kind":if source_id.is_some() { "audio" } else { "text" },
        "search":{"semantic":semantic,"degraded":!semantic,"reason":if semantic {Value::Null} else {json!(embedding_error.unwrap_or_else(|| "no_vectors_in_matching_embedding_space".to_owned()))},
            "model_id":query_embedding.as_ref().map(|embedding| &embedding.model_id),
            "model_revision":query_embedding.as_ref().map(|embedding| &embedding.revision),
            "normalization":query_embedding.as_ref().map(|embedding| &embedding.normalization),
            "similarity_metric":if semantic {"cosine_similarity"} else {"metadata_match"}},
    }))
}

fn find_preset_preview(
    config_dir: &Path,
    preset: &TrackPreset,
) -> Option<(PathBuf, Option<crate::sound_embedding::SoundEmbedding>)> {
    let plugins = std::iter::once(&preset.plugins)
        .chain(preset.buses.iter().map(|bus| &bus.plugins))
        .flatten();
    let captured = plugin_sound_library::list_captured_sounds(config_dir);
    plugins
        .filter_map(|plugin| {
            let hash = plugin.state_hash.as_deref()?;
            captured
                .iter()
                .find(|(sound, _)| {
                    sound.status == "ready"
                        && sound.state_hash == hash
                        && sound.plugin_id.ends_with(&plugin.plugin_id.id)
                })
                .and_then(|(sound, _)| {
                    plugin_sound_library::is_ready(config_dir, &sound.sound_id)
                        .then(|| (sound.sound_id.clone(), sound.embedding.clone()))
                })
        })
        .find_map(|(sound_id, embedding)| {
            plugin_sound_library::preview_snapshot(config_dir, &sound_id)
                .map(|(path, _)| (path, embedding))
        })
}

fn normalize_loop_search_results(result: &Value, source_id: Option<&str>) -> Vec<Value> {
    result["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|source| {
            let mut item = source.clone();
            if item["stable_id"].is_null() {
                item["stable_id"] = item["id"].clone();
            }
            if source_id == item["stable_id"].as_str() {
                return None;
            }
            item["kind"] = json!("loop");
            item.as_object_mut().map(|object| object.remove("path"));
            item.as_object_mut().map(|object| object.remove("folder"));
            Some(item)
        })
        .collect()
}

fn cosine_similarity(left: &[f32], right: &[f32]) -> Option<f32> {
    if left.len() != right.len() || left.is_empty() {
        return None;
    }
    let (mut dot, mut left_norm, mut right_norm) = (0.0_f64, 0.0_f64, 0.0_f64);
    for (&a, &b) in left.iter().zip(right) {
        if !a.is_finite() || !b.is_finite() {
            return None;
        }
        dot += f64::from(a) * f64::from(b);
        left_norm += f64::from(a).powi(2);
        right_norm += f64::from(b).powi(2);
    }
    (left_norm > f64::EPSILON && right_norm > f64::EPSILON)
        .then_some((dot / (left_norm.sqrt() * right_norm.sqrt())) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_contracts_require_execution_only_for_saved_preset_edits() {
        assert_eq!(requires_execution("save_track_preset"), Some(true));
        assert_eq!(requires_execution("load_track_preset"), Some(true));
        assert_eq!(requires_execution("list_track_presets"), Some(false));
        assert_eq!(requires_execution("search_sounds"), Some(false));
        assert_eq!(requires_execution("unknown"), None);
    }

    #[test]
    fn track_preset_manifest_round_trips_plugin_state_and_send_ports() {
        let preset = TrackPreset {
            version: MANIFEST_VERSION,
            preset_id: "preset-id".to_owned(),
            name: "Wide Pad".to_owned(),
            track_kind: TrackKind::Midi,
            mix: SavedMix {
                volume: Db::UNITY,
                pan: Pan::CENTER,
                mute: false,
                solo: false,
            },
            plugins: vec![SavedPlugin {
                plugin_id: PluginId {
                    backend: float_core::PluginBackendKind::BuiltIn,
                    id: "float.synth".to_owned(),
                },
                params: BTreeMap::from([("attack".to_owned(), 0.25)]),
                enabled: true,
                state_hash: Some("ab".repeat(32)),
                media_slots: vec![],
            }],
            buses: vec![SavedBus {
                name: "Reverb Bus".to_owned(),
                mix: SavedMix {
                    volume: Db::UNITY,
                    pan: Pan::CENTER,
                    mute: false,
                    solo: false,
                },
                plugins: vec![],
            }],
            sends: vec![SavedSend {
                source_node: 0,
                destination_node: 1,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: Some(SavedPort {
                    plugin_index: 0,
                    bus: 1,
                }),
                destination_input: None,
            }],
            states: vec![SavedState {
                hash: "ab".repeat(32),
            }],
            media: vec![],
        };
        let decoded: TrackPreset =
            serde_json::from_slice(&serde_json::to_vec(&preset).unwrap()).unwrap();
        assert_eq!(decoded.plugins[0].state_hash, preset.plugins[0].state_hash);
        assert_eq!(decoded.sends[0].source_output.as_ref().unwrap().bus, 1);
        assert_eq!(decoded.buses[0].name, "Reverb Bus");
    }

    #[test]
    fn cosine_similarity_rejects_invalid_or_zero_vectors() {
        assert_eq!(cosine_similarity(&[1.0, 0.0], &[1.0, 0.0]), Some(1.0));
        assert_eq!(cosine_similarity(&[0.0, 0.0], &[1.0, 0.0]), None);
        assert_eq!(cosine_similarity(&[f32::NAN], &[1.0]), None);
    }

    #[test]
    fn loop_search_results_keep_semantic_fields_and_exclude_source_id() {
        let result = json!({"results": [
            {"id": "loop:one", "similarity": 0.9, "lexical": 0.5, "path": "/private/a.wav", "folder": "/private"},
            {"kind": "loop", "stable_id": "loop:source", "similarity": 1.0, "analysis": {}}
        ]});
        let normalized = normalize_loop_search_results(&result, Some("loop:source"));

        assert_eq!(normalized.len(), 1);
        assert_eq!(normalized[0]["stable_id"], "loop:one");
        assert_eq!(normalized[0]["kind"], "loop");
        assert_eq!(normalized[0]["similarity"], 0.9);
        assert_eq!(normalized[0]["lexical"], 0.5);
        assert!(normalized[0].get("path").is_none());
        assert!(normalized[0].get("folder").is_none());
    }

    #[test]
    fn manifest_validation_rejects_missing_references_and_conflicting_media_ids() {
        let media_id = Uuid::new_v4().to_string();
        let mut preset = TrackPreset {
            version: MANIFEST_VERSION,
            preset_id: Uuid::new_v4().to_string(),
            name: "Test".to_owned(),
            track_kind: TrackKind::Audio,
            mix: SavedMix {
                volume: Db::UNITY,
                pan: Pan::CENTER,
                mute: false,
                solo: false,
            },
            plugins: vec![SavedPlugin {
                plugin_id: PluginId {
                    backend: float_core::PluginBackendKind::BuiltIn,
                    id: "float.test".to_owned(),
                },
                params: BTreeMap::new(),
                enabled: true,
                state_hash: Some("ab".repeat(32)),
                media_slots: vec![Some(media_id.clone())],
            }],
            buses: vec![],
            sends: vec![],
            states: vec![],
            media: vec![SavedMedia {
                source_media_id: media_id.clone(),
                hash: "cd".repeat(32),
            }],
        };
        assert!(
            validate_manifest(&preset).is_err(),
            "missing state reference must fail closed"
        );
        preset.states.push(SavedState {
            hash: "ab".repeat(32),
        });
        assert!(validate_manifest(&preset).is_ok());
        preset.media.push(SavedMedia {
            source_media_id: media_id,
            hash: "ef".repeat(32),
        });
        assert!(
            validate_manifest(&preset).is_err(),
            "duplicate source media IDs must fail closed"
        );
    }

    #[cfg(unix)]
    #[test]
    fn artifact_total_rejects_symlinked_files() {
        let root = std::env::temp_dir().join(format!("float-track-preset-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let external = root.with_extension("external");
        std::fs::write(&external, b"external").unwrap();
        std::os::unix::fs::symlink(&external, root.join("linked-state")).unwrap();
        assert!(artifact_total(&root).is_err());
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_file(external);
    }

    #[test]
    fn external_sounds_master_preset_error_suggests_individual_plugin_presets() {
        let root = tempfile::tempdir().unwrap();
        let boot = crate::boot::boot_runtime(
            &crate::boot::BootOptions {
                project_dir: root.path().join("song"),
                force_new: true,
                app_version: "master-preset-test".into(),
                config_dir: root.path().join("config"),
                work_root: root.path().join("work"),
                audio: crate::AudioMode::Null,
                plugin_catalog: None,
            },
            &crate::boot::NonInteractivePrompter::default(),
        )
        .unwrap();
        let (project, revision) = boot.facade.project_snapshot().unwrap();
        let master = project
            .tracks()
            .iter()
            .find(|track| track.kind() == TrackKind::Master)
            .unwrap()
            .id();
        let error = boot
            .facade
            .agent_call(
                "save_track_preset".into(),
                json!({"track_id":master, "name":"Master", "expected_revision": revision.get()}),
            )
            .unwrap_err();
        assert!(
            error.to_string().contains("save_plugin_preset"),
            "{error:?}"
        );
        assert_eq!(boot.facade.revision().unwrap(), revision.get());
        boot.runtime.close_session().unwrap();
    }

    #[test]
    fn default_music_ordinary_send_preset_and_template_preserve_the_current_project() {
        use crate::boot::{BootOptions, NonInteractivePrompter, boot_runtime};
        use float_core::{
            AddTrack, ApplyContext, Batch, Command, Db, TrackId, TrackKind, UpsertSend,
        };
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("config");
        let boot = |name: &str| {
            boot_runtime(
                &BootOptions {
                    project_dir: root.path().join(name),
                    force_new: true,
                    app_version: "music-preset-test".into(),
                    config_dir: config.clone(),
                    work_root: root.path().join("work"),
                    audio: crate::AudioMode::Null,
                    plugin_catalog: None,
                },
                &NonInteractivePrompter::default(),
            )
            .unwrap()
        };
        let source = boot("source");
        let target = boot("target");
        let created = source.facade.agent_call("create_midi_part".into(), serde_json::json!({
            "name": "Supported synth", "instrument": "Float Synth", "bars": "1-1", "notes": "1:1 C4 1"
        })).unwrap();
        let track: TrackId =
            serde_json::from_value(created["created"]["track_id"].clone()).unwrap();
        source
            .facade
            .agent_call(
                "add_effect".into(),
                serde_json::json!({"track": track, "effect": "reverb"}),
            )
            .unwrap();
        let bus = TrackId::from_uuid(Uuid::new_v4());
        source
            .facade
            .apply_batch(Batch::new(
                "ordinary send",
                vec![
                    Command::AddTrack(AddTrack {
                        id: bus,
                        kind: TrackKind::Bus,
                        name: "Bus".into(),
                    }),
                    Command::UpsertSend(UpsertSend {
                        source: track,
                        destination: bus,
                        gain: Db::UNITY,
                        enabled: true,
                        pre_fader: false,
                        source_output: None,
                        destination_input: None,
                    }),
                ],
            ))
            .unwrap();
        let before = source.facade.project_snapshot().unwrap();
        assert_eq!(
            before
                .0
                .tracks()
                .iter()
                .filter(|t| t.kind() == TrackKind::Master)
                .count(),
            1
        );
        let context = ApplyContext::execute(
            float_core::Actor::AI {
                session_id: Uuid::new_v4().to_string(),
            },
            float_core::Timestamp::new(1),
            float_core::CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 64),
        );
        let saved = save_track_preset(
            &source.facade,
            &config,
            SaveArgs {
                track_id: track,
                name: "Supported send".into(),
                expected_revision: before.1.get(),
            },
            context.clone(),
        )
        .unwrap();
        assert_eq!(saved["send_bus_count"], 1);
        let entries = source.runtime.catalog.snapshot().plugins;
        let revision = target.facade.project_snapshot().unwrap().1.get();
        let loaded = load_track_preset(
            &target.facade,
            &entries,
            &config,
            decode(
                serde_json::json!({"preset_id": saved["preset_id"], "expected_revision": revision}),
            )
            .unwrap(),
            context.clone(),
        )
        .unwrap();
        let loaded_id: TrackId = serde_json::from_value(loaded["track_id"].clone()).unwrap();
        let after = target.facade.project_snapshot().unwrap();
        assert_eq!(after.1.get(), revision + 1);
        let chain = after.0.track(loaded_id).unwrap().chain();
        assert_eq!(chain.len(), 2);
        assert_eq!(chain[0].plugin_id().id, "float.synth");
        assert_eq!(chain[1].plugin_id().id, "float.reverb");
        assert_ne!(
            chain[0].id(),
            before.0.track(track).unwrap().chain()[0].id()
        );
        let sends = after.0.mixer().sends();
        assert_eq!(sends.len(), 1);
        assert_eq!(sends[0].source, loaded_id);
        assert_ne!(sends[0].destination, bus);
        assert_eq!(
            after.0.track(sends[0].destination).unwrap().kind(),
            TrackKind::Bus
        );
        assert!(sends[0].source_output.is_none());
        assert!(sends[0].destination_input.is_none());
        assert!(load_track_preset(&target.facade, &entries, &config,
            decode(serde_json::json!({"preset_id": saved["preset_id"], "expected_revision": revision})).unwrap(), context).is_err());
        assert_eq!(target.facade.project_snapshot().unwrap(), after);
        let path = source.facade.project_dir().to_path_buf();
        let template_count = float_tools::list_project_templates(&config).unwrap().len();
        let template = crate::command_core::save_template_snapshot(
            &source.runtime,
            &config,
            "Supported Music",
            "ordinary send",
        )
        .unwrap();
        let templates = float_tools::list_project_templates(&config).unwrap();
        assert_eq!(templates.len(), template_count + 1);
        assert!(
            templates
                .iter()
                .any(|entry| entry.id == template.id && entry.user_created)
        );
        assert_eq!(source.facade.project_dir(), path);
        assert_eq!(source.facade.project_snapshot().unwrap(), before);
        source.runtime.shutdown().unwrap();
        target.runtime.shutdown().unwrap();
    }

    #[test]
    fn track_preset_loads_across_projects_and_rejects_stale_or_blocked_loads_atomically() {
        use crate::boot::{BootOptions, NonInteractivePrompter, boot_legacy_fixture};
        use crate::plugin_catalog::{PluginCatalogEntry, PluginCatalogManager};
        use float_core::{
            AddTrack, ApplyContext, Batch, Command, Db, InsertEffect, Pan, PermissionLevel,
            PluginBackendKind, SetTrackParam, TrackId, TrackKind, TrackParam, UpsertSend,
        };
        use float_plugin::{BackendKind, PluginCapability};
        use serde_json::json;

        fn entry(id: &str, role: PluginCapability) -> PluginCatalogEntry {
            PluginCatalogEntry {
                id: format!("builtin:{id}"),
                backend: BackendKind::BuiltIn,
                support: BackendKind::BuiltIn.support_level(),
                name: id.to_owned(),
                role,
                available: true,
                availability_reason: None,
                enabled: true,
                bundle_path: None,
            }
        }
        fn options(root: &Path, name: &str, catalog: PluginCatalogManager) -> BootOptions {
            BootOptions {
                project_dir: root.join(name),
                force_new: true,
                app_version: "test".into(),
                config_dir: root.join("shared-config"),
                work_root: root.join(format!("{name}-work")),
                audio: crate::AudioMode::Null,
                plugin_catalog: Some(catalog),
            }
        }

        let root = tempfile::tempdir().unwrap();
        let catalog = PluginCatalogManager::default();
        let entries = vec![
            entry("float.synth", PluginCapability::Instrument),
            entry("float.reverb", PluginCapability::Effect),
        ];
        catalog.publish_test_catalog(entries.clone());
        let prompter = NonInteractivePrompter::default();
        let source =
            boot_legacy_fixture(&options(root.path(), "source", catalog.clone()), &prompter)
                .unwrap();
        let target =
            boot_legacy_fixture(&options(root.path(), "target", catalog.clone()), &prompter)
                .unwrap();

        let source_track = TrackId::from_uuid(Uuid::new_v4());
        let bus_track = TrackId::from_uuid(Uuid::new_v4());
        let unavailable_track = TrackId::from_uuid(Uuid::new_v4());
        let synth = InstanceId::from_uuid(Uuid::new_v4());
        let reverb = InstanceId::from_uuid(Uuid::new_v4());
        let missing = InstanceId::from_uuid(Uuid::new_v4());
        source
            .facade
            .apply_batch(Batch::new(
                "Prepare source track preset",
                vec![
                    Command::AddTrack(AddTrack {
                        id: unavailable_track,
                        kind: TrackKind::Midi,
                        name: "Unrelated unavailable instrument".into(),
                    }),
                    Command::InsertEffect(InsertEffect {
                        track: unavailable_track,
                        instance: missing,
                        plugin_id: "vst3:missing-track-preset-regression-fixture".into(),
                        at: 0,
                    }),
                    Command::AddTrack(AddTrack {
                        id: source_track,
                        kind: TrackKind::Midi,
                        name: "Source synth".into(),
                    }),
                    Command::SetTrackParam(SetTrackParam {
                        track: source_track,
                        value: TrackParam::Volume(Db::UNITY),
                    }),
                    Command::SetTrackParam(SetTrackParam {
                        track: source_track,
                        value: TrackParam::Pan(Pan::CENTER),
                    }),
                    Command::InsertEffect(InsertEffect {
                        track: source_track,
                        instance: synth,
                        plugin_id: "builtin:float.synth".into(),
                        at: 0,
                    }),
                    Command::InsertEffect(InsertEffect {
                        track: source_track,
                        instance: reverb,
                        plugin_id: "builtin:float.reverb".into(),
                        at: 1,
                    }),
                    Command::AddTrack(AddTrack {
                        id: bus_track,
                        kind: TrackKind::Bus,
                        name: "Reverb bus".into(),
                    }),
                    Command::SetTrackParam(SetTrackParam {
                        track: bus_track,
                        value: TrackParam::Pan(Pan::CENTER),
                    }),
                    Command::UpsertSend(UpsertSend {
                        source: source_track,
                        destination: bus_track,
                        gain: Db::UNITY,
                        enabled: true,
                        pre_fader: false,
                        source_output: Some(float_core::PluginBusPort {
                            instance: synth,
                            bus: 0,
                        }),
                        destination_input: None,
                    }),
                ],
            ))
            .unwrap();
        let source_revision = source.facade.project_snapshot().unwrap().1.get();
        let context = ApplyContext::execute(
            float_core::Actor::AI {
                session_id: Uuid::new_v4().to_string(),
            },
            float_core::Timestamp::new(1),
            float_core::CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64),
        );
        let incomplete = source.facade.save_project_result().unwrap();
        assert!(incomplete.plugin_state_capture_incomplete);
        assert_eq!(
            incomplete.plugin_state_capture_failed_instances,
            vec![missing],
            "the result names the instance that kept its old state"
        );
        let saved = save_track_preset(
            &source.facade,
            &root.path().join("shared-config"),
            SaveArgs {
                track_id: source_track,
                name: "Cross project chain".into(),
                expected_revision: source_revision,
            },
            context.clone(),
        )
        .unwrap();
        assert_eq!(saved["send_bus_count"], 1);
        let unavailable = save_track_preset(
            &source.facade,
            &root.path().join("shared-config"),
            SaveArgs {
                track_id: unavailable_track,
                name: "Must not save missing instrument".into(),
                expected_revision: source.facade.project_snapshot().unwrap().1.get(),
            },
            context.clone(),
        )
        .unwrap_err();
        assert_eq!(unavailable.code(), ToolErrorCode::NotAvailable);
        let preset_id = saved["preset_id"].as_str().unwrap().to_owned();
        let target_revision = target.facade.project_snapshot().unwrap().1.get();
        let loaded = load_track_preset(
            &target.facade,
            &entries,
            &root.path().join("shared-config"),
            decode(json!({"preset_id":preset_id,"expected_revision":target_revision})).unwrap(),
            context.clone(),
        )
        .unwrap();
        let loaded_track =
            TrackId::from_uuid(Uuid::parse_str(loaded["track_id"].as_str().unwrap()).unwrap());
        let (loaded_project, loaded_revision) = target.facade.project_snapshot().unwrap();
        let track = loaded_project.track(loaded_track).unwrap();
        assert_eq!(track.chain().len(), 2);
        assert_eq!(
            track.chain()[0].plugin_id().backend,
            PluginBackendKind::BuiltIn
        );
        assert_eq!(track.chain()[0].plugin_id().id, "float.synth");
        assert_eq!(track.chain()[1].plugin_id().id, "float.reverb");
        assert_ne!(
            track.chain()[0].id(),
            synth,
            "plugin instance IDs must be remapped"
        );
        assert_eq!(loaded_project.mixer().sends().len(), 1);
        let route = &loaded_project.mixer().sends()[0];
        assert_eq!(route.source, loaded_track);
        assert_ne!(route.destination, bus_track, "bus IDs must be remapped");
        let remapped_output = route.source_output.as_ref().unwrap();
        assert_eq!(remapped_output.bus, 0);
        assert_eq!(remapped_output.instance, track.chain()[0].id());
        let remapped_bus = loaded_project.track(route.destination).unwrap();
        assert_eq!(remapped_bus.kind(), TrackKind::Bus);

        target
            .facade
            .undo_at_revision(loaded_revision.get(), true)
            .unwrap();
        assert!(
            target
                .facade
                .project_snapshot()
                .unwrap()
                .0
                .track(loaded_track)
                .is_none()
        );
        let undone_revision = target.facade.project_snapshot().unwrap().1.get();
        target
            .facade
            .redo_at_revision(undone_revision, true)
            .unwrap();
        assert!(
            target
                .facade
                .project_snapshot()
                .unwrap()
                .0
                .track(loaded_track)
                .is_some()
        );

        let current = target.facade.project_snapshot().unwrap().1.get();
        let stale = load_track_preset(
            &target.facade,
            &entries,
            &root.path().join("shared-config"),
            decode(json!({"preset_id":saved["preset_id"],"expected_revision":current - 1}))
                .unwrap(),
            context.clone(),
        );
        assert!(stale.is_err());
        assert_eq!(target.facade.project_snapshot().unwrap().1.get(), current);

        let mut blocked = entries;
        blocked[0].available = false;
        let blocked = load_track_preset(
            &target.facade,
            &blocked,
            &root.path().join("shared-config"),
            decode(json!({"preset_id":saved["preset_id"],"expected_revision":current})).unwrap(),
            context,
        );
        assert!(blocked.is_err());
        assert_eq!(target.facade.project_snapshot().unwrap().1.get(), current);
        source.runtime.shutdown().unwrap();
        target.runtime.shutdown().unwrap();
    }
}
