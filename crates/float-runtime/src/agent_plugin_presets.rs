//! Shared Agent operations for third-party plug-in sounds (ADR-0111).

pub mod editor;
use crate::facade::{DesktopError, DesktopFacade};
use crate::plugin_catalog::PluginCatalogEntry;
use crate::plugin_presets::{self, PluginPreset, PresetHeader, PresetSource};
use crate::plugin_sound_library::{self, SoundManifest};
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

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SearchSoundsArgs {
    /// Natural-language description of the desired sound.
    query: String,
    /// Maximum number of matching sounds to return.
    #[serde(default)]
    limit: Option<usize>,
    /// Optional numeric ranges keyed by analysis field, each with `min` and/or `max`.
    #[serde(default)]
    numeric_filters: Option<std::collections::BTreeMap<String, NumericRange>>,
    /// Include saved states that have not produced a verified preview yet.
    #[serde(default)]
    include_unready: bool,
}

#[derive(Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NumericRange {
    #[serde(default)]
    min: Option<f64>,
    #[serde(default)]
    max: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SoundIdArgs {
    /// Stable `sound_id` returned by search_plugin_sounds.
    sound_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LoadSoundArgs {
    /// Plug-in instance to receive the captured sound.
    instance_id: InstanceId,
    /// Stable `sound_id` returned by search_plugin_sounds.
    sound_id: String,
    /// Current project revision returned by query_state.
    expected_revision: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CaptureStatusArgs {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct IndexSoundsArgs {
    /// Maximum number of ready sounds to index in this call (1-4).
    #[serde(default)]
    limit: Option<usize>,
    /// Number of candidates to skip before indexing.
    #[serde(default)]
    offset: Option<usize>,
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
            "List sounds that load into installed third-party plug-ins without opening their window: NKS presets (Massive X, Super 8, UJAM, UAD, Waves, iZotope ...), VST3 presets, and sounds saved with save_plugin_preset. For shared built-in settings pass the exact ID, e.g. builtin:float.synth. Filter by plug-in and words.",
        ),
        description::<LoadArgs>(
            "load_plugin_preset",
            "Load a sound from list_plugin_presets into a plug-in instance of the same plug-in, as one undoable edit.",
        ),
        description::<SaveArgs>(
            "save_plugin_preset",
            "Register the current sound of an AU or VST3 plug-in instance under a new name for list_plugin_presets and load_plugin_preset. Use after opening the editor (open_plugin_editor), inspecting it (get_plugin_editor_snapshot), selecting a sound (plugin_editor_input), and confirming it plays. Stop transport and finish native gestures first. Captures opaque backend-specific state; AU and VST3 presets are not interchangeable.",
        ),
        description::<SearchSoundsArgs>(
            "search_plugin_sounds",
            "Search captured third-party plug-in sounds by natural-language description and optional numeric audio-analysis ranges. Set include_unready to discover saved states without a verified preview; those results use metadata matching only and are not audible-ready sounds. Semantic search requires the query and saved audio vectors to share the exact embedding space.",
        ),
        description::<SoundIdArgs>(
            "get_plugin_sound",
            "Get sound metadata, readiness, measurement conditions, audio analysis, and the preview identifier for one captured plug-in sound.",
        ),
        description::<LoadSoundArgs>(
            "load_plugin_sound",
            "Load a captured AU or VST3 sound into a matching project plug-in instance as one revision-checked, undoable edit.",
        ),
        description::<CaptureStatusArgs>(
            "get_plugin_sound_capture_status",
            "Get local plug-in sound capture queue counts, completion counts, and cancellation state.",
        ),
        description::<IndexSoundsArgs>(
            "index_plugin_sounds",
            "Compute or refresh local audio-search vectors for up to four captured sounds. This updates only the local search index, not the project or plug-in state.",
        ),
    ]
}

pub(crate) fn requires_execution(method: &str) -> Option<bool> {
    Some(match method {
        "list_plugin_presets" => false,
        "load_plugin_preset"
        | "save_plugin_preset"
        | "load_plugin_sound"
        | "index_plugin_sounds" => true,
        "search_plugin_sounds" | "get_plugin_sound" | "get_plugin_sound_capture_status" => false,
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

/// Canonical lookup key for matching backend-qualified plug-in IDs across catalogs.
pub(crate) fn plugin_id_key(id: &str) -> String {
    match id.split_once(':') {
        Some((backend, _)) if backend.eq_ignore_ascii_case("vst3") => id.to_ascii_lowercase(),
        _ => id.to_owned(),
    }
}

/// Counts registered presets and ready captured sounds per installed plug-in ID.
pub(crate) fn registered_sound_counts(
    config_dir: &Path,
    plugins: &[PluginCatalogEntry],
) -> std::collections::HashMap<String, usize> {
    let mut counts = std::collections::HashMap::<String, usize>::new();
    for preset in plugin_presets::resolve(&headers(config_dir, false), plugins) {
        *counts.entry(plugin_id_key(&preset.plugin_id)).or_default() += 1;
    }
    for (manifest, _) in plugin_sound_library::list_captured_sounds(config_dir) {
        // Manifest only: verifying each state blob here would hash the whole library on every tool call.
        if manifest.probe.status == "ready" && manifest.status == "ready" {
            *counts
                .entry(plugin_id_key(&manifest.plugin_id))
                .or_default() += 1;
        }
    }
    counts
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
        "search_plugin_sounds" => search_sounds(plugins, config_dir, decode(params)?),
        "get_plugin_sound" => get_sound(plugins, config_dir, decode(params)?),
        "index_plugin_sounds" => index_sounds(config_dir, decode(params)?),
        "load_plugin_sound" => load_sound(facade, plugins, config_dir, decode(params)?, context),
        "get_plugin_sound_capture_status" => {
            let _: CaptureStatusArgs = decode(params)?;
            Ok(facade.plugin_sound_capture_status())
        }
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
pub(crate) fn canonical_plugin_id(id: &str, plugins: &[PluginCatalogEntry]) -> ToolResult<String> {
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
    if args
        .plugin
        .as_deref()
        .is_some_and(|id| id.starts_with("builtin:"))
    {
        return editor::list_shared(config_dir, &args, limit);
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
            "{} keeps its instruments in encrypted library files that only the plug-in itself can open, so its sounds come only from states it produced: saved sounds here, or VST3 presets. When none fits, call open_plugin_editor and inspect the returned kind and window_title. An agent with native computer use can select the instrument in that exact vendor window; otherwise ask the user to select it. Stop transport, save_plugin_preset, then verify restoration and audio before reuse.",
            players.join(", ")
        ));
    }
    Ok(result)
}

fn sound_summary(
    manifest: &SoundManifest,
    embedding_match: Option<f32>,
    plugin_usable: bool,
    preview_ready: bool,
) -> Value {
    let plugin_id = if manifest.probe.conditions["needs_catalog"] == true
        && manifest.plugin_id.contains(['/', '\\'])
    {
        "vst3:pending-catalog"
    } else {
        &manifest.plugin_id
    };
    json!({
        "sound_id": manifest.sound_id,
        "name": manifest.name,
        "plugin_id": plugin_id,
        "plugin": manifest.plugin_name,
        "vendor": manifest.vendor,
        "format": manifest.format,
        "plugin_version": manifest.plugin_version,
        "status": manifest.status,
        "ready": preview_ready,
        "preview_ready": preview_ready,
        "plugin_usable": plugin_usable,
        "preview_id": manifest.sound_id,
        "preview": {"sample_rate": manifest.sample_rate, "channels": manifest.channels, "frames": manifest.frames, "hash": manifest.preview_hash},
        "state_hash": manifest.state_hash,
        "analysis": manifest.analysis,
        "probe": manifest.probe,
        "embedding_cosine_similarity": embedding_match,
    })
}

fn numeric_value(value: &Value, path: &str) -> Option<f64> {
    path.split('.')
        .try_fold(value, |current, part| current.get(part))?
        .as_f64()
        .filter(|number| number.is_finite())
}

fn matches_numeric_filters(
    manifest: &SoundManifest,
    filters: &std::collections::BTreeMap<String, NumericRange>,
) -> bool {
    filters.iter().all(|(field, range)| {
        let Some(value) = numeric_value(&manifest.analysis, field) else {
            return false;
        };
        range.min.is_none_or(|min| value >= min) && range.max.is_none_or(|max| value <= max)
    })
}

fn cosine_similarity(left: &[f32], right: &[f32]) -> Option<f32> {
    if left.is_empty() || left.len() != right.len() {
        return None;
    }
    let (mut dot, mut left_norm, mut right_norm) = (0.0_f64, 0.0_f64, 0.0_f64);
    for (&a, &b) in left.iter().zip(right) {
        if !a.is_finite() || !b.is_finite() {
            return None;
        }
        dot += f64::from(a) * f64::from(b);
        left_norm += f64::from(a) * f64::from(a);
        right_norm += f64::from(b) * f64::from(b);
    }
    if left_norm <= f64::EPSILON || right_norm <= f64::EPSILON {
        return None;
    }
    Some((dot / (left_norm.sqrt() * right_norm.sqrt())) as f32)
}

fn plugin_usable(plugin_id: &str, plugins: &[PluginCatalogEntry]) -> bool {
    plugins.iter().any(|plugin| {
        plugin_ids_match(&plugin.id, plugin_id)
            && plugin.available
            && plugin.enabled
            && plugin.role == float_plugin::PluginCapability::Instrument
    })
}

/// Compares canonical backend IDs according to the identifier rules of that backend.
fn plugin_ids_match(left: &str, right: &str) -> bool {
    match (left.split_once(':'), right.split_once(':')) {
        (Some((left_backend, _)), Some((right_backend, _)))
            if left_backend.eq_ignore_ascii_case("vst3")
                && right_backend.eq_ignore_ascii_case("vst3") =>
        {
            left.eq_ignore_ascii_case(right)
        }
        (Some(("au", _)), Some(("au", _))) => left == right,
        _ => left == right,
    }
}

fn search_sounds(
    plugins: &[PluginCatalogEntry],
    config_dir: &Path,
    args: SearchSoundsArgs,
) -> ToolResult<Value> {
    search_sounds_with_embedding(plugins, config_dir, args, |query| {
        crate::sound_embedding::embed_text_for(config_dir, query)
    })
}

fn search_sounds_with_embedding(
    plugins: &[PluginCatalogEntry],
    config_dir: &Path,
    args: SearchSoundsArgs,
    embed_text: impl FnOnce(
        &str,
    ) -> Result<
        crate::sound_embedding::SoundEmbedding,
        crate::sound_embedding::SoundEmbeddingError,
    >,
) -> ToolResult<Value> {
    let query = args.query.trim();
    if query.is_empty() || query.len() > 4_000 {
        return Err(invalid(
            "query",
            "Give a sound description of at most 4000 bytes.",
        ));
    }
    let limit = args.limit.unwrap_or(10);
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(invalid(
            "limit",
            format!("limit must be between 1 and {MAX_LIMIT}."),
        ));
    }
    if let Some(filters) = &args.numeric_filters {
        for (field, range) in filters {
            if field.trim().is_empty()
                || range.min.is_some_and(|v| !v.is_finite())
                || range.max.is_some_and(|v| !v.is_finite())
                || (range.min.is_none() && range.max.is_none())
                || range.min.zip(range.max).is_some_and(|(min, max)| min > max)
            {
                return Err(invalid(
                    "numeric_filters",
                    "Numeric filter ranges must be finite and ordered.",
                ));
            }
        }
    }

    let candidates: Vec<_> = plugin_sound_library::list_captured_sounds(config_dir)
        .into_iter()
        .filter_map(|(manifest, directory)| {
            if !args
                .numeric_filters
                .as_ref()
                .is_none_or(|filters| matches_numeric_filters(&manifest, filters))
            {
                return None;
            }
            let ready = manifest.status == "ready";
            let eligible = if manifest.status == "ready" {
                plugin_sound_library::is_ready(config_dir, &manifest.sound_id)
            } else {
                args.include_unready
                    && plugin_sound_library::read_state(&directory, &manifest.state_hash).is_ok()
            };
            eligible.then_some((manifest, ready))
        })
        .collect();

    let mut degraded_reason = None;
    let query_embedding = if candidates
        .iter()
        .any(|(manifest, ready)| *ready && manifest.embedding.is_some())
    {
        match crate::sound_embedding::active_audio_space_for(config_dir) {
            Ok(space)
                if candidates.iter().any(|(manifest, ready)| {
                    *ready
                        && manifest
                            .embedding
                            .as_ref()
                            .is_some_and(|embedding| embedding.matches_space(&space))
                }) =>
            {
                match embed_text(query) {
                    Ok(embedding) => Some(embedding),
                    Err(error) => {
                        degraded_reason = Some(error.code);
                        None
                    }
                }
            }
            Ok(_) => None,
            Err(error) => {
                degraded_reason = Some(error.code);
                None
            }
        }
    } else {
        None
    };

    let query_words = query.to_lowercase();
    let mut results: Vec<_> = candidates
        .into_iter()
        .filter_map(|(manifest, ready)| {
            let text_match = format!(
                "{} {} {} {}",
                manifest.name,
                manifest.plugin_name,
                manifest.vendor.as_deref().unwrap_or(""),
                manifest.analysis
            )
            .to_lowercase();
            let lexical = query_words
                .split_whitespace()
                .all(|word| text_match.contains(word));
            let similarity = ready
                .then_some(())
                .and(query_embedding.as_ref())
                .and_then(|query| {
                    let saved = manifest.embedding.as_ref()?;
                    saved
                        .same_space(query)
                        .then(|| cosine_similarity(&query.vector, &saved.vector))?
                });
            let semantic = similarity.is_some();
            (semantic || lexical).then_some((manifest, ready, similarity, lexical))
        })
        .collect();
    results.sort_by(|left, right| {
        right
            .2
            .unwrap_or(-2.0)
            .total_cmp(&left.2.unwrap_or(-2.0))
            .then_with(|| right.3.cmp(&left.3))
            .then_with(|| left.0.name.to_lowercase().cmp(&right.0.name.to_lowercase()))
    });
    let semantic_count = results
        .iter()
        .filter(|(_, _, score, _)| score.is_some())
        .count();
    let page: Vec<_> = results
        .iter()
        .take(limit)
        .map(|(manifest, ready, score, _)| {
            sound_summary(
                manifest,
                *score,
                plugin_usable(&manifest.plugin_id, plugins),
                *ready,
            )
        })
        .collect();
    let semantic = semantic_count > 0;
    let reason = if semantic {
        Value::Null
    } else if let Some(reason) = degraded_reason {
        json!(reason)
    } else {
        json!("no_captured_vectors_in_matching_embedding_space")
    };
    Ok(json!({
        "total": results.len(),
        "returned": page.len(),
        "sounds": page,
        "search": {"semantic": semantic, "degraded": !semantic, "reason": reason,
            "model_id": query_embedding.as_ref().map(|v| &v.model_id),
            "model_revision": query_embedding.as_ref().map(|v| &v.revision),
            "normalization": query_embedding.as_ref().map(|v| &v.normalization),
            "similarity_metric": if semantic { "cosine_similarity" } else { "metadata_match" }},
    }))
}

fn find_captured(config_dir: &Path, sound_id: &str) -> Option<(SoundManifest, PathBuf)> {
    plugin_sound_library::captured_sound_by_id(config_dir, sound_id)
}

fn get_sound(
    plugins: &[PluginCatalogEntry],
    config_dir: &Path,
    args: SoundIdArgs,
) -> ToolResult<Value> {
    let (manifest, _) = find_captured(config_dir, args.sound_id.trim()).ok_or_else(|| {
        ToolError::new(
            ToolErrorCode::NotFound,
            "No captured sound has this sound_id.",
        )
        .with_detail("field", json!("sound_id"))
    })?;
    let mut result = sound_summary(
        &manifest,
        None,
        plugin_usable(&manifest.plugin_id, plugins),
        plugin_sound_library::is_ready(config_dir, &manifest.sound_id),
    );
    result["search"] =
        json!({"semantic": false, "degraded": true, "reason": "single_sound_lookup"});
    Ok(result)
}

fn index_sounds(config_dir: &Path, args: IndexSoundsArgs) -> ToolResult<Value> {
    let limit = args.limit.unwrap_or(4);
    if !(1..=4).contains(&limit) {
        return Err(invalid("limit", "limit must be between 1 and 4."));
    }
    let offset = args.offset.unwrap_or(0);
    if offset > 1_000_000 {
        return Err(invalid("offset", "offset must not exceed 1000000."));
    }
    let mut available = plugin_sound_library::list_captured_sounds(config_dir)
        .into_iter()
        .filter(|(manifest, _)| {
            manifest.status == "ready"
                && plugin_sound_library::is_ready(config_dir, &manifest.sound_id)
        })
        .collect::<Vec<_>>();
    available.sort_by(|left, right| left.0.sound_id.cmp(&right.0.sound_id));
    let candidates = available
        .into_iter()
        .skip(offset)
        .take(limit)
        .collect::<Vec<_>>();
    let mut indexed = Vec::new();
    let mut failures = Vec::new();
    for (manifest, _) in candidates {
        let Some((path, source_preview_hash)) =
            plugin_sound_library::preview_snapshot(config_dir, &manifest.sound_id)
        else {
            failures.push(json!({"sound_id":manifest.sound_id,"reason":"preview_unavailable"}));
            continue;
        };
        match crate::sound_embedding::embed_audio_for(config_dir, &path) {
            Ok(embedding) => match plugin_sound_library::update_embedding(
                config_dir,
                &manifest.sound_id,
                &source_preview_hash,
                embedding,
            ) {
                Ok(()) => indexed.push(manifest.sound_id),
                Err(_) => failures
                    .push(json!({"sound_id":manifest.sound_id,"reason":"index_update_failed"})),
            },
            Err(error) => failures.push(json!({"sound_id":manifest.sound_id,"reason":error.code})),
        }
    }
    Ok(json!({
        "indexed": indexed.len(),
        "indexed_sound_ids": indexed,
        "failed": failures.len(),
        "failures": failures,
        "limit": limit,
        "offset": offset,
    }))
}

fn load_sound(
    facade: &DesktopFacade,
    plugins: &[PluginCatalogEntry],
    config_dir: &Path,
    args: LoadSoundArgs,
    context: ApplyContext,
) -> ToolResult<Value> {
    let (manifest, directory) =
        find_captured(config_dir, args.sound_id.trim()).ok_or_else(|| {
            ToolError::new(
                ToolErrorCode::NotFound,
                "No captured sound has this sound_id.",
            )
            .with_detail("field", json!("sound_id"))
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
    if !plugin_ids_match(&instance_plugin, &manifest.plugin_id) {
        return Err(invalid(
            "sound_id",
            format!(
                "This sound is for {}, but the instance runs another plug-in.",
                manifest.plugin_name
            ),
        ));
    }
    let state =
        plugin_sound_library::read_state(&directory, &manifest.state_hash).map_err(|_| {
            ToolError::new(
                ToolErrorCode::NotAvailable,
                "The captured sound state could not be verified.",
            )
        })?;
    let state_ref =
        float_persist::store_plugin_state(facade.project_dir(), &state).map_err(desktop_error)?;
    let commit = facade
        .apply_batch_with_context(
            Batch::new(
                format!("Load sound \"{}\"", manifest.name),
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
    let save_result = facade.save_project_result_with_context(Some(context));
    let saved = save_result.is_ok();
    let response_revision = save_result
        .as_ref()
        .map(|result| result.manifest().project_revision().get())
        .unwrap_or(commit.revision);
    Ok(json!({
        "outcome": if saved { "committed" } else { "committed_save_failed" },
        "summary": format!("Loaded captured sound \"{}\" into {}.", manifest.name, manifest.plugin_name),
        "sound_id": manifest.sound_id,
        "preview_ready": plugin_sound_library::is_ready(config_dir, &manifest.sound_id),
        "status": manifest.status,
        "probe_error": manifest.probe.error_class,
        "history_entry_id": serde_json::to_value(commit.history_entry_id).unwrap_or(Value::Null),
        "editor_reopen_required": true,
        "hint": "Call open_plugin_editor again before capturing the restored native UI; loading replaces the target processor.",
        "base_revision": args.expected_revision,
        "revision": response_revision,
    }))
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
    if args.preset_id.starts_with("builtin:") {
        return editor::load_builtin(facade, config_dir, args, context, true);
    }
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
    if !plugin_ids_match(&instance_plugin, &preset.plugin_id) {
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
        .apply_batch_with_context_named_sound(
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
            Some(preset.name.clone()),
        )
        .map_err(map_error)?;
    let save_result = facade.save_project_result_with_context(Some(context.clone()));
    let saved = save_result.is_ok();
    let response_revision = save_result
        .as_ref()
        .map(|result| result.manifest().project_revision().get())
        .unwrap_or(commit.revision);
    Ok(json!({
        "outcome": if saved { "committed" } else { "committed_save_failed" },
        "summary": format!("Loaded \"{}\" into {}.", preset.name, preset.plugin_name),
        "preset": {"preset_id": preset.preset_id, "name": preset.name, "plugin": preset.plugin_name},
        "history_entry_id": serde_json::to_value(commit.history_entry_id).unwrap_or(Value::Null),
        "editor_reopen_required": true,
        "hint": "Call open_plugin_editor again before capturing the restored native UI; loading replaces the target processor.",
        "base_revision": args.expected_revision,
        "revision": response_revision,
    }))
}

fn save(
    facade: &DesktopFacade,
    plugins: &[PluginCatalogEntry],
    config_dir: &Path,
    args: SaveArgs,
    context: ApplyContext,
) -> ToolResult<Value> {
    let mut file_name = plugin_presets::library_file_name(&args.name)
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
    let class = plugin_id.strip_prefix("vst3:");
    let is_au = plugin_id.starts_with("au:");
    if class.is_none() && !is_au {
        return Err(invalid(
            "instance_id",
            "Only AU and VST3 plug-ins can be saved as sounds.",
        ));
    }
    if is_au {
        file_name = Path::new(&file_name)
            .with_extension("floatsound")
            .to_string_lossy()
            .into_owned();
    }
    let plugin_name = plugins
        .iter()
        .find(|plugin| plugin.id.eq_ignore_ascii_case(&plugin_id))
        .map_or_else(|| plugin_id.clone(), |plugin| plugin.name.clone());
    let folder_name = if is_au {
        format!("au-{}", &blake3::hash(plugin_id.as_bytes()).to_hex()[..16])
    } else {
        plugin_presets::library_file_name(&plugin_name).map_or_else(
            || class.unwrap_or_default().to_owned(),
            |name| name.trim_end_matches(".vstpreset").to_owned(),
        )
    };
    let folder = config_dir
        .join(plugin_presets::LIBRARY_DIR)
        .join(folder_name);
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
    // Another instance's failed capture keeps only that instance's old state.
    if saved.plugin_state_capture_deferred
        || saved
            .plugin_state_capture_failed_instances
            .contains(&args.instance_id)
    {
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
    let encoded = if let Some(class) = class {
        plugin_presets::encode_vst3_preset(class, &state)
    } else {
        plugin_presets::encode_au_sound(&plugin_id, &args.name, &state)
            .map_err(|message| ToolError::new(ToolErrorCode::NotAvailable, message))?
    };
    // Publish with a hard link so a sound saved concurrently under the same
    // name is never replaced.
    std::fs::create_dir_all(&folder).map_err(desktop_error)?;
    let temporary = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&temporary, encoded).map_err(desktop_error)?;
    let published = std::fs::hard_link(&temporary, &path);
    let _ = std::fs::remove_file(&temporary);
    match published {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Err(name_taken()),
        Err(error) => return Err(desktop_error(error)),
    }
    facade.learn_named_plugin_sound(
        captured_effect.plugin_id().clone(),
        state_ref.clone(),
        args.name.trim().to_owned(),
    );
    headers(config_dir, true);
    Ok(json!({
        "preset_id": plugin_presets::preset_id(&path),
        "name": if is_au { Some(args.name.trim().to_owned()) } else { path.file_stem().map(|stem| stem.to_string_lossy().into_owned()) },
        "plugin": plugin_name,
        "plugin_id": plugin_id,
        "format": if is_au { "float_au_state" } else { "vst3_preset" },
        "state_hash": state_ref.hash,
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
            support: float_plugin::BackendKind::Vst3.support_level(),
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

    #[test]
    fn semantic_similarity_is_raw_cosine_and_requires_usable_vectors() {
        assert_eq!(cosine_similarity(&[1.0, 0.0], &[0.0, 2.0]), Some(0.0));
        assert_eq!(cosine_similarity(&[1.0, 0.0], &[2.0, 0.0]), Some(1.0));
        assert_eq!(cosine_similarity(&[0.0, 0.0], &[1.0, 0.0]), None);
        assert_eq!(cosine_similarity(&[1.0], &[1.0, 0.0]), None);
        assert_eq!(cosine_similarity(&[f32::NAN], &[1.0]), None);
    }

    #[test]
    fn valid_state_only_unready_sounds_are_opt_in_metadata_search_results() {
        let dir = tempfile::tempdir().unwrap();
        plugin_sound_library::store_captured_sound(
            dir.path(),
            plugin_sound_library::CaptureInput {
                plugin_id: "vst3:5653544E694B386B6F6E74616B742038".into(),
                plugin_name: "Fixture Synth".into(),
                vendor: Some("Fixture Audio".into()),
                format: "vst3".into(),
                plugin_version: None,
                sound_name: Some("Warm Pad".into()),
                state: vec![1, 2, 3],
                audio: Vec::new(),
                sample_rate: 48_000,
                channels: 2,
                probe: plugin_sound_library::ProbeInfo {
                    version: "probe-v1".into(),
                    conditions: json!({"notes": [60]}),
                    status: "needs_probe".into(),
                    error_class: None,
                },
                analysis: Value::Null,
                embedding: None,
            },
        )
        .unwrap();

        let hidden = search_sounds(
            &[],
            dir.path(),
            SearchSoundsArgs {
                query: "warm pad".into(),
                limit: Some(10),
                numeric_filters: None,
                include_unready: false,
            },
        )
        .unwrap();
        assert_eq!(hidden["total"], 0);

        let visible = search_sounds_with_embedding(
            &[],
            dir.path(),
            SearchSoundsArgs {
                query: "warm pad".into(),
                limit: Some(10),
                numeric_filters: None,
                include_unready: true,
            },
            |_| panic!("state-only search must not start embedding inference"),
        )
        .unwrap();
        assert_eq!(visible["total"], 1);
        assert_eq!(visible["sounds"][0]["status"], "needs_probe");
        assert_eq!(visible["sounds"][0]["ready"], false);
        assert_eq!(
            visible["sounds"][0]["embedding_cosine_similarity"],
            Value::Null
        );
        assert_eq!(visible["search"]["semantic"], false);
    }

    #[test]
    fn search_skips_embedding_without_a_compatible_ready_vector() {
        let dir = tempfile::tempdir().unwrap();
        let mut vector = vec![0.0; 768];
        vector[0] = 1.0;
        let stored = plugin_sound_library::store_captured_sound(
            dir.path(),
            plugin_sound_library::CaptureInput {
                plugin_id: "vst3:5653544E694B386B6F6E74616B742038".into(),
                plugin_name: "Fixture Synth".into(),
                vendor: Some("Fixture Audio".into()),
                format: "vst3".into(),
                plugin_version: None,
                sound_name: Some("Warm Pad".into()),
                state: vec![4, 5, 6],
                audio: (0..64)
                    .map(|sample| (sample as f32 * 0.1).sin() * 0.25)
                    .flat_map(|sample| [sample, sample])
                    .collect(),
                sample_rate: 48_000,
                channels: 2,
                probe: plugin_sound_library::ProbeInfo {
                    version: "probe-v1".into(),
                    conditions: json!({"notes": [60]}),
                    status: "ready".into(),
                    error_class: None,
                },
                analysis: Value::Null,
                embedding: Some(crate::sound_embedding::SoundEmbedding {
                    space_profile: "float-sound-search-v1".into(),
                    vector,
                    model_id: "different-model".into(),
                    revision: "immutable-test-revision".into(),
                    dimensions: 768,
                    normalization: "l2".into(),
                    prompt: None,
                    preprocessing: Some("fixture".into()),
                }),
            },
        )
        .unwrap();
        assert!(stored.ready);

        let result = search_sounds_with_embedding(
            &[],
            dir.path(),
            SearchSoundsArgs {
                query: "warm pad".into(),
                limit: Some(10),
                numeric_filters: None,
                include_unready: false,
            },
            |_| panic!("a vector from another space must not start inference"),
        )
        .unwrap();
        assert_eq!(result["total"], 1);
        assert_eq!(result["sounds"][0]["sound_id"], stored.sound_id);
        assert_eq!(
            result["sounds"][0]["embedding_cosine_similarity"],
            Value::Null
        );
        assert_eq!(result["search"]["semantic"], false);
        assert_eq!(
            result["search"]["reason"],
            "no_captured_vectors_in_matching_embedding_space"
        );
    }

    #[test]
    fn empty_search_does_not_start_embedding_inference() {
        let dir = tempfile::tempdir().unwrap();
        let result = search_sounds_with_embedding(
            &[],
            dir.path(),
            SearchSoundsArgs {
                query: "warm pad".into(),
                limit: Some(10),
                numeric_filters: None,
                include_unready: false,
            },
            |_| panic!("an empty library must not start inference"),
        )
        .unwrap();
        assert_eq!(result["total"], 0);
        assert_eq!(result["search"]["semantic"], false);
        assert_eq!(
            result["search"]["reason"],
            "no_captured_vectors_in_matching_embedding_space"
        );
    }

    #[test]
    fn search_uses_embeddings_when_a_ready_vector_matches_the_active_space() {
        let dir = tempfile::tempdir().unwrap();
        let runtime_dir = dir.path().join("sound-library");
        std::fs::create_dir_all(&runtime_dir).unwrap();
        std::fs::write(
            runtime_dir.join("embedding-runtime.json"),
            json!({
                "model_dir": dir.path().join("missing-float-embedding-model"),
                "model_id": "test-model",
                "revision": "0123456789abcdef0123456789abcdef01234567",
            })
            .to_string(),
        )
        .unwrap();
        let space = crate::sound_embedding::active_audio_space_for(dir.path()).unwrap();
        let mut vector = vec![0.0; space.dimensions];
        vector[0] = 1.0;
        let embedding = crate::sound_embedding::SoundEmbedding {
            space_profile: space.profile,
            vector,
            model_id: space.model_id,
            revision: space.revision,
            dimensions: space.dimensions,
            normalization: space.normalization,
            prompt: Some("search_query".into()),
            preprocessing: None,
        };
        plugin_sound_library::store_captured_sound(
            dir.path(),
            plugin_sound_library::CaptureInput {
                plugin_id: "vst3:5653544E694B386B6F6E74616B742038".into(),
                plugin_name: "Fixture Synth".into(),
                vendor: Some("Fixture Audio".into()),
                format: "vst3".into(),
                plugin_version: None,
                sound_name: Some("Warm Pad".into()),
                state: vec![14, 15, 16],
                audio: (0..64)
                    .map(|sample| (sample as f32 * 0.1).sin() * 0.25)
                    .flat_map(|sample| [sample, sample])
                    .collect(),
                sample_rate: 48_000,
                channels: 2,
                probe: plugin_sound_library::ProbeInfo {
                    version: "probe-v1".into(),
                    conditions: json!({"notes": [60]}),
                    status: "ready".into(),
                    error_class: None,
                },
                analysis: Value::Null,
                embedding: Some(embedding.clone()),
            },
        )
        .unwrap();
        let calls = std::cell::Cell::new(0);

        let result = search_sounds_with_embedding(
            &[],
            dir.path(),
            SearchSoundsArgs {
                query: "bright bell".into(),
                limit: Some(10),
                numeric_filters: None,
                include_unready: false,
            },
            |_| {
                calls.set(calls.get() + 1);
                Ok(embedding)
            },
        )
        .unwrap();
        assert_eq!(calls.get(), 1);
        assert_eq!(result["total"], 1);
        assert_eq!(result["sounds"][0]["name"], "Warm Pad");
        assert_eq!(result["sounds"][0]["embedding_cosine_similarity"], 1.0);
        assert_eq!(result["search"]["semantic"], true);
    }

    #[test]
    fn state_only_unready_sounds_with_missing_state_are_not_search_results() {
        let dir = tempfile::tempdir().unwrap();
        let stored = plugin_sound_library::store_captured_sound(
            dir.path(),
            plugin_sound_library::CaptureInput {
                plugin_id: "vst3:5653544E694B386B6F6E74616B742038".into(),
                plugin_name: "Fixture Synth".into(),
                vendor: Some("Fixture Audio".into()),
                format: "vst3".into(),
                plugin_version: None,
                sound_name: Some("Warm Pad".into()),
                state: vec![7, 8, 9],
                audio: Vec::new(),
                sample_rate: 48_000,
                channels: 2,
                probe: plugin_sound_library::ProbeInfo {
                    version: "probe-v1".into(),
                    conditions: json!({"notes": [60]}),
                    status: "needs_probe".into(),
                    error_class: None,
                },
                analysis: Value::Null,
                embedding: None,
            },
        )
        .unwrap();
        let state_path = dir
            .path()
            .join(plugin_sound_library::CAPTURED_DIR)
            .join(&stored.sound_id)
            .join("state.bin");
        std::fs::remove_file(state_path).unwrap();

        let result = search_sounds(
            &[],
            dir.path(),
            SearchSoundsArgs {
                query: "warm pad".into(),
                limit: Some(10),
                numeric_filters: None,
                include_unready: true,
            },
        )
        .unwrap();
        assert_eq!(result["total"], 0);
        assert_eq!(result["returned"], 0);
    }

    #[test]
    fn state_only_unready_sounds_with_corrupt_state_are_not_search_results() {
        let dir = tempfile::tempdir().unwrap();
        let stored = plugin_sound_library::store_captured_sound(
            dir.path(),
            plugin_sound_library::CaptureInput {
                plugin_id: "vst3:5653544E694B386B6F6E74616B742038".into(),
                plugin_name: "Fixture Synth".into(),
                vendor: Some("Fixture Audio".into()),
                format: "vst3".into(),
                plugin_version: None,
                sound_name: Some("Warm Pad".into()),
                state: vec![10, 11, 12],
                audio: Vec::new(),
                sample_rate: 48_000,
                channels: 2,
                probe: plugin_sound_library::ProbeInfo {
                    version: "probe-v1".into(),
                    conditions: json!({"notes": [60]}),
                    status: "needs_probe".into(),
                    error_class: None,
                },
                analysis: Value::Null,
                embedding: None,
            },
        )
        .unwrap();
        let state_path = dir
            .path()
            .join(plugin_sound_library::CAPTURED_DIR)
            .join(&stored.sound_id)
            .join("state.bin");
        std::fs::write(state_path, b"corrupt state blob").unwrap();

        let result = search_sounds(
            &[],
            dir.path(),
            SearchSoundsArgs {
                query: "warm pad".into(),
                limit: Some(10),
                numeric_filters: None,
                include_unready: true,
            },
        )
        .unwrap();
        assert_eq!(result["total"], 0);
        assert_eq!(result["returned"], 0);
    }

    #[test]
    fn captured_sound_operations_have_read_and_write_permissions() {
        assert_eq!(requires_execution("search_plugin_sounds"), Some(false));
        assert_eq!(requires_execution("get_plugin_sound"), Some(false));
        assert_eq!(requires_execution("load_plugin_sound"), Some(true));
        assert_eq!(requires_execution("index_plugin_sounds"), Some(true));
        let names: Vec<_> = descriptions().into_iter().map(|tool| tool.method).collect();
        assert!(names.iter().any(|name| name == "search_plugin_sounds"));
        assert!(names.iter().any(|name| name == "get_plugin_sound"));
        assert!(names.iter().any(|name| name == "load_plugin_sound"));
        assert!(names.iter().any(|name| name == "index_plugin_sounds"));
    }

    #[test]
    fn sound_index_requests_are_bounded_and_plugin_usability_is_catalog_scoped() {
        let result = index_sounds(
            Path::new("/nonexistent"),
            IndexSoundsArgs {
                limit: Some(5),
                offset: None,
            },
        );
        assert!(result.is_err());
        let available = catalog("vst3:5653544E694B386B6F6E74616B742038", "/x.vst3");
        assert!(plugin_usable(
            &available.id,
            std::slice::from_ref(&available)
        ));
        let mut disabled = available;
        disabled.enabled = false;
        let disabled_id = disabled.id.clone();
        assert!(!plugin_usable(&disabled_id, &[disabled]));
    }

    #[test]
    fn plugin_id_matching_uses_backend_identity_rules() {
        assert!(plugin_ids_match(
            "vst3:5653544E694B386B6F6E74616B742038",
            "VST3:5653544E694B386B6F6E74616B742038"
        ));
        assert!(plugin_ids_match("au:aufx:Abcd:EFGH", "au:aufx:Abcd:EFGH"));
        assert!(!plugin_ids_match("au:aufx:Abcd:EFGH", "au:aufx:abcd:EFGH"));

        let mut au = catalog("au:aufx:Abcd:EFGH", "/unused");
        au.backend = float_plugin::BackendKind::Au;
        assert!(plugin_usable(&au.id, std::slice::from_ref(&au)));
        assert!(!plugin_usable("au:aufx:abcd:EFGH", &[au]));
    }

    #[test]
    fn sound_summary_redacts_unresolved_pending_catalog_paths() {
        let manifest = plugin_sound_library::SoundManifest {
            version: 1,
            sound_id: "fixture".into(),
            name: "Warm Pad".into(),
            plugin_id: "vst3:/private/Library/Audio/Plug-Ins/VST3/Fixture.vst3".into(),
            plugin_name: "Fixture Synth".into(),
            vendor: Some("Fixture Audio".into()),
            format: "vst3".into(),
            plugin_version: None,
            state_hash: "state-hash".into(),
            preview_hash: None,
            preview_file: None,
            sample_rate: 48_000,
            channels: 2,
            frames: 0,
            probe: plugin_sound_library::ProbeInfo {
                version: "probe-v1".into(),
                conditions: json!({"needs_catalog": true}),
                status: "needs_catalog".into(),
                error_class: None,
            },
            analysis: Value::Null,
            embedding: None,
            status: "needs_catalog".into(),
        };
        let summary = sound_summary(&manifest, None, false, false);
        assert_eq!(summary["plugin_id"], "vst3:pending-catalog");
        assert!(!summary["plugin_usable"].as_bool().unwrap());
    }

    #[test]
    fn search_does_not_report_ready_sound_when_state_blob_is_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let input = plugin_sound_library::CaptureInput {
            plugin_id: "vst3:5653544E694B386B6F6E74616B742038".into(),
            plugin_name: "Fixture Synth".into(),
            vendor: Some("Fixture Audio".into()),
            format: "vst3".into(),
            plugin_version: None,
            sound_name: Some("Warm Pad".into()),
            state: vec![1, 2, 3],
            audio: (0..512)
                .map(|sample| (sample as f32 * 0.1).sin() * 0.25)
                .flat_map(|sample| [sample, sample])
                .collect(),
            sample_rate: 48_000,
            channels: 2,
            probe: plugin_sound_library::ProbeInfo {
                version: "probe-v1".into(),
                conditions: json!({"notes": [60]}),
                status: "ready".into(),
                error_class: None,
            },
            analysis: Value::Null,
            embedding: None,
        };
        let stored = plugin_sound_library::store_captured_sound(dir.path(), input.clone()).unwrap();
        assert!(stored.ready);
        let state_path = dir
            .path()
            .join(plugin_sound_library::CAPTURED_DIR)
            .join(&stored.sound_id)
            .join("state.bin");
        std::fs::write(&state_path, b"corrupted").unwrap();

        let details = get_sound(
            &[],
            dir.path(),
            SoundIdArgs {
                sound_id: stored.sound_id.clone(),
            },
        )
        .unwrap();
        assert_eq!(details["status"], "ready");
        assert_eq!(details["ready"], false);
        assert_eq!(details["preview_ready"], false);

        let result = search_sounds(
            &[],
            dir.path(),
            SearchSoundsArgs {
                query: "warm pad".into(),
                limit: Some(10),
                numeric_filters: None,
                include_unready: false,
            },
        )
        .unwrap();
        assert_eq!(result["total"], 0);
        assert_eq!(result["returned"], 0);
    }
}
