//! Targets and sounds: short IDs, name lookup, and the sound catalog.
//!
//! The model names tracks and effects by name or by a short ID taken from the
//! UUID (`t:3f2a`, `fx:91c0`). This module turns those into project entities
//! and refuses to guess when a name is ambiguous.

use crate::plugin_catalog::{
    PluginCatalogEntry, PluginCatalogSnapshot, PluginScanPhase, PluginScanStatus,
};
use float_core::{EffectInstance, PluginBackendKind, PluginId, Project, Track};
use float_plugin::{BackendKind, BuiltInBackend, PluginBackend, PluginCapability};
use float_tools::{ToolError, ToolErrorCode, ToolResult};
use serde_json::{Value, json};
use std::collections::HashSet;
use uuid::Uuid;

const MIN_SHORT_ID_DIGITS: usize = 4;
const MAX_CANDIDATES: usize = 5;

fn hex(id: Uuid) -> String {
    id.simple().to_string()
}

/// Shortest hex prefix of at least four digits that no other ID in `all` shares.
fn short_hex(id: Uuid, all: impl Iterator<Item = Uuid>) -> String {
    let full = hex(id);
    let others: Vec<String> = all.filter(|other| *other != id).map(hex).collect();
    for digits in MIN_SHORT_ID_DIGITS..=full.len() {
        if !others
            .iter()
            .any(|other| other.starts_with(&full[..digits]))
        {
            return full[..digits].to_owned();
        }
    }
    full
}

/// `t:3f2a`, lengthened until it is unique in the project.
pub(super) fn track_short_id(project: &Project, track: &Track) -> String {
    format!(
        "t:{}",
        short_hex(
            track.id().as_uuid(),
            project.tracks().iter().map(|t| t.id().as_uuid())
        )
    )
}

/// `fx:91c0`, lengthened until it is unique among all effect instances.
pub(super) fn effect_short_id(project: &Project, effect: &EffectInstance) -> String {
    format!(
        "fx:{}",
        short_hex(
            effect.id().as_uuid(),
            project
                .tracks()
                .iter()
                .flat_map(|t| t.chain().iter().map(|e| e.id().as_uuid()))
        )
    )
}

/// Replaces every string that is exactly a short ID (`t:3f2a`, `fx:91c0`) of
/// one track or effect in `project` with its full UUID. The music tools accept
/// short IDs, but shared operations and raw commands take UUIDs; models copy
/// the short IDs the tools show them. Other strings, including unknown or
/// ambiguous short IDs, are left for the operation to reject.
pub(crate) fn expand_short_ids(project: &Project, value: &mut Value) {
    match value {
        Value::String(text) => {
            if let Some(id) = short_id_target(project, text) {
                *text = id.to_string();
            }
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| expand_short_ids(project, item)),
        Value::Object(map) => map
            .values_mut()
            .for_each(|item| expand_short_ids(project, item)),
        _ => {}
    }
}

fn short_id_target(project: &Project, text: &str) -> Option<Uuid> {
    let (prefix, digits) = text.split_once(':')?;
    if !(MIN_SHORT_ID_DIGITS..=32).contains(&digits.len())
        || !digits.chars().all(|c| c.is_ascii_hexdigit())
    {
        return None;
    }
    let digits = digits.to_ascii_lowercase();
    let ids: Vec<Uuid> = match prefix {
        "t" => project.tracks().iter().map(|t| t.id().as_uuid()).collect(),
        "fx" => project
            .tracks()
            .iter()
            .flat_map(|t| t.chain().iter().map(|e| e.id().as_uuid()))
            .collect(),
        _ => return None,
    };
    let mut matches = ids.into_iter().filter(|id| hex(*id).starts_with(&digits));
    let found = matches.next()?;
    matches.next().is_none().then_some(found)
}

/// Short ID of a track the project does not contain yet.
pub(super) fn new_track_short_id(project: &Project, id: Uuid) -> String {
    format!(
        "t:{}",
        short_hex(
            id,
            project
                .tracks()
                .iter()
                .map(|t| t.id().as_uuid())
                .chain(std::iter::once(id))
        )
    )
}

/// Short ID of an effect the project does not contain yet.
pub(super) fn new_effect_short_id(project: &Project, id: Uuid) -> String {
    format!(
        "fx:{}",
        short_hex(
            id,
            project
                .tracks()
                .iter()
                .flat_map(|t| t.chain().iter().map(|e| e.id().as_uuid()))
                .chain(std::iter::once(id))
        )
    )
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let current = row[j + 1];
            row[j + 1] = (previous + usize::from(ca != *cb))
                .min(row[j] + 1)
                .min(current + 1);
            previous = current;
        }
    }
    row[b.len()]
}

/// Up to five `(id, name)` pairs closest to `query`, best first.
fn nearest<'a>(
    query: &str,
    items: impl Iterator<Item = (String, &'a str)>,
) -> Vec<(String, String)> {
    let query = query.to_lowercase();
    let mut scored: Vec<(usize, String, String)> = items
        .map(|(id, name)| {
            let lower = name.to_lowercase();
            let mut score = edit_distance(&query, &lower);
            if !query.is_empty() && (lower.contains(&query) || query.contains(&lower)) {
                score = score.min(1);
            }
            (score, id, name.to_owned())
        })
        .collect();
    scored.sort_by(|a, b| (a.0, &a.2).cmp(&(b.0, &b.2)));
    scored
        .into_iter()
        .take(MAX_CANDIDATES)
        .map(|(_, id, name)| (id, name))
        .collect()
}

fn candidate_json(items: &[(String, String)]) -> Value {
    json!(
        items
            .iter()
            .map(|(id, name)| json!({"id": id, "name": name}))
            .collect::<Vec<_>>()
    )
}

fn parse_short(spec: &str, prefix: &str) -> Option<String> {
    let rest = spec.trim().get(..prefix.len()).and_then(|head| {
        head.eq_ignore_ascii_case(prefix)
            .then(|| spec.trim()[prefix.len()..].trim())
    })?;
    (rest.len() >= MIN_SHORT_ID_DIGITS && rest.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| rest.to_lowercase())
}

/// Resolves a track from a short ID, a full UUID, or an exact name.
pub(super) fn resolve_track<'a>(
    project: &'a Project,
    spec: &str,
    field: &str,
) -> ToolResult<&'a Track> {
    let spec = spec.trim();
    if let Some(prefix) = parse_short(spec, "t:") {
        let matches: Vec<&Track> = project
            .tracks()
            .iter()
            .filter(|t| hex(t.id().as_uuid()).starts_with(&prefix))
            .collect();
        return match matches.as_slice() {
            [one] => Ok(one),
            [] => Err(track_not_found(project, spec, field)),
            many => Err(ambiguous(
                project,
                spec,
                field,
                many.iter().copied(),
                "Use a longer ID",
            )),
        };
    }
    if let Ok(uuid) = Uuid::parse_str(spec) {
        return project
            .tracks()
            .iter()
            .find(|t| t.id().as_uuid() == uuid)
            .ok_or_else(|| track_not_found(project, spec, field));
    }
    let lower = spec.to_lowercase();
    let matches: Vec<&Track> = project
        .tracks()
        .iter()
        .filter(|t| t.name().trim().to_lowercase() == lower)
        .collect();
    match matches.as_slice() {
        [one] => Ok(one),
        [] => {
            if matches!(lower.as_str(), "master" | "master bus" | "マスター") {
                if let Some(master_id) = project.mixer().master_track()
                    && let Some(master) = project.track(master_id)
                {
                    return Ok(master);
                }
                let masters: Vec<&Track> = project
                    .tracks()
                    .iter()
                    .filter(|t| t.kind() == float_core::TrackKind::Master)
                    .collect();
                if let [one] = masters.as_slice() {
                    return Ok(one);
                }
            }
            Err(track_not_found(project, spec, field))
        }
        many => Err(ambiguous(
            project,
            spec,
            field,
            many.iter().copied(),
            "Use the short ID",
        )),
    }
}

fn ambiguous<'a>(
    project: &Project,
    spec: &str,
    field: &str,
    tracks: impl Iterator<Item = &'a Track>,
    advice: &str,
) -> ToolError {
    let candidates: Vec<(String, String)> = tracks
        .map(|t| (track_short_id(project, t), t.name().to_owned()))
        .collect();
    ToolError::new(
        ToolErrorCode::Validation,
        format!(
            "\"{spec}\" matches {} tracks; nothing was changed.",
            candidates.len()
        ),
    )
    .with_detail("field", json!(field))
    .with_detail("candidates", candidate_json(&candidates))
    .with_hint(format!(
        "{advice} from `candidates`, e.g. \"{}\".",
        candidates[0].0
    ))
}

fn track_not_found(project: &Project, spec: &str, field: &str) -> ToolError {
    let candidates = nearest(
        spec,
        project
            .tracks()
            .iter()
            .map(|t| (track_short_id(project, t), t.name())),
    );
    let hint = if matches!(
        spec.trim().to_lowercase().as_str(),
        "master" | "master bus" | "マスター"
    ) && !project
        .tracks()
        .iter()
        .any(|t| t.kind() == float_core::TrackKind::Master)
    {
        "This project has no master track yet. Create one first with execute_commands (`{\"kind\":\"add_track\",\"payload\":{\"id\":\"<new-uuid>\",\"kind\":\"master\",\"name\":\"Master\"}}`), then add effects or adjust its mix."
    } else {
        "Call project_summary for the track list, then use a name or short ID (t:xxxx)."
    };
    ToolError::new(
        ToolErrorCode::NotFound,
        format!("No track matches \"{spec}\"."),
    )
    .with_detail("field", json!(field))
    .with_detail("candidates", candidate_json(&candidates))
    .with_hint(hint)
}

/// Resolves an effect from `fx:xxxx` or a full instance UUID.
pub(super) fn resolve_effect<'a>(
    project: &'a Project,
    spec: &str,
) -> ToolResult<(&'a Track, &'a EffectInstance)> {
    let spec = spec.trim();
    let all = || {
        project
            .tracks()
            .iter()
            .flat_map(|t| t.chain().iter().map(move |e| (t, e)))
    };
    let found: Vec<(&Track, &EffectInstance)> = if let Some(prefix) = parse_short(spec, "fx:") {
        all()
            .filter(|(_, e)| hex(e.id().as_uuid()).starts_with(&prefix))
            .collect()
    } else if let Ok(uuid) = Uuid::parse_str(spec) {
        all().filter(|(_, e)| e.id().as_uuid() == uuid).collect()
    } else {
        Vec::new()
    };
    match found.as_slice() {
        [one] => Ok(*one),
        [] => {
            let candidates: Vec<(String, String)> = all()
                .take(MAX_CANDIDATES)
                .map(|(t, e)| {
                    (
                        effect_short_id(project, e),
                        format!("{} on {}", e.plugin_id().id, t.name()),
                    )
                })
                .collect();
            Err(ToolError::new(
                ToolErrorCode::NotFound,
                format!("No effect matches \"{spec}\"."),
            )
            .with_detail("field", json!("effect"))
            .with_detail("candidates", candidate_json(&candidates))
            .with_hint("Call inspect_track for the effect IDs (fx:xxxx) on a track."))
        }
        many => {
            let candidates: Vec<(String, String)> = many
                .iter()
                .map(|(t, e)| (effect_short_id(project, e), t.name().to_owned()))
                .collect();
            Err(ToolError::new(
                ToolErrorCode::Validation,
                format!("\"{spec}\" matches {} effects.", many.len()),
            )
            .with_detail("field", json!("effect"))
            .with_detail("candidates", candidate_json(&candidates))
            .with_hint("Use a longer ID from `candidates`."))
        }
    }
}

// ---------------------------------------------------------------------------
// Sound catalog

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SoundRole {
    Instrument,
    Effect,
    MidiEffect,
    /// A bundled starter that is loaded into the sampler.
    Preset,
}

impl SoundRole {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Instrument => "instrument",
            Self::Effect => "effect",
            Self::MidiEffect => "midi_effect",
            Self::Preset => "preset",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SoundSource {
    BuiltIn,
    Factory,
    Plugin,
}

impl SoundSource {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::BuiltIn => "built-in",
            Self::Factory => "factory",
            Self::Plugin => "plugin",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SoundEntry {
    /// Backend-qualified plug-in ID (`builtin:float.synth`), or a factory ID.
    pub id: String,
    pub name: String,
    pub role: SoundRole,
    pub source: SoundSource,
    /// Whether it can be used now (available and enabled).
    pub usable: bool,
    disabled: bool,
}

/// Read-only list of instruments, effects and presets the operations may name.
#[derive(Clone, Debug, Default)]
pub(crate) struct SoundCatalog {
    entries: Vec<SoundEntry>,
    scan: Option<PluginScanStatus>,
    catalog_incomplete: bool,
}

fn role_of(capability: PluginCapability) -> SoundRole {
    match capability {
        PluginCapability::Effect => SoundRole::Effect,
        PluginCapability::Instrument => SoundRole::Instrument,
        PluginCapability::MidiEffect => SoundRole::MidiEffect,
    }
}

impl SoundCatalog {
    /// Built-in plug-ins and factory starters only.
    pub(crate) fn builtin() -> Self {
        Self::new(&[])
    }

    /// Built-in plug-ins, factory starters, and the scanned plug-in catalog.
    pub(crate) fn new(plugins: &[PluginCatalogEntry]) -> Self {
        Self::assemble(plugins.iter().map(|plugin| {
            (
                plugin.backend,
                SoundEntry {
                    id: plugin.id.clone(),
                    name: plugin.name.clone(),
                    role: role_of(plugin.role),
                    source: SoundSource::Plugin,
                    usable: plugin.available && plugin.enabled,
                    disabled: !plugin.enabled,
                },
            )
        }))
    }

    /// Uses one coherent desktop snapshot for both results and scan status.
    pub(crate) fn from_snapshot(snapshot: PluginCatalogSnapshot) -> Self {
        let mut catalog = Self::new(&snapshot.plugins);
        catalog.scan = Some(snapshot.status);
        catalog
    }

    pub(super) fn scan_summary(&self) -> Value {
        let phase = self
            .scan
            .as_ref()
            .map_or(PluginScanPhase::Idle, |s| s.phase.clone());
        json!({
            "phase": phase,
            "remaining_bundles": self.scan.as_ref().and_then(|s| s.remaining_bundles),
            "catalog_incomplete": self.catalog_incomplete || phase != PluginScanPhase::Ready,
            "disabled": self.entries.iter().filter(|e| e.source == SoundSource::Plugin && e.disabled).count(),
        })
    }

    /// Built from the shared `get_plugin_catalog` operation; falls back to the
    /// built-in sounds if the catalog cannot be read.
    pub(crate) fn from_api(api: &float_tools::ToolApi) -> Self {
        let mut found = Vec::new();
        let mut offset = 0_u64;
        let mut scan = None;
        let mut more = false;
        for _ in 0..8 {
            let Ok(page) = api.agent_call(
                "get_plugin_catalog",
                json!({"limit": 200, "offset": offset, "usable_only": false}),
            ) else {
                let mut catalog = Self::builtin();
                catalog.catalog_incomplete = true;
                return catalog;
            };
            if scan.is_none() {
                scan = serde_json::from_value(page["status"].clone()).ok();
            }
            for plugin in page["plugins"].as_array().into_iter().flatten() {
                let role = match plugin["role"].as_str() {
                    Some("instrument") => SoundRole::Instrument,
                    Some("midi_effect") => SoundRole::MidiEffect,
                    _ => SoundRole::Effect,
                };
                let (Some(id), Some(name)) = (plugin["id"].as_str(), plugin["name"].as_str())
                else {
                    continue;
                };
                let backend = if id.starts_with("builtin:") {
                    BackendKind::BuiltIn
                } else {
                    BackendKind::Clap
                };
                found.push((
                    backend,
                    SoundEntry {
                        id: id.to_owned(),
                        name: name.to_owned(),
                        role,
                        source: SoundSource::Plugin,
                        usable: plugin["available"] == true && plugin["enabled"] == true,
                        disabled: plugin["enabled"] == false,
                    },
                ));
            }
            match page["next_offset"].as_u64() {
                Some(next) => {
                    offset = next;
                    more = true;
                }
                None => {
                    more = false;
                    break;
                }
            }
        }
        let mut catalog = Self::assemble(found.into_iter());
        catalog.scan = scan;
        catalog.catalog_incomplete = more;
        catalog
    }

    fn assemble(plugins: impl Iterator<Item = (BackendKind, SoundEntry)>) -> Self {
        let mut entries: Vec<SoundEntry> = BuiltInBackend
            .scan(&[])
            .into_iter()
            .map(|descriptor| SoundEntry {
                id: format!("builtin:{}", descriptor.plugin_id.id),
                name: descriptor.name,
                role: role_of(descriptor.capability),
                source: SoundSource::BuiltIn,
                usable: true,
                disabled: false,
            })
            .collect();
        // Paged catalog reads can overlap when a scan updates the catalog
        // between pages. One ID is one plug-in, never an ambiguous match.
        let mut seen = HashSet::new();
        for (backend, entry) in plugins {
            if backend != BackendKind::BuiltIn && seen.insert(entry.id.to_lowercase()) {
                entries.push(entry);
            }
        }
        for instrument in crate::factory_instruments::FACTORY_INSTRUMENTS {
            entries.push(SoundEntry {
                id: instrument.id.to_owned(),
                name: instrument.name.to_owned(),
                role: SoundRole::Preset,
                source: SoundSource::Factory,
                usable: true,
                disabled: false,
            });
        }
        Self {
            entries,
            ..Self::default()
        }
    }

    pub(super) fn entries(&self) -> &[SoundEntry] {
        &self.entries
    }

    /// Display name for a project plug-in ID, if the catalog knows it.
    pub(super) fn name_of(&self, plugin: &PluginId) -> Option<&str> {
        let qualified = qualified_id(plugin);
        self.entries
            .iter()
            .find(|e| e.source != SoundSource::Factory && e.id == qualified)
            .map(|e| e.name.as_str())
    }

    /// Whether a project plug-in is an instrument.
    pub(super) fn is_instrument(&self, plugin: &PluginId) -> bool {
        if plugin.is_instrument() {
            return true;
        }
        let qualified = qualified_id(plugin);
        self.entries
            .iter()
            .any(|e| e.id == qualified && e.role == SoundRole::Instrument)
    }

    /// Finds a plug-in by ID or name among entries of `role`.
    pub(super) fn find(
        &self,
        query: &str,
        role: SoundRole,
        field: &str,
    ) -> ToolResult<&SoundEntry> {
        let query = query.trim();
        let wanted = query.to_lowercase();
        let usable = |e: &&SoundEntry| e.source != SoundSource::Factory;
        let matches_key = |e: &SoundEntry, key: &str| {
            let id = e.id.to_lowercase();
            let bare = id.strip_prefix("builtin:").unwrap_or(&id);
            let name = e.name.to_lowercase();
            let short = name.strip_prefix("float ").unwrap_or(&name);
            id == key || bare == key || name == key || short == key
        };
        let hits: Vec<&SoundEntry> = self
            .entries
            .iter()
            .filter(usable)
            .filter(|e| matches_key(e, &wanted))
            .collect();
        let same_role: Vec<&SoundEntry> = hits.iter().copied().filter(|e| e.role == role).collect();
        match same_role.as_slice() {
            [one] if one.usable => return Ok(one),
            [one] => {
                return Err(ToolError::new(
                    ToolErrorCode::Validation,
                    format!("\"{}\" is installed but not available right now.", one.name),
                )
                .with_detail("field", json!(field)));
            }
            [] => {}
            many => {
                let candidates: Vec<(String, String)> = many
                    .iter()
                    .map(|e| (e.id.clone(), e.name.clone()))
                    .collect();
                return Err(ToolError::new(
                    ToolErrorCode::Validation,
                    format!("\"{query}\" matches {} sounds.", many.len()),
                )
                .with_detail("field", json!(field))
                .with_detail("candidates", candidate_json(&candidates))
                .with_hint("Use the full ID from `candidates`."));
            }
        }
        if let Some(other) = hits.first() {
            return Err(ToolError::new(
                ToolErrorCode::Validation,
                format!(
                    "\"{}\" is a {}, not an {}.",
                    other.name,
                    other.role.label(),
                    role.label()
                ),
            )
            .with_detail("field", json!(field)));
        }
        if let Some(preset) = self
            .entries
            .iter()
            .find(|e| e.source == SoundSource::Factory && matches_key(e, &wanted))
        {
            return Err(ToolError::new(
                ToolErrorCode::Validation,
                format!(
                    "\"{}\" is a factory starter, not an instrument plug-in.",
                    preset.name
                ),
            )
            .with_detail("field", json!(field))
            .with_hint(format!(
                "Create the part with instrument \"Float Sampler\", call get_agent_tool_schema with method \"load_factory_instrument\", then load this preset with instrument_id \"{}\" and the current project revision.",
                preset.id
            )));
        }
        let candidates = nearest(
            query,
            self.entries
                .iter()
                .filter(|e| e.role == role && e.usable && e.source != SoundSource::Factory)
                .map(|e| (e.id.clone(), e.name.as_str())),
        );
        Err(ToolError::new(
            ToolErrorCode::NotFound,
            format!("No {} matches \"{query}\".", role.label()),
        )
        .with_detail("field", json!(field))
        .with_detail("candidates", candidate_json(&candidates))
        .with_hint("Call list_sounds to see what is available."))
    }
}

/// `builtin:float.synth`, `clap:...`: the form `InsertEffect` takes.
pub(crate) fn qualified_id(plugin: &PluginId) -> String {
    let backend = match plugin.backend {
        PluginBackendKind::BuiltIn => "builtin",
        PluginBackendKind::Clap => "clap",
        PluginBackendKind::Vst3 => "vst3",
        PluginBackendKind::Au => "au",
    };
    format!("{backend}:{}", plugin.id)
}

// ---------------------------------------------------------------------------
// Effect parameters

/// A built-in parameter the model may set, from the DSP metadata.
#[derive(Clone, Copy)]
pub(super) struct ParamInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub unit: &'static str,
    pub min: f64,
    pub max: f64,
    pub default: f64,
}

/// Parameters of a built-in plug-in; `None` for third-party plug-ins.
pub(super) fn builtin_params(plugin: &PluginId) -> Option<Vec<ParamInfo>> {
    if plugin.backend != PluginBackendKind::BuiltIn {
        return None;
    }
    float_core::builtin_effect_parameters(&plugin.id).map(|list| {
        list.iter()
            .map(|p| ParamInfo {
                id: p.id,
                name: p.name,
                unit: p.unit,
                min: p.min,
                max: p.max,
                default: p.default,
            })
            .collect()
    })
}

fn normalize(text: &str) -> String {
    text.chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_lowercase()
}

/// Matches a parameter by its ID or display name, ignoring case and separators.
pub(super) fn find_param<'a>(
    params: &'a [ParamInfo],
    key: &str,
    field: &str,
) -> ToolResult<&'a ParamInfo> {
    let wanted = normalize(key);
    params
        .iter()
        .find(|p| normalize(p.id) == wanted || normalize(p.name) == wanted)
        .ok_or_else(|| {
            let names: Vec<String> = params.iter().map(|p| p.id.to_owned()).collect();
            ToolError::new(
                ToolErrorCode::Validation,
                format!("This plug-in has no parameter \"{key}\"."),
            )
            .with_detail("field", json!(field))
            .with_detail("parameters", json!(names))
            .with_hint("Use one of `parameters`; inspect_track lists current values and ranges.")
        })
}

/// Checks a value against a parameter's range.
pub(super) fn check_param_value(param: &ParamInfo, value: f64, field: &str) -> ToolResult<()> {
    if !value.is_finite() || value < param.min || value > param.max {
        return Err(ToolError::new(
            ToolErrorCode::Validation,
            format!(
                "{} must be between {} and {} {}.",
                param.id, param.min, param.max, param.unit
            ),
        )
        .with_detail("field", json!(field))
        .with_detail("minimum", json!(param.min))
        .with_detail("maximum", json!(param.max)));
    }
    Ok(())
}

/// Sample range `[start, end)` of a bar range such as `"1-8"`, following the
/// project's meter and tempo maps.
pub(crate) fn bar_range_samples(project: &Project, bars: &str) -> ToolResult<(u64, u64)> {
    let grid = super::grid::BarGrid::new(project.meta().meter_map());
    let range = super::grid::parse_bars(bars, &grid, super::grid::MAX_BARS)?;
    let tempo = project.meta().tempo_map();
    let sample = |tick: i64| {
        float_core::BeatTick::new(tick)
            .map(|t| u64::try_from(tempo.beat_to_sample(t).get()).unwrap_or(0))
            .map_err(|e| ToolError::new(ToolErrorCode::Validation, e.to_string()))
    };
    Ok((sample(range.start)?, sample(range.end)?))
}

/// UUID string of the track a name, short ID or UUID names.
pub(crate) fn resolve_track_uuid(project: &Project, track: &str) -> ToolResult<String> {
    Ok(resolve_track(project, track, "track")?
        .id()
        .as_uuid()
        .to_string())
}

#[cfg(test)]
mod external_sounds_tests {
    use super::*;

    #[test]
    fn external_sounds_appear_before_the_default_page_boundary() {
        let mut catalog = SoundCatalog::builtin();
        for i in 0..31 {
            catalog.entries.push(SoundEntry {
                id: format!("builtin:test{i}"),
                name: format!("Test {i}"),
                role: SoundRole::Instrument,
                source: SoundSource::BuiltIn,
                usable: true,
                disabled: false,
            });
        }
        catalog.entries.push(SoundEntry {
            id: "vst3:external".into(),
            name: "External".into(),
            role: SoundRole::Instrument,
            source: SoundSource::Plugin,
            usable: true,
            disabled: false,
        });
        let args = serde_json::from_value(json!({"kind":"instrument"})).unwrap();
        let result = super::super::read::list_sounds(&catalog, args).unwrap();
        assert_eq!(result["returned"], 30);
        assert!(
            result["sounds"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["id"] == "vst3:external")
        );
    }
}
