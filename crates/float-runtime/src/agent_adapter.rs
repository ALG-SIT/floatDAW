//! Desktop/runtime resources exposed through the shared production Tool API.

use crate::events::{DynEventSink, EventSink};
use crate::facade::DesktopFacade;
use crate::plugin_catalog::PluginCatalogManager;
use float_core::TrackId;
use float_dsp::{AnalysisKind, AnalysisSummary};
use float_engine::{OutputCaptureReport, OutputCaptureSession};
use float_tools::{
    AgentToolDescription, SampleRange, SharedAgentAdapter, ToolError, ToolErrorCode, ToolResult,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EmptyArgs {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LoopSearchArgs {
    /// Optional musical constraints applied before the result limit. Empty query supports browsing.
    #[serde(default)]
    filters: Option<crate::sample_musical::SampleFilters>,
    /// Natural-language description or filename keywords.
    query: String,
    /// Maximum result count (1-100, default 20).
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LoopInspectArgs {
    /// Stable loop ID returned by search_loop_library.
    id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LoadLoopArgs {
    /// Stable `id` returned by search_loop_library or search_sounds.
    id: String,
    track_id: TrackId,
    start_sample: i64,
    job_id: String,
    /// Project revision observed before planning this import.
    expected_revision: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OpenPluginEditorArgs {
    /// Existing plug-in instance to open in the desktop UI.
    instance_id: float_core::InstanceId,
}

/// Default and maximum page sizes for the agent plug-in catalog. A full
/// catalog of several hundred plug-ins does not fit an agent's context.
const DEFAULT_PLUGIN_CATALOG_LIMIT: usize = 50;
const MAX_PLUGIN_CATALOG_LIMIT: usize = 200;
const READ_ONLY_AGENT_METHODS: &[&str] = &[
    "get_plugin_catalog",
    "get_plugin_scan_status",
    "get_import_status",
    "get_export_status",
    "get_export_artifact",
    "search_loop_library",
    "get_loop_library_index_status",
    "inspect_loop_library_item",
    "refresh_loop_library_index",
    "reanalyze_loop_library",
    "capture_status",
    "analyze_audio_file",
];

fn loop_index_refresh_description() -> AgentToolDescription {
    description::<EmptyArgs>(
        "refresh_loop_library_index",
        "Force a background refresh of the local loop search index and return its current indexing status.",
    )
}

fn shared_method_requires_execution(method: &str) -> bool {
    !READ_ONLY_AGENT_METHODS.contains(&method)
}

/// Plug-in role filter for `get_plugin_catalog`.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum PluginRoleFilter {
    Effect,
    Instrument,
    MidiEffect,
}

/// Filters and paging for the agent plug-in catalog.
#[derive(Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PluginCatalogArgs {
    /// Case-insensitive text matched against plug-in names and IDs.
    #[serde(default)]
    query: Option<String>,
    /// Return only plug-ins with this role.
    #[serde(default)]
    role: Option<PluginRoleFilter>,
    /// Return only plug-ins that are available and enabled.
    #[serde(default)]
    usable_only: bool,
    /// Maximum entries to return (1-200, default 50).
    #[serde(default)]
    limit: Option<usize>,
    /// Number of matching entries to skip, for paging.
    #[serde(default)]
    offset: usize,
}

/// Returns one filtered page of the catalog for agents. Bundle paths are
/// omitted: plug-ins are loaded by ID, and agent results may be sent to cloud
/// model providers.
fn plugin_catalog_page(
    snapshot: crate::plugin_catalog::PluginCatalogSnapshot,
    args: &PluginCatalogArgs,
) -> Value {
    let query = args
        .query
        .as_deref()
        .map(str::trim)
        .filter(|query| !query.is_empty())
        .map(str::to_lowercase);
    let total = snapshot.plugins.len();
    let matching = snapshot
        .plugins
        .into_iter()
        .filter(|plugin| {
            query.as_ref().is_none_or(|query| {
                plugin.name.to_lowercase().contains(query)
                    || plugin.id.to_lowercase().contains(query)
            })
        })
        .filter(|plugin| {
            args.role.is_none_or(|role| {
                matches!(
                    (role, plugin.role),
                    (
                        PluginRoleFilter::Effect,
                        float_plugin::PluginCapability::Effect
                    ) | (
                        PluginRoleFilter::Instrument,
                        float_plugin::PluginCapability::Instrument
                    ) | (
                        PluginRoleFilter::MidiEffect,
                        float_plugin::PluginCapability::MidiEffect
                    )
                )
            })
        })
        .filter(|plugin| !args.usable_only || (plugin.available && plugin.enabled))
        .collect::<Vec<_>>();
    let limit = args
        .limit
        .unwrap_or(DEFAULT_PLUGIN_CATALOG_LIMIT)
        .clamp(1, MAX_PLUGIN_CATALOG_LIMIT);
    let total_matching = matching.len();
    let plugins = matching
        .into_iter()
        .skip(args.offset)
        .take(limit)
        .map(|plugin| {
            json!({
                "id": plugin.id,
                "backend": plugin.backend,
                // ADR-0140: a confidence label, not a reduced feature set.
                "support": plugin.support,
                "name": plugin.name,
                "role": plugin.role,
                "available": plugin.available,
                "availability_reason": plugin.availability_reason,
                "enabled": plugin.enabled,
            })
        })
        .collect::<Vec<_>>();
    let next_offset = args.offset.saturating_add(plugins.len());
    json!({
        "plugins": plugins,
        "status": snapshot.status,
        "total": total,
        "total_matching": total_matching,
        "offset": args.offset,
        "next_offset": (next_offset < total_matching).then_some(next_offset),
    })
}

#[derive(Clone, Default)]
struct AdapterEventSink(Option<Arc<dyn DynEventSink>>);

impl EventSink for AdapterEventSink {
    fn emit_json(&self, name: &str, payload: Value) {
        if let Some(sink) = &self.0 {
            sink.emit_json_dyn(name, payload);
        }
    }
}

#[derive(Clone)]
struct ImportWaitSink {
    forward: AdapterEventSink,
    job_id: String,
    jobs: Arc<Mutex<AgentJobState>>,
}

impl EventSink for ImportWaitSink {
    fn emit_json(&self, name: &str, payload: Value) {
        self.forward.emit_json(name, payload.clone());
        if name != "float://import-progress"
            || payload.get("job_id").and_then(Value::as_str) != Some(&self.job_id)
        {
            return;
        }
        let Some(stage) = payload.get("stage").and_then(Value::as_str) else {
            return;
        };
        if let Ok(mut jobs) = self.jobs.lock() {
            let status = match stage {
                "done" => "completed",
                "failed" => "failed",
                "cancelled" => "cancelled",
                _ => "running",
            };
            let mut record = json!({
                "job_id": self.job_id,
                "status": status,
                "stage": stage,
                "progress": payload.get("progress").and_then(Value::as_f64),
                "completion": payload.get("completion").filter(|value| !value.is_null()),
                "error": (status == "failed").then_some("Import failed; inspect runtime event details."),
            });
            // The facade creates this optional field only through the public activation mapper.
            if status == "failed"
                && let Some(refusal) = payload.get("tool_error").filter(|value| !value.is_null())
            {
                record["tool_error"] = refusal.clone();
            }
            jobs.imports.insert(self.job_id.clone(), record);
        }
    }
}

#[derive(Clone)]
struct ExportWaitSink {
    forward: AdapterEventSink,
    jobs: Arc<Mutex<AgentJobState>>,
    request_id: String,
}

impl EventSink for ExportWaitSink {
    fn emit_json(&self, name: &str, payload: Value) {
        if name != "float://export-progress" {
            self.forward.emit_json(name, payload);
            return;
        }
        // Artifact paths belong to the explicit get_export_status response, not
        // broadcast/event logs that may be retained outside the local session.
        let mut forwarded = payload.clone();
        if let Some(object) = forwarded.as_object_mut() {
            object.remove("artifact");
        }
        self.forward.emit_json(name, forwarded);
        if let Ok(mut jobs) = self.jobs.lock() {
            if jobs
                .export
                .as_ref()
                .and_then(|status| status.get("request_id"))
                .and_then(Value::as_str)
                != Some(self.request_id.as_str())
            {
                return;
            }
            let done = payload
                .get("done")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let error = payload.get("error").and_then(Value::as_str);
            let failed = error.is_some();
            // Other export errors can carry local paths; this one names only
            // tracks and plug-in instances, and the agent must tell the user.
            let message = match error {
                Some(error) if error.starts_with("export_plugins_unavailable:") => format!(
                    "{error}. These plug-ins could not start, so nothing was exported. Ask the user to rescan plug-ins in Settings, or replace or turn off these plug-ins."
                ),
                Some(_) => "Export failed; inspect runtime event details.".to_owned(),
                None => String::new(),
            };
            jobs.export = Some(json!({
                "request_id": self.request_id,
                "status": if !done {"running"} else if failed {"failed"} else {"completed"},
                "progress": payload.get("progress"),
                "degraded": payload.get("degraded"),
                "warnings": payload.get("warnings"),
                "artifact": if done && !failed { payload.get("artifact") } else { None },
                "error": failed.then_some(message),
            }));
        }
    }
}

#[derive(Default)]
struct AgentJobState {
    imports: HashMap<String, Value>,
    import_order: VecDeque<String>,
    export: Option<Value>,
}

fn mark_export_start_failed(jobs: &Arc<Mutex<AgentJobState>>, request_id: &str) {
    if let Ok(mut jobs) = jobs.lock()
        && jobs.export.as_ref().is_some_and(|status| {
            status.get("request_id").and_then(Value::as_str) == Some(request_id)
                && status.get("status").and_then(Value::as_str) == Some("pending")
        })
    {
        jobs.export = Some(json!({
            "request_id": request_id,
            "status": "failed",
            "error": "Export could not start."
        }));
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ImportTrackArgs {
    path: PathBuf,
    track_id: TrackId,
    start_sample: i64,
    job_id: String,
    /// Project revision the requesting agent planned this import against.
    expected_revision: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ImportNewTrackArgs {
    path: PathBuf,
    start_sample: i64,
    job_id: String,
    /// Project revision the requesting agent planned this import against.
    expected_revision: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExportArgs {
    config: ExportConfigArgs,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExportStatusArgs {
    /// Optional request identifier returned by export_audio; rejects stale status reads.
    request_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExportArtifactArgs {
    manifest_path: PathBuf,
    /// Optional render job UUID from the durable manifest.
    job_id: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ExportConfigArgs {
    output_path: PathBuf,
    target_hz: u32,
    bits_per_sample: u16,
    range_kind: String,
    is_stem: bool,
    tail_seconds: Option<f32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CaptureStartArgs {
    path: PathBuf,
    sample_rate: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CancelImportArgs {
    job_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ImportStatusArgs {
    job_id: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AnalyzeAudioFileArgs {
    path: PathBuf,
    kind: AnalysisKind,
    range: Option<SampleRange>,
}

#[derive(Debug, serde::Serialize, JsonSchema)]
struct AudioFileAnalysis {
    path: PathBuf,
    sample_rate: u32,
    channels: u16,
    source_frames: u64,
    analyzed_range: SampleRange,
    truncated: bool,
    analysis: AnalysisSummary,
}

const MAX_AUDIO_FILE_ANALYSIS_SECONDS: u64 = 60;
const MAX_AUDIO_FILE_ANALYSIS_SAMPLES: u64 = 16 * 1024 * 1024;

fn analyze_audio_file(
    path: &std::path::Path,
    kind: AnalysisKind,
    requested: Option<SampleRange>,
) -> ToolResult<AudioFileAnalysis> {
    if kind == AnalysisKind::Embedding {
        return Err(ToolError::new(
            ToolErrorCode::NotAvailable,
            "Audio file embedding analysis is not available in the desktop runtime.",
        ));
    }
    let mut reader = hound::WavReader::open(path).map_err(|_| {
        ToolError::new(
            ToolErrorCode::Validation,
            "The audio file could not be decoded as a supported WAV.",
        )
    })?;
    let spec = reader.spec();
    if spec.channels == 0
        || spec.channels > 64
        || !(8_000..=384_000).contains(&spec.sample_rate)
        || !matches!(
            (spec.sample_format, spec.bits_per_sample),
            (hound::SampleFormat::Float, 32) | (hound::SampleFormat::Int, 8 | 16 | 24 | 32)
        )
    {
        return Err(ToolError::new(
            ToolErrorCode::Validation,
            "The WAV format must use 8–384 kHz, at least one channel, and PCM 8/16/24/32-bit or float32 samples.",
        ));
    }
    let source_frames = u64::from(reader.duration());
    if source_frames == 0 {
        return Err(ToolError::new(
            ToolErrorCode::Validation,
            "The WAV contains no audio frames.",
        ));
    }
    let start = requested.map_or(0, |range| range.start_sample);
    let requested_end = requested.map_or(source_frames, |range| range.end_sample);
    if requested_end <= start || start >= source_frames {
        return Err(ToolError::new(
            ToolErrorCode::Validation,
            "The requested audio sample range is empty or outside the WAV.",
        ));
    }
    let max_frames = (u64::from(spec.sample_rate) * MAX_AUDIO_FILE_ANALYSIS_SECONDS)
        .min(MAX_AUDIO_FILE_ANALYSIS_SAMPLES / u64::from(spec.channels));
    let end = requested_end
        .min(source_frames)
        .min(start.saturating_add(max_frames));
    let truncated = end < requested_end;
    reader.seek(start as u32).map_err(|_| {
        ToolError::new(
            ToolErrorCode::Validation,
            "The requested audio sample range could not be read.",
        )
    })?;
    let channels = usize::from(spec.channels);
    let sample_count = usize::try_from((end - start) * channels as u64).map_err(|_| {
        ToolError::new(
            ToolErrorCode::Validation,
            "The requested audio range is too large to analyze.",
        )
    })?;
    let samples = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .take(sample_count)
            .collect::<Result<Vec<_>, _>>(),
        hound::SampleFormat::Int => {
            let scale = 2_f32.powi(i32::from(spec.bits_per_sample) - 1);
            reader
                .samples::<i32>()
                .take(sample_count)
                .map(|sample| sample.map(|value| value as f32 / scale))
                .collect::<Result<Vec<_>, _>>()
        }
    }
    .map_err(|_| {
        ToolError::new(
            ToolErrorCode::Validation,
            "The requested WAV audio range is incomplete or corrupt.",
        )
    })?;
    if samples.len() != sample_count || samples.iter().any(|sample| !sample.is_finite()) {
        return Err(ToolError::new(
            ToolErrorCode::Validation,
            "The WAV contains incomplete frames or non-finite samples in the requested range.",
        ));
    }
    Ok(AudioFileAnalysis {
        path: std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()),
        sample_rate: spec.sample_rate,
        channels: spec.channels,
        source_frames,
        analyzed_range: SampleRange {
            start_sample: start,
            end_sample: end,
        },
        truncated,
        analysis: float_dsp::analyze_interleaved(&samples, spec.channels, spec.sample_rate, kind),
    })
}

fn description<T: JsonSchema>(method: &str, summary: &str) -> AgentToolDescription {
    AgentToolDescription {
        method: method.into(),
        description: summary.into(),
        parameters: serde_json::to_value(schemars::schema_for!(T))
            .unwrap_or_else(|_| json!({"type":"object", "additionalProperties":false})),
    }
}

fn decode<T: serde::de::DeserializeOwned>(params: Value) -> ToolResult<T> {
    float_tools::decode_operation_arguments(
        params,
        "Invalid desktop operation arguments; consult get_agent_tools.",
    )
}

fn desktop_error(_error: impl std::fmt::Display) -> ToolError {
    ToolError::new(
        ToolErrorCode::Internal,
        "Desktop operation failed; inspect the project and runtime status.",
    )
}

/// Runtime-bound adapter for operations that require the desktop facade or audio output tap.
pub struct DesktopAgentAdapter {
    facade: DesktopFacade,
    catalog: PluginCatalogManager,
    config_dir: PathBuf,
    capture: Mutex<Option<OutputCaptureSession>>,
    handoff_active: AtomicBool,
    event_sink: Mutex<Option<Arc<dyn DynEventSink>>>,
    editor_opener: Mutex<Option<Arc<PluginEditorOpener>>>,
    editor_computer: Mutex<Option<Arc<crate::agent_plugin_computer::Controller>>>,
    jobs: Arc<Mutex<AgentJobState>>,
}

type PluginEditorOpener = dyn Fn(float_core::InstanceId) -> ToolResult<Value> + Send + Sync;

#[cfg(test)]
impl DesktopAgentAdapter {
    pub(crate) fn emit_import_progress_for_test(&self, job_id: &str, payload: Value) {
        ImportWaitSink {
            forward: self.sink(),
            job_id: job_id.to_owned(),
            jobs: Arc::clone(&self.jobs),
        }
        .emit_json("float://import-progress", payload);
    }
}

impl DesktopAgentAdapter {
    pub(crate) fn new(
        facade: DesktopFacade,
        catalog: PluginCatalogManager,
        config_dir: PathBuf,
    ) -> Self {
        Self {
            facade,
            catalog,
            config_dir,
            capture: Mutex::new(None),
            handoff_active: AtomicBool::new(false),
            event_sink: Mutex::new(None),
            editor_opener: Mutex::new(None),
            editor_computer: Mutex::new(None),
            jobs: Arc::new(Mutex::new(AgentJobState::default())),
        }
    }

    /// Mirrors agent progress to the active shell.
    pub fn set_event_sink(&self, sink: Arc<dyn DynEventSink>) {
        if let Ok(mut current) = self.event_sink.lock() {
            *current = Some(sink);
        }
    }

    /// Installs the shell callback for opening native editors.
    pub fn set_editor_opener(&self, opener: Arc<PluginEditorOpener>) {
        if let Ok(mut current) = self.editor_opener.lock() {
            *current = Some(opener);
        }
    }

    /// Routes editor observations and input through the owning shell.
    pub fn set_editor_computer(&self, controller: Arc<crate::agent_plugin_computer::Controller>) {
        if let Ok(mut current) = self.editor_computer.lock() {
            *current = Some(controller);
        }
    }

    /// Blocks new editor operations while project ownership changes.
    pub fn set_handoff_active(&self, active: bool) -> ToolResult<()> {
        let _capture = self.capture.lock().map_err(desktop_error)?;
        self.handoff_active.store(active, Ordering::Release);
        Ok(())
    }

    fn sink(&self) -> AdapterEventSink {
        AdapterEventSink(self.event_sink.lock().ok().and_then(|sink| sink.clone()))
    }

    fn plugin_settings(&self) -> ToolResult<crate::settings::PluginSettings> {
        self.catalog
            .refresh_settings(&self.config_dir)
            .map_err(desktop_error)
    }

    fn register_import(&self, job_id: &str) -> ToolResult<()> {
        let mut jobs = self.jobs.lock().map_err(desktop_error)?;
        while jobs.import_order.len() >= 100 {
            if let Some(oldest) = jobs.import_order.pop_front() {
                jobs.imports.remove(&oldest);
            }
        }
        jobs.import_order.push_back(job_id.to_owned());
        jobs.imports.insert(
            job_id.to_owned(),
            json!({"job_id":job_id,"status":"pending","stage":"queued","progress":0.0}),
        );
        Ok(())
    }
}

impl SharedAgentAdapter for DesktopAgentAdapter {
    fn plugin_display_name(&self, id: &float_core::PluginId) -> Option<String> {
        let id = crate::agent_music_operations::qualified_id(id);
        self.catalog.plugin_display_name(&id)
    }

    fn descriptions(&self) -> Vec<AgentToolDescription> {
        let mut descriptions = vec![
            description::<PluginCatalogArgs>(
                "get_plugin_catalog",
                "Read installed plug-ins and scan status. Filter by query, role, or usable_only; results are paged (default 50, use next_offset for more). `support` is a confidence label: experimental plug-ins work the same as stable ones.",
            ),
            description::<EmptyArgs>("get_plugin_scan_status", "Read plug-in discovery progress."),
            description::<OpenPluginEditorArgs>(
                "open_plugin_editor",
                "Open or focus an existing plug-in editor in the desktop shell. Prefer installed external instruments over built-ins; when an external plug-in is silent or unregistered, open its editor instead of falling back or asking the user to pick a sound. Returns the actual editor kind and product window_title. Titles can repeat; match owner process and instance, never title alone. Native editors belong to a child process, not the DAW webview. Use owner.app_path (or owner.executable/process_id) to select the real host in computer use; the bare name float-plugin-host may not resolve. Use get_plugin_editor_snapshot and plugin_editor_input to see the native vendor UI, select a fitting sound, verify audio, then stop transport and register it with save_plugin_preset (AU or VST3) or save_track_preset for a whole chain. A generic editor cannot display the vendor preset browser. Headless mode returns not_available. Verify restoration and audio.",
            ),
            description::<LoopSearchArgs>(
                "search_loop_library",
                "Search user-approved local loop folders by natural-language audio description and filename. Returns local source paths, similarity scores and measured audio metadata. Optional filters.genre/mood select uncalibrated audio_embedding candidates (or unknown), before limit: genre electronic/hip_hop/rock/jazz/classical/ambient; mood energetic/calm/dark/bright/melancholic/dreamy. These rankings are not genre/mood facts or probabilities; filename/path metadata is separate. Import a chosen path with import_media_new_track or import_media_to_track.",
            ),
            description::<EmptyArgs>(
                "get_loop_library_index_status",
                "Read loop indexing progress and retry state without running inference or requesting a refresh.",
            ),
            description::<LoopInspectArgs>(
                "inspect_loop_library_item",
                "Read analyzed format, duration, level and source details for a loop returned by search_loop_library.",
            ),
            description::<LoadLoopArgs>(
                "load_loop_into_track",
                "Load a loop by its stable library ID into an existing audio track. The operation revalidates approved-library membership and the indexed file stamp, and commits only at expected_revision.",
            ),
            loop_index_refresh_description(),
            description::<EmptyArgs>(
                "reanalyze_loop_library",
                "Queue full background re-analysis of the local loop library.",
            ),
            description::<EmptyArgs>(
                "start_plugin_scan",
                "Start the app-wide isolated plug-in discovery scan.",
            ),
            description::<ImportTrackArgs>(
                "import_media_to_track",
                "Import local audio and add it to an existing track.",
            ),
            description::<ImportNewTrackArgs>(
                "import_media_new_track",
                "Import local audio into a new audio track.",
            ),
            description::<CancelImportArgs>("cancel_import", "Cancel an active audio import job."),
            description::<ImportStatusArgs>(
                "get_import_status",
                "Read pending, running or terminal state for an imported audio job.",
            ),
            description::<ExportArgs>(
                "export_audio",
                "Render the project or stems to the requested output path.",
            ),
            description::<float_media::MidiExportArgs>(
                "export_midi",
                "Write the committed project's MIDI as a Type 1 .mid file at a new path. Select tracks or the loop range if requested; existing files cannot be overwritten.",
            ),
            description::<EmptyArgs>("cancel_export", "Cancel the active audio export."),
            description::<ExportStatusArgs>(
                "get_export_status",
                "Read pending, running or terminal state for the latest audio export; optionally fence by request_id.",
            ),
            description::<ExportArtifactArgs>(
                "get_export_artifact",
                "Recover one explicitly named durable export manifest and verify its files. This does not assess audio quality or current project revision.",
            ),
            description::<CaptureStartArgs>(
                "capture_start",
                "Capture actual output-tap audio to a local WAV path.",
            ),
            description::<EmptyArgs>(
                "capture_stop",
                "Stop output-tap capture and return its sample report.",
            ),
            description::<EmptyArgs>(
                "capture_status",
                "Read output-tap capture and drop counters.",
            ),
            description::<AnalyzeAudioFileArgs>(
                "analyze_audio_file",
                "Measure a local WAV artifact's loudness, spectrum or diagnostics. Reads at most 60 seconds and reports the exact analyzed sample range and truncation.",
            ),
        ];
        descriptions.extend(crate::agent_plugin_computer::descriptions());
        descriptions.extend(crate::agent_runtime_operations::descriptions());
        descriptions.extend(crate::agent_music_operations::descriptions());
        descriptions.extend(crate::agent_sound_recording::descriptions());
        descriptions.extend(crate::agent_plugin_presets::descriptions());
        descriptions.extend(crate::agent_track_presets::descriptions());
        descriptions
    }

    fn requires_execution(&self, method: &str) -> bool {
        if let Some(required) = crate::agent_runtime_operations::requires_execution(method) {
            return required;
        }
        if let Some(required) = crate::agent_music_operations::requires_execution(method) {
            return required;
        }
        if let Some(required) = crate::agent_sound_recording::requires_execution(method) {
            return required;
        }
        if let Some(required) = crate::agent_plugin_presets::requires_execution(method) {
            return required;
        }
        if let Some(required) = crate::agent_track_presets::requires_execution(method) {
            return required;
        }
        shared_method_requires_execution(method)
    }

    fn save_project(&self) -> Option<ToolResult<Value>> {
        Some((|| {
            let result = self.facade.save_project_result().map_err(|_| {
                ToolError::new(
                    ToolErrorCode::PersistenceFailed,
                    "The project could not be saved. Check the project and storage status, then retry.",
                )
            })?;
            Ok(json!({
                "manifest": result.manifest(),
                "capture_outcome_sequence": result.capture_outcome_sequence,
                "plugin_state_capture_deferred": result.plugin_state_capture_deferred,
                "plugin_state_capture_incomplete": result.plugin_state_capture_incomplete,
            }))
        })())
    }

    fn call(&self, method: &str, params: Value) -> ToolResult<Value> {
        self.call_with_context(
            method,
            params,
            float_core::ApplyContext::execute(
                float_core::Actor::AI {
                    session_id: "desktop-runtime-agent".into(),
                },
                crate::facade::now_timestamp(),
                float_core::CommandPolicy::for_level(
                    float_core::PermissionLevel::ExecuteSafe,
                    float_tools::DEFAULT_MAX_BATCH_SIZE,
                ),
            )
            .with_source(float_core::ActionSource::Ai),
        )
    }

    fn call_with_context(
        &self,
        method: &str,
        params: Value,
        context: float_core::ApplyContext,
    ) -> ToolResult<Value> {
        if crate::agent_sound_recording::requires_execution(method).is_some() {
            return crate::agent_sound_recording::call(&self.facade, method, params, context)
                .unwrap_or_else(|| {
                    Err(ToolError::new(
                        ToolErrorCode::NotAvailable,
                        "Sound or recording operation is unavailable.",
                    ))
                });
        }
        if crate::agent_plugin_presets::requires_execution(method).is_some() {
            // A failed settings read only hides third-party plug-ins from the catalog.
            let _ = self.plugin_settings();
            return crate::agent_plugin_presets::call(
                &self.facade,
                &self.catalog.snapshot().plugins,
                &self.config_dir,
                method,
                params,
                context,
            );
        }
        if crate::agent_track_presets::requires_execution(method).is_some() {
            let _ = self.plugin_settings();
            return crate::agent_track_presets::call(
                &self.facade,
                &self.catalog.snapshot().plugins,
                &self.config_dir,
                method,
                params,
                context,
            );
        }
        if crate::agent_music_operations::requires_execution(method).is_some() {
            let sounds = if crate::agent_music_operations::uses_sound_catalog(method) {
                crate::agent_music_operations::SoundCatalog::from_manager(
                    &self.catalog,
                    &self.config_dir,
                    method,
                )
            } else {
                crate::agent_music_operations::SoundCatalog::default()
            };
            return crate::agent_music_operations::call(
                &self.facade,
                &sounds,
                method,
                params,
                context,
            )
            .unwrap_or_else(|| {
                Err(ToolError::new(
                    ToolErrorCode::NotAvailable,
                    "Music operation is unavailable.",
                ))
            });
        }
        if crate::agent_runtime_operations::requires_execution(method).is_some() {
            return crate::agent_runtime_operations::call(&self.facade, method, params)
                .unwrap_or_else(|| {
                    Err(ToolError::new(
                        ToolErrorCode::NotAvailable,
                        "Runtime operation is unavailable.",
                    ))
                });
        }
        if matches!(method, "get_plugin_editor_snapshot" | "plugin_editor_input") {
            if self.handoff_active.load(Ordering::Acquire) {
                return Err(ToolError::new(
                    ToolErrorCode::NotAvailable,
                    "Plug-in computer use is paused during project handoff.",
                ));
            }
            let controller = self.editor_computer.lock().map_err(desktop_error)?.clone()
                .ok_or_else(|| ToolError::new(ToolErrorCode::NotAvailable, "Native plug-in computer use requires the desktop shell with a supported native capture backend."))?;
            return controller(method, params);
        }
        match method {
            "open_plugin_editor" => {
                let args: OpenPluginEditorArgs = decode(params)?;
                if !self
                    .facade
                    .plugin_instance_exists(args.instance_id)
                    .map_err(desktop_error)?
                {
                    return Err(ToolError::new(
                        ToolErrorCode::NotFound,
                        "Plug-in instance is no longer available in the project.",
                    ));
                }
                if self.handoff_active.load(Ordering::Acquire) {
                    return Err(ToolError::new(
                        ToolErrorCode::NotAvailable,
                        "Plug-in editors are paused during project handoff.",
                    ));
                }
                let opener = self.editor_opener.lock().map_err(desktop_error)?.clone()
                    .ok_or_else(|| ToolError::new(
                        ToolErrorCode::NotAvailable,
                        "Plug-in editor windows require the desktop shell.",
                    ).with_hint("Launch Float DAW with --non-interactive --automation, without --headless. Use saved presets or exact parameter metadata when no desktop is available."))?;
                opener(args.instance_id)
            }
            "search_loop_library" => {
                let args: LoopSearchArgs = decode(params)?;
                let result = crate::loop_search::search_filtered(
                    &self.config_dir,
                    &args.query,
                    args.limit.unwrap_or(20),
                    &args.filters.unwrap_or_default(),
                )
                .map_err(desktop_error)?;
                Ok(result)
            }
            "get_loop_library_index_status" => {
                let _: EmptyArgs = decode(params)?;
                Ok(crate::loop_search::get_loop_library_index_status(
                    &self.config_dir,
                ))
            }
            "inspect_loop_library_item" => {
                let args: LoopInspectArgs = decode(params)?;
                crate::loop_search::inspect(&self.config_dir, &args.id).map_err(desktop_error)
            }
            "load_loop_into_track" => {
                let args: LoadLoopArgs = decode(params)?;
                let path = crate::loop_search::approved_path_for_id(&self.config_dir, &args.id)
                    .map_err(desktop_error)?;
                self.register_import(&args.job_id)?;
                let sink = ImportWaitSink {
                    forward: self.sink(),
                    job_id: args.job_id.clone(),
                    jobs: Arc::clone(&self.jobs),
                };
                let job_id = self
                    .facade
                    .import_media_to_track_with_context(
                        sink,
                        &path,
                        args.track_id,
                        args.start_sample,
                        args.job_id.clone(),
                        crate::facade::ImportCommitFence {
                            context: context.clone(),
                            expected_revision: Some(float_core::ProjectRevision::new(
                                args.expected_revision,
                            )),
                        },
                    )
                    .map_err(|error| {
                        if let Ok(mut jobs) = self.jobs.lock() {
                            jobs.imports.insert(args.job_id.clone(), json!({"job_id": args.job_id, "status":"failed", "stage":"failed", "error":"Import could not start."}));
                        }
                        desktop_error(error)
                    })?;
                Ok(json!({"job_id": job_id, "status": "pending", "stage": "queued"}))
            }
            "refresh_loop_library_index" => {
                let _: EmptyArgs = decode(params)?;
                Ok(crate::loop_search::request_refresh(&self.config_dir, true))
            }
            "reanalyze_loop_library" => {
                let _: EmptyArgs = decode(params)?;
                Ok(crate::loop_search::request_reanalysis(&self.config_dir))
            }
            "analyze_audio_file" => {
                let args: AnalyzeAudioFileArgs = decode(params)?;
                serde_json::to_value(analyze_audio_file(&args.path, args.kind, args.range)?)
                    .map_err(desktop_error)
            }
            "get_plugin_catalog" => {
                let args: PluginCatalogArgs = decode(params)?;
                self.plugin_settings()?;
                Ok(plugin_catalog_page(self.catalog.snapshot(), &args))
            }
            "get_plugin_scan_status" => {
                let _: EmptyArgs = decode(params)?;
                self.plugin_settings()?;
                serde_json::to_value(self.catalog.snapshot().status).map_err(desktop_error)
            }
            "start_plugin_scan" => {
                let _: EmptyArgs = decode(params)?;
                let settings = self.plugin_settings()?;
                self.catalog.start_scan(&settings).map_err(desktop_error)?;
                serde_json::to_value(self.catalog.snapshot().status).map_err(desktop_error)
            }
            "import_media_to_track" => {
                let args: ImportTrackArgs = decode(params)?;
                let snapshot_revision = self.facade.project_snapshot().map_err(desktop_error)?.1;
                let expected_revision = args
                    .expected_revision
                    .map(float_core::ProjectRevision::new)
                    .unwrap_or(snapshot_revision);
                self.register_import(&args.job_id)?;
                let sink = ImportWaitSink {
                    forward: self.sink(),
                    job_id: args.job_id.clone(),
                    jobs: Arc::clone(&self.jobs),
                };
                let job_id = self
                    .facade
                    .import_media_to_track_with_context(
                        sink,
                        &args.path,
                        args.track_id,
                        args.start_sample,
                        args.job_id.clone(),
                        crate::facade::ImportCommitFence {
                            context: context.clone(),
                            expected_revision: Some(expected_revision),
                        },
                    )
                    .map_err(|error| {
                        if let Ok(mut jobs) = self.jobs.lock() {
                            jobs.imports.insert(args.job_id.clone(), json!({"job_id": args.job_id, "status":"failed", "stage":"failed", "error":"Import could not start."}));
                        }
                        desktop_error(error)
                    })?;
                Ok(json!({"job_id": job_id, "status": "pending", "stage": "queued"}))
            }
            "import_media_new_track" => {
                let args: ImportNewTrackArgs = decode(params)?;
                let snapshot_revision = self.facade.project_snapshot().map_err(desktop_error)?.1;
                let expected_revision = args
                    .expected_revision
                    .map(float_core::ProjectRevision::new)
                    .unwrap_or(snapshot_revision);
                self.register_import(&args.job_id)?;
                let sink = ImportWaitSink {
                    forward: self.sink(),
                    job_id: args.job_id.clone(),
                    jobs: Arc::clone(&self.jobs),
                };
                let job_id = self
                    .facade
                    .import_media_new_track_with_context(
                        sink,
                        &args.path,
                        args.start_sample,
                        args.job_id.clone(),
                        crate::facade::ImportCommitFence {
                            context: context.clone(),
                            expected_revision: Some(expected_revision),
                        },
                    )
                    .map_err(|error| {
                        if let Ok(mut jobs) = self.jobs.lock() {
                            jobs.imports.insert(args.job_id.clone(), json!({"job_id": args.job_id, "status":"failed", "stage":"failed", "error":"Import could not start."}));
                        }
                        desktop_error(error)
                    })?;
                Ok(json!({"job_id": job_id, "status": "pending", "stage": "queued"}))
            }
            "cancel_import" => {
                let args: CancelImportArgs = decode(params)?;
                self.facade.cancel_import(&args.job_id);
                Ok(Value::Null)
            }
            "get_import_status" => {
                let args: ImportStatusArgs = decode(params)?;
                self.jobs
                    .lock()
                    .map_err(desktop_error)?
                    .imports
                    .get(&args.job_id)
                    .cloned()
                    .ok_or_else(|| {
                        ToolError::new(
                            ToolErrorCode::NotFound,
                            "Import job not found or already expired.",
                        )
                    })
            }
            "export_audio" => {
                let args: ExportArgs = decode(params)?;
                let request_id = uuid::Uuid::new_v4().to_string();
                if let Ok(mut jobs) = self.jobs.lock() {
                    if jobs.export.as_ref().is_some_and(|status| {
                        matches!(
                            status.get("status").and_then(Value::as_str),
                            Some("pending" | "running")
                        )
                    }) {
                        return Err(ToolError::new(
                            ToolErrorCode::Validation,
                            "An audio export is already pending or running; poll get_export_status first.",
                        ));
                    }
                    jobs.export =
                        Some(json!({"request_id":request_id,"status":"pending","progress":0.0}));
                }
                let sink = ExportWaitSink {
                    forward: self.sink(),
                    jobs: Arc::clone(&self.jobs),
                    request_id: request_id.clone(),
                };
                let config = float_engine::ExportConfig {
                    output_path: args.config.output_path,
                    target_hz: args.config.target_hz,
                    bits_per_sample: args.config.bits_per_sample,
                    range_kind: args.config.range_kind,
                    is_stem: args.config.is_stem,
                    tail_seconds: args.config.tail_seconds.unwrap_or(2.0),
                };
                if let Err(error) = self.facade.export_audio(sink, config) {
                    mark_export_start_failed(&self.jobs, &request_id);
                    return Err(desktop_error(error));
                }
                Ok(json!({"request_id":request_id,"status":"pending","progress":0.0}))
            }
            "export_midi" => {
                let args: float_media::MidiExportArgs = decode(params)?;
                let result =
                    self.facade
                        .export_midi(&args, false)
                        .map_err(|error| match error {
                            crate::facade::DesktopError::Tool(tool) => tool,
                            other => desktop_error(other),
                        })?;
                serde_json::to_value(result).map_err(desktop_error)
            }
            "get_export_status" => {
                let args: ExportStatusArgs = decode(params)?;
                let status = self
                    .jobs
                    .lock()
                    .map_err(desktop_error)?
                    .export
                    .clone()
                    .ok_or_else(|| {
                        ToolError::new(
                            ToolErrorCode::NotFound,
                            "No export has been started in this runtime.",
                        )
                    })?;
                if args
                    .request_id
                    .as_ref()
                    .is_some_and(|id| status.get("request_id").and_then(Value::as_str) != Some(id))
                {
                    return Err(ToolError::new(
                        ToolErrorCode::NotFound,
                        "Export request not found or superseded.",
                    ));
                }
                Ok(status)
            }
            "get_export_artifact" => {
                let args: ExportArtifactArgs = decode(params)?;
                let (project, _) = self.facade.project_snapshot().map_err(desktop_error)?;
                let artifact = float_engine::recover_export_artifact(
                    &args.manifest_path,
                    project.meta().project_id(),
                    args.job_id.as_deref(),
                )
                .map_err(|_| {
                    ToolError::new(
                        ToolErrorCode::Validation,
                        "Export manifest or its output files failed validation.",
                    )
                })?;
                Ok(json!({
                    "status":"recovered",
                    "persisted":true,
                    "audio_quality_verified":false,
                    "current_project_revision_verified":false,
                    "artifact":artifact,
                }))
            }
            "cancel_export" => {
                let _: EmptyArgs = decode(params)?;
                serde_json::to_value(self.facade.cancel_export().map_err(desktop_error)?)
                    .map_err(desktop_error)
            }
            "capture_start" => {
                let args: CaptureStartArgs = decode(params)?;
                let mut capture = self.capture.lock().map_err(desktop_error)?;
                if self.handoff_active.load(Ordering::Acquire) {
                    return Err(ToolError::new(
                        ToolErrorCode::Validation,
                        "Output capture cannot start during project handoff.",
                    ));
                }
                let sample_rate = args.sample_rate.unwrap_or(
                    self.facade
                        .query_state()
                        .map_err(desktop_error)?
                        .sample_rate,
                );
                if capture.is_some() {
                    return Err(ToolError::new(
                        ToolErrorCode::Validation,
                        "An output capture is already active.",
                    ));
                }
                let session = self
                    .facade
                    .output_tap()
                    .start_capture(&args.path, sample_rate)
                    .map_err(desktop_error)?;
                *capture = Some(session);
                Ok(json!({"path": args.path, "sample_rate": sample_rate}))
            }
            "capture_stop" => {
                let _: EmptyArgs = decode(params)?;
                let session = self
                    .capture
                    .lock()
                    .map_err(desktop_error)?
                    .take()
                    .ok_or_else(|| {
                        ToolError::new(ToolErrorCode::NotFound, "No output capture is active.")
                    })?;
                let report: OutputCaptureReport = session.stop().map_err(desktop_error)?;
                serde_json::to_value(report).map_err(desktop_error)
            }
            "capture_status" => {
                let _: EmptyArgs = decode(params)?;
                let tap = self.facade.output_tap();
                Ok(
                    json!({"active": self.capture.lock().map(|slot| slot.is_some()).unwrap_or(false), "enabled": tap.is_enabled(), "captured_samples": tap.captured_samples(), "dropped_samples": tap.dropped_samples()}),
                )
            }
            _ => Err(ToolError::new(
                ToolErrorCode::NotAvailable,
                "Unknown desktop operation.",
            )),
        }
    }
}

#[cfg(test)]
mod loop_index_agent_api_tests {
    use super::*;

    #[test]
    fn loop_index_refresh_is_described_and_does_not_require_project_execution() {
        let description = loop_index_refresh_description();
        assert_eq!(description.method, "refresh_loop_library_index");
        assert!(description.description.contains("background refresh"));
        assert!(description.parameters.is_object());
        assert!(!shared_method_requires_execution(
            "refresh_loop_library_index"
        ));
        assert!(shared_method_requires_execution("import_media_new_track"));
        assert!(!shared_method_requires_execution(
            "get_loop_library_index_status"
        ));
    }

    #[test]
    fn midi_export_agent_contract_does_not_allow_overwrite() {
        let schema = description::<float_media::MidiExportArgs>("export_midi", "").parameters;
        assert_eq!(schema["additionalProperties"], false);
        assert!(schema["properties"].get("overwrite").is_none());
        let clean = json!({"output_path":"song.mid", "track_ids": null});
        assert!(decode::<float_media::MidiExportArgs>(clean).is_ok());
        let overwrite = json!({"output_path":"song.mid", "overwrite": false});
        assert!(decode::<float_media::MidiExportArgs>(overwrite).is_err());
        assert_eq!(
            shared_method_requires_execution("export_midi"),
            shared_method_requires_execution("export_audio")
        );
        assert!(shared_method_requires_execution("export_midi"));
    }

    #[test]
    fn stable_loop_import_requires_id_target_job_and_observed_revision() {
        let track_id = TrackId::from_uuid(uuid::Uuid::new_v4());
        let valid = json!({
            "id":"loop-stable-id",
            "track_id":track_id,
            "start_sample":0,
            "job_id":"job-1",
            "expected_revision":12
        });
        assert!(decode::<LoadLoopArgs>(valid).is_ok());
        assert!(
            decode::<LoadLoopArgs>(json!({
                "id":"loop-stable-id",
                "track_id":track_id,
                "start_sample":0,
                "job_id":"job-1"
            }))
            .is_err()
        );
        assert!(
            decode::<LoadLoopArgs>(json!({
                "path":"/tmp/audio.wav",
                "track_id":track_id,
                "start_sample":0,
                "job_id":"job-1",
                "expected_revision":12
            }))
            .is_err()
        );
    }

    #[test]
    fn opening_a_plugin_editor_is_an_explicit_ui_request_contract() {
        let instance_id = float_core::InstanceId::from_uuid(uuid::Uuid::new_v4());
        assert_eq!(
            decode::<OpenPluginEditorArgs>(json!({"instance_id":instance_id}))
                .unwrap()
                .instance_id,
            instance_id
        );
        assert!(shared_method_requires_execution("open_plugin_editor"));
    }

    #[test]
    fn plugin_editor_open_reports_headless_failure_and_retries_the_shell_each_time() {
        let directory = tempfile::tempdir().unwrap();
        let booted = crate::boot::boot_runtime(
            &crate::boot::BootOptions {
                project_dir: directory.path().join("editor.floatproj"),
                force_new: true,
                app_version: "test".into(),
                config_dir: directory.path().join("config"),
                work_root: directory.path().join("work"),
                audio: crate::AudioMode::Null,
                plugin_catalog: None,
            },
            &crate::boot::NonInteractivePrompter::default(),
        )
        .unwrap();
        let runtime = booted.runtime;
        let api = float_tools::ToolApi::new(
            Arc::clone(&runtime._service),
            "editor-test",
            float_core::PermissionLevel::ExecuteSafe,
            None,
        );
        let adapter: Arc<dyn SharedAgentAdapter> = runtime.agent_adapter.clone();
        api.install_agent_adapter(&adapter);
        let created = api
            .agent_call(
                "create_midi_part",
                json!({
                    "name":"Editor test", "instrument":"synth", "bars":"1-1",
                    "notes":"1:1 C4 1",
                }),
            )
            .unwrap();
        let (project, revision) = api.current_project().unwrap();
        let track_id: float_core::TrackId =
            serde_json::from_value(created["created"]["track_id"].clone()).unwrap();
        let instance = project.track(track_id).unwrap().chain()[0].id();
        assert_eq!(
            serde_json::to_value(instance).unwrap(),
            created["created"]["instrument_instance_id"]
        );
        let args = json!({"instance_id":instance});
        let error = api
            .agent_call("open_plugin_editor", args.clone())
            .unwrap_err();
        assert_eq!(error.code(), ToolErrorCode::NotAvailable);
        assert!(error.message().contains("desktop shell"));

        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = calls.clone();
        runtime
            .agent_adapter
            .set_editor_opener(Arc::new(move |received| {
                assert_eq!(received, instance);
                if observed.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err(ToolError::new(ToolErrorCode::NotAvailable, "editor failed"));
                }
                Ok(json!({"kind":"generic", "window_title":"instance window"}))
            }));
        assert!(api.agent_call("open_plugin_editor", args.clone()).is_err());
        for _ in 0..2 {
            let opened = api.agent_call("open_plugin_editor", args.clone()).unwrap();
            assert_eq!(opened["kind"], "generic");
            assert_eq!(opened["window_title"], "instance window");
            assert!(opened.get("editor_open_request").is_none());
        }
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        runtime.agent_adapter.set_handoff_active(true).unwrap();
        assert!(api.agent_call("open_plugin_editor", args.clone()).is_err());
        runtime.agent_adapter.set_handoff_active(false).unwrap();
        assert!(
            api.agent_call(
                "open_plugin_editor",
                json!({"instance_id":uuid::Uuid::new_v4()})
            )
            .is_err()
        );
        let read_only = float_tools::ToolApi::new(
            Arc::clone(&runtime._service),
            "editor-observer",
            float_core::PermissionLevel::ReadOnly,
            None,
        );
        read_only.install_agent_adapter(&adapter);
        assert!(read_only.agent_call("open_plugin_editor", args).is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        for method in ["get_plugin_editor_snapshot", "plugin_editor_input"] {
            assert!(shared_method_requires_execution(method));
            assert_eq!(
                api.agent_call(method, json!({"instance_id":instance}))
                    .unwrap_err()
                    .code(),
                ToolErrorCode::NotAvailable
            );
        }
        let computer_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = computer_calls.clone();
        runtime
            .agent_adapter
            .set_editor_computer(Arc::new(move |_, _| {
                observed.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"ok":true}))
            }));
        for method in ["get_plugin_editor_snapshot", "plugin_editor_input"] {
            assert_eq!(
                read_only
                    .agent_call(method, json!({"instance_id":instance}))
                    .unwrap_err()
                    .code(),
                ToolErrorCode::PermissionDenied
            );
            runtime.agent_adapter.set_handoff_active(true).unwrap();
            assert!(
                api.agent_call(method, json!({"instance_id":instance}))
                    .is_err()
            );
            runtime.agent_adapter.set_handoff_active(false).unwrap();
            assert!(
                api.agent_call(method, json!({"instance_id":instance}))
                    .is_ok()
            );
        }
        assert_eq!(computer_calls.load(Ordering::SeqCst), 2);
        assert_eq!(api.current_project().unwrap().1, revision);
        runtime.shutdown().unwrap();
    }

    #[test]
    fn read_only_agent_can_force_loop_index_refresh_without_project_revision_change() {
        const CHILD_ENV: &str = "FLOAT_LOOP_REFRESH_READ_ONLY_TEST_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            let test_binary = std::env::current_exe().unwrap();
            let mut child = std::process::Command::new(test_binary)
                .arg("--exact")
                .arg("agent_adapter::loop_index_agent_api_tests::read_only_agent_can_force_loop_index_refresh_without_project_revision_change")
                .arg("--nocapture")
                .env(CHILD_ENV, "1")
                .spawn()
                .unwrap();
            assert!(child.wait().unwrap().success());
            return;
        }

        let directory = tempfile::tempdir().unwrap();
        let config_dir = directory.path().join("config");
        let booted = crate::boot::boot_runtime(
            &crate::boot::BootOptions {
                project_dir: directory.path().join("refresh-test.floatproj"),
                force_new: true,
                app_version: "test".into(),
                config_dir: config_dir.clone(),
                work_root: directory.path().join("work"),
                audio: crate::AudioMode::Null,
                plugin_catalog: None,
            },
            &crate::boot::NonInteractivePrompter::default(),
        )
        .unwrap();
        let runtime = booted.runtime;
        let api = float_tools::ToolApi::new_with_draft_store(
            Arc::clone(&runtime._service),
            "loop-index-read-only-test",
            float_core::PermissionLevel::ReadOnly,
            None,
            float_tools::DraftStore::default(),
        );
        let adapter: Arc<dyn SharedAgentAdapter> = runtime.agent_adapter.clone();
        api.install_agent_adapter(&adapter);
        runtime.agent_adapter.set_handoff_active(true).unwrap();
        let capture_error = runtime
            .agent_adapter
            .call(
                "capture_start",
                json!({"path": directory.path().join("must-not-start.wav")}),
            )
            .unwrap_err();
        assert!(capture_error.message().contains("project handoff"));
        runtime.agent_adapter.set_handoff_active(false).unwrap();
        let before = runtime._service.snapshot().unwrap().revision().get();

        let status = api
            .agent_call("get_loop_library_index_status", json!({}))
            .unwrap();
        assert!(status["indexing"].is_boolean());
        assert!(status["total"].is_number());
        assert!(status["embedded"].is_number());
        assert!(status["retry_pending"].is_boolean());

        let response = api
            .agent_call("refresh_loop_library_index", json!({}))
            .unwrap();

        assert_eq!(response["queued"], true);
        assert!(response["indexing"].is_boolean());
        assert!(response["total"].is_number());
        let after = runtime._service.snapshot().unwrap().revision().get();
        assert_eq!(after, before);

        runtime.shutdown().unwrap();
    }
}

#[cfg(test)]
mod audio_file_tests {
    use super::*;

    #[test]
    fn analyzes_wav_samples_and_reports_clamped_source_range() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known-level.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for frame in 0..240_000_u32 {
            let value = (0.25_f64
                * (2.0 * std::f64::consts::PI * 1_000.0 * f64::from(frame) / 48_000.0).sin()
                * f64::from(i16::MAX)) as i16;
            writer.write_sample(value).unwrap();
        }
        writer.finalize().unwrap();

        let report = analyze_audio_file(
            &path,
            AnalysisKind::Loudness,
            Some(SampleRange {
                start_sample: 0,
                end_sample: 300_000,
            }),
        )
        .unwrap();
        assert_eq!(report.sample_rate, 48_000);
        assert_eq!(report.channels, 1);
        assert_eq!(report.source_frames, 240_000);
        assert_eq!(report.analysis.frames, 240_000);
        assert_eq!(
            report.analyzed_range,
            SampleRange {
                start_sample: 0,
                end_sample: 240_000
            }
        );
        assert!(report.truncated);
        let measured = report.analysis.loudness.unwrap().true_peak_dbtp;
        assert!(
            (-12.4..=-11.7).contains(&measured),
            "measured {measured} dBTP"
        );
    }

    #[test]
    fn rejects_non_finite_float_wav_samples() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("non-finite.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        writer.write_sample(f32::NAN).unwrap();
        writer.finalize().unwrap();
        let error = analyze_audio_file(&path, AnalysisKind::Diagnostics, None).unwrap_err();
        assert!(error.to_string().contains("non-finite"));
    }
}

#[cfg(test)]
mod plugin_catalog_page_tests {
    use super::*;
    use crate::plugin_catalog::{
        PluginCatalogEntry, PluginCatalogSnapshot, PluginScanPhase, PluginScanStatus,
    };

    fn large_catalog() -> PluginCatalogSnapshot {
        let plugins = (0..320)
            .map(|index| PluginCatalogEntry {
                id: format!("vst3:vendor.plugin.{index}"),
                backend: float_plugin::BackendKind::Vst3,
                support: float_plugin::BackendKind::Vst3.support_level(),
                name: if index % 40 == 0 {
                    format!("Grand Piano {index}")
                } else {
                    format!("Effect {index}")
                },
                role: if index % 40 == 0 {
                    float_plugin::PluginCapability::Instrument
                } else {
                    float_plugin::PluginCapability::Effect
                },
                available: index % 80 != 0,
                availability_reason: None,
                enabled: true,
                bundle_path: Some(PathBuf::from(format!(
                    "/Library/Audio/Plug-Ins/VST3/Vendor {index}.vst3"
                ))),
            })
            .collect();
        PluginCatalogSnapshot {
            plugins,
            status: PluginScanStatus {
                phase: PluginScanPhase::Ready,
                scan_id: 3,
                discovered: 320,
                stage: None,
                worker_running: false,
                pass_index: 1,
                remaining_bundles: None,
                stop_reason: None,
                catalog_revision: 0,
                error: None,
            },
        }
    }

    #[test]
    fn default_page_is_bounded_and_omits_local_bundle_paths() {
        let full_bytes = serde_json::to_vec(&large_catalog()).unwrap().len();
        let page = plugin_catalog_page(large_catalog(), &PluginCatalogArgs::default());
        let text = page.to_string();
        assert_eq!(page["plugins"].as_array().unwrap().len(), 50);
        assert_eq!(page["total"], json!(320));
        assert_eq!(page["total_matching"], json!(320));
        assert_eq!(page["next_offset"], json!(50));
        assert!(!text.contains("bundle_path"));
        assert!(!text.contains("/Library"));
        assert!(
            text.len() * 4 < full_bytes,
            "{} vs {full_bytes}",
            text.len()
        );
    }

    #[test]
    fn page_tells_partners_the_adr_0140_support_level() {
        let mut snapshot = large_catalog();
        // Built-in is stable on every OS; VST3 is experimental on Linux.
        snapshot.plugins[0].backend = float_plugin::BackendKind::BuiltIn;
        snapshot.plugins[0].support = float_plugin::PluginSupportLevel::Stable;
        snapshot.plugins[1].backend = float_plugin::BackendKind::Clap;
        snapshot.plugins[1].support = float_plugin::PluginSupportLevel::Experimental;
        let page = plugin_catalog_page(snapshot, &PluginCatalogArgs::default());
        assert_eq!(page["plugins"][0]["support"], json!("stable"));
        assert_eq!(page["plugins"][1]["support"], json!("experimental"));
    }

    #[test]
    fn filters_and_paging_select_only_the_requested_plugins() {
        let args: PluginCatalogArgs = decode(json!({
            "query": "PIANO",
            "role": "instrument",
            "usable_only": true,
            "limit": 3,
        }))
        .unwrap();
        let page = plugin_catalog_page(large_catalog(), &args);
        let names = page["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .map(|plugin| plugin["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        // Indices 40, 120, 200 and 280 are usable pianos; 0, 80, 160 and 240 are unavailable.
        assert_eq!(
            names,
            ["Grand Piano 40", "Grand Piano 120", "Grand Piano 200"]
        );
        assert_eq!(page["total_matching"], json!(4));
        assert_eq!(page["next_offset"], json!(3));

        let last: PluginCatalogArgs =
            decode(json!({"query": "piano", "usable_only": true, "offset": 3})).unwrap();
        let page = plugin_catalog_page(large_catalog(), &last);
        assert_eq!(page["plugins"][0]["name"], json!("Grand Piano 280"));
        assert_eq!(page["next_offset"], Value::Null);

        let oversized: PluginCatalogArgs = decode(json!({"limit": 100_000})).unwrap();
        let page = plugin_catalog_page(large_catalog(), &oversized);
        assert_eq!(
            page["plugins"].as_array().unwrap().len(),
            MAX_PLUGIN_CATALOG_LIMIT
        );
    }
}

#[cfg(test)]
mod import_completion_tests {
    use super::*;

    #[test]
    fn import_refusal_status_keeps_the_public_error() {
        let jobs = Arc::new(Mutex::new(AgentJobState::default()));
        let sink = ImportWaitSink {
            forward: AdapterEventSink::default(),
            job_id: "refused".into(),
            jobs: jobs.clone(),
        };
        let tool_error = float_tools::graph_activation_refusal(
            &float_engine::EngineServiceError::ClapRestoreUnavailable,
        )
        .unwrap();
        sink.emit_json(
            "float://import-progress",
            json!({
                "job_id": "refused", "stage": "failed", "error": "Legacy message",
                "progress": 1.0, "tool_error": tool_error,
            }),
        );
        let jobs = jobs.lock().unwrap();
        let status = &jobs.imports["refused"];
        assert_eq!(status["status"], "failed");
        assert!(status["error"].is_string());
        assert_eq!(status["tool_error"], json!(tool_error));
    }

    #[test]
    fn cancelled_or_legacy_failed_import_has_no_structured_error() {
        let jobs = Arc::new(Mutex::new(AgentJobState::default()));
        let sink = ImportWaitSink {
            forward: AdapterEventSink::default(),
            job_id: "old".into(),
            jobs: jobs.clone(),
        };
        for (stage, error) in [
            ("failed", Some("private vendor reply")),
            ("cancelled", None),
        ] {
            sink.emit_json(
                "float://import-progress",
                json!({
                    "job_id": "old", "stage": stage, "progress": 1.0, "error": error,
                }),
            );
            let jobs = jobs.lock().unwrap();
            let status = &jobs.imports["old"];
            assert_eq!(status["status"], stage);
            assert_eq!(status["error"].is_string(), error.is_some());
            assert!(status.get("tool_error").is_none());
            assert!(!status.to_string().contains("private vendor reply"));
        }
    }

    #[test]
    fn completed_import_status_keeps_commit_undo_metadata() {
        let jobs = Arc::new(Mutex::new(AgentJobState::default()));
        let sink = ImportWaitSink {
            forward: AdapterEventSink::default(),
            job_id: "import-1".into(),
            jobs: jobs.clone(),
        };
        sink.emit_json(
            "float://import-progress",
            json!({
                "job_id": "import-1",
                "stage": "done",
                "progress": 1.0,
                "completion": {
                    "history_entry_id": 42,
                    "before_revision": 8,
                    "after_revision": 9
                }
            }),
        );
        let jobs = jobs.lock().unwrap();
        assert_eq!(jobs.imports["import-1"]["status"], json!("completed"));
        assert_eq!(
            jobs.imports["import-1"]["completion"]["history_entry_id"],
            json!(42)
        );
        assert_eq!(
            jobs.imports["import-1"]["completion"]["before_revision"],
            json!(8)
        );
        assert_eq!(
            jobs.imports["import-1"]["completion"]["after_revision"],
            json!(9)
        );
    }
}

#[cfg(test)]
mod export_completion_tests {
    use super::*;

    #[derive(Default)]
    struct CapturedEvents(Mutex<Vec<Value>>);

    impl DynEventSink for CapturedEvents {
        fn emit_json_dyn(&self, _name: &str, payload: Value) {
            self.0.lock().unwrap().push(payload);
        }
    }

    #[test]
    fn stale_export_callbacks_cannot_replace_new_request_and_completion_keeps_artifact() {
        let jobs = Arc::new(Mutex::new(AgentJobState {
            export: Some(json!({"request_id":"new","status":"pending"})),
            ..AgentJobState::default()
        }));
        let stale = ExportWaitSink {
            forward: AdapterEventSink::default(),
            jobs: jobs.clone(),
            request_id: "old".into(),
        };
        stale.emit_json(
            "float://export-progress",
            json!({"done":true,"progress":1.0}),
        );
        assert_eq!(
            jobs.lock().unwrap().export.as_ref().unwrap()["status"],
            json!("pending")
        );

        let captured = Arc::new(CapturedEvents::default());
        let current = ExportWaitSink {
            forward: AdapterEventSink(Some(captured.clone())),
            jobs: jobs.clone(),
            request_id: "new".into(),
        };
        current.emit_json("float://export-progress", json!({
            "done":true,"progress":1.0,"artifact":{"job_id":"render-7","render_revision":3,"files":[{"path":"/tmp/final.wav"}]}
        }));
        let jobs = jobs.lock().unwrap();
        assert_eq!(jobs.export.as_ref().unwrap()["status"], json!("completed"));
        assert_eq!(
            jobs.export.as_ref().unwrap()["artifact"]["render_revision"],
            json!(3)
        );
        assert!(captured.0.lock().unwrap()[0].get("artifact").is_none());
    }

    #[test]
    fn synchronous_start_failure_keeps_request_id_for_status_polling() {
        let jobs = Arc::new(Mutex::new(AgentJobState {
            export: Some(json!({"request_id":"request-b","status":"pending"})),
            ..AgentJobState::default()
        }));
        mark_export_start_failed(&jobs, "request-b");
        let status = jobs.lock().unwrap().export.clone().unwrap();
        assert_eq!(status["request_id"], json!("request-b"));
        assert_eq!(status["status"], json!("failed"));
    }
}
