//! v3 §2 Engine Service: CommandBus commit, compile, publish, import, and save.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use float_core::{
    ActionId, ActionSource, Actor, AddMediaAsset, ApplyBatchResult, ApplyContext, ApplyMode, Batch,
    Command, CommandBus, CommandError, CommandImpl, CommandPolicy, CommitResult, Draft,
    HistoryEntry, HistoryMoveResult, InstanceId, LoadPluginPreset, MediaId, PermissionLevel,
    PluginBackendKind, Project, ProjectError, ProjectRevision, Timestamp, TrackId, TrackParam,
};
use float_media::{ImportedMedia, MediaError, MediaImportService};
use thiserror::Error;

use crate::{
    AutomationWrite, BlockEvent, CompiledGraph, EventQueueError, GraphCompileError, GraphCompiler,
    PlaybackMedia, PlaybackRuntime, PluginHealthSnapshot, RtEvent, RtEventSender,
    RtPluginParameter, RtProcessor, RuntimeMetrics, RuntimeShutdownError, TransportControl,
    WorkerPoolConfig,
};

/// One stereo offline render produced by the normal graph compiler and processor.
#[derive(Clone, Debug, PartialEq)]
pub struct OfflineRender {
    /// First rendered project sample.
    pub start_sample: u64,
    /// Project timeline sample rate.
    pub sample_rate: u32,
    /// Interleaved stereo samples.
    pub samples: Vec<f32>,
    /// Effects bypassed while building the render graph.
    pub warnings: Vec<crate::GraphCompileWarning>,
}

/// Parameters for mixed-down or stemmed audio export.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct ExportConfig {
    /// Output file path (usually a directory or template).
    pub output_path: PathBuf,
    /// Target sample rate (e.g. 44100 or 48000).
    pub target_hz: u32,
    /// Output bit depth (16 or 24).
    pub bits_per_sample: u16,
    /// Timeline range kind ("all" or "loop").
    pub range_kind: String,
    /// Whether to export each track as an individual stem.
    pub is_stem: bool,
    /// Additional effect-tail duration after the selected timeline range.
    #[serde(default = "default_export_tail_seconds")]
    pub tail_seconds: f32,
}

fn default_export_tail_seconds() -> f32 {
    2.0
}

/// Progress event emitted to UI subscribers during export.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ExportProgress {
    /// Export progress from 0.0 to 1.0.
    pub progress: f32,
    /// Current track name being rendered (for stem export).
    pub current_track: Option<String>,
    /// Error message, if any.
    pub error: Option<String>,
    /// Whether the export job is finished (success or failure).
    pub done: bool,
    /// Machine-readable compile warnings for effects bypassed in the exported graph.
    pub warnings: Vec<String>,
    /// True when the file was produced with one or more unavailable effects bypassed.
    pub degraded: bool,
}

#[allow(clippy::too_many_arguments)]
fn render_export_graph(
    offline_graph: &Mutex<Option<OfflineGraphCache>>,
    compiler: &GraphCompiler,
    project: &Project,
    media: &PlaybackMedia,
    generation: u64,
    start_sample: u64,
    end_sample: u64,
    config: &ExportConfig,
    output_path: &Path,
    progress_base: f32,
    progress_span: f32,
    current_track: Option<&str>,
    progress_callback: &dyn Fn(ExportProgress),
    cancelled: &AtomicBool,
) -> Result<Vec<String>, EngineServiceError> {
    with_offline_graph(
        offline_graph,
        compiler,
        project,
        media,
        generation,
        |graph| {
            let warnings = graph
                .warnings()
                .iter()
                .map(|warning| format!("{}:{}", warning.code, warning.instance_id.as_uuid()))
                .collect::<Vec<_>>();
            let total_frames = end_sample.saturating_sub(start_sample);
            let total_blocks = total_frames.div_ceil(128).max(1);
            let progress_stride = total_blocks.div_ceil(200).max(1);
            let _frames_as_usize = usize::try_from(total_frames)
                .map_err(|_| GraphCompileError::InvalidTimelineRange)?;
            let mut writer = float_media::StreamingAudioExporter::create(
                output_path,
                2,
                project.meta().sample_rate(),
                config.target_hz,
                config.bits_per_sample,
            )?;
            let mut block = [0.0_f32; 128 * 2];
            graph.reset_for_offline_render()?;
            graph.start_processing();
            let render_result = (|| {
                for block_index in 0..total_blocks {
                    if cancelled.load(Ordering::Acquire) {
                        return Err(EngineServiceError::ExportCancelled);
                    }
                    let block_start = start_sample.saturating_add(block_index * 128);
                    let block_frames = (total_frames - block_index * 128).min(128) as usize;
                    graph.render_offline_block(block_start, &mut block[..block_frames * 2]);
                    let rendered = &block[..block_frames * 2];
                    writer.write_interleaved(rendered)?;
                    if block_index % progress_stride == 0 || block_index + 1 == total_blocks {
                        progress_callback(ExportProgress {
                            progress: progress_base
                                + progress_span * ((block_index + 1) as f32 / total_blocks as f32),
                            current_track: current_track.map(str::to_owned),
                            error: None,
                            done: false,
                            warnings: warnings.clone(),
                            degraded: !warnings.is_empty(),
                        });
                    }
                }
                writer.finalize()?;
                Ok(())
            })();
            graph.stop_processing();
            if let Err(error) = render_result {
                let _ = std::fs::remove_file(output_path);
                return Err(error);
            }
            Ok(warnings)
        },
    )
}

/// Peak bytes plus the source interval actually covered after media-bound clamping.
#[derive(Clone, Debug, PartialEq)]
pub struct PeakQueryResult {
    /// Interleaved little-endian min/max f32 pairs.
    pub data: Vec<u8>,
    /// First covered source frame.
    pub start_frame: u64,
    /// Exclusive covered source frame.
    pub end_frame: u64,
    /// Whether the requested interval was clamped to available media.
    pub clamped: bool,
}

/// Integrated Phase 0 Service error.
#[derive(Debug, Error)]
pub enum EngineServiceError {
    /// Float Core rejected the transaction.
    #[error(transparent)]
    Command(#[from] CommandError),
    /// Project resampling failed.
    #[error(transparent)]
    Project(#[from] ProjectError),
    /// The committed snapshot could not produce a playable graph.
    #[error(transparent)]
    Graph(#[from] GraphCompileError),
    /// Media import failed before Core registration.
    #[error(transparent)]
    Media(#[from] MediaError),
    /// Atomic project save failed.
    #[error(transparent)]
    Save(#[from] float_persist::SaveError),
    /// Runtime shutdown ordering was violated.
    #[error(transparent)]
    RuntimeShutdown(#[from] RuntimeShutdownError),
    /// `apply_batch` requires an execute context; proposals remain Core-owned.
    #[error("EngineService apply_batch requires ApplyMode::Execute")]
    ExecuteContextRequired,
    /// Event validation or queueing failed.
    #[error(transparent)]
    Event(#[from] EventQueueError),
    /// Another export already owns the bounded streaming encoder.
    #[error("an audio export is already active")]
    ExportAlreadyActive,
    /// The caller cancelled the active export between render blocks.
    #[error("audio export cancelled")]
    ExportCancelled,
    /// A sandboxed processor did not recover before offline rendering could start.
    #[error("offline plug-in {0:?} did not become ready before the timeout")]
    OfflinePluginNotReady(InstanceId),
}

/// v3 §6.2 immutable state returned to read-only Tool API queries.
#[derive(Clone, Debug, PartialEq)]
pub struct EngineSnapshot {
    graph_generation: u64,
    project: Project,
    revision: ProjectRevision,
    history: Vec<HistoryEntry>,
    history_cursor: usize,
    plugin_health: Vec<PluginHealthSnapshot>,
    plugin_parameters:
        std::collections::HashMap<InstanceId, Vec<float_plugin_sandbox::SandboxParameterInfo>>,
}

/// Result of checking one plug-in instance against the committed project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PluginInstanceRevision {
    /// Runtime graph generation, including retries with no project edit.
    pub graph_generation: u64,
    /// Revision paired with the existence result.
    pub revision: ProjectRevision,
    /// Whether the instance remains in a committed effect chain.
    pub exists: bool,
}

/// Atomic Service-thread read of the committed project and the currently published
/// live graph's negotiated plug-in bus descriptors.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginBusLayoutSnapshot {
    tracks: Vec<PluginBusTrackProjection>,
    revision: ProjectRevision,
    descriptors: std::collections::HashMap<InstanceId, crate::PluginBusDescriptor>,
}

/// Small Service-side projection of one project track for bus metadata joins.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginBusTrackProjection {
    /// Stable track identifier.
    pub track_id: TrackId,
    /// Ordered plug-in instances in this track's chain.
    pub effects: Vec<PluginBusEffectProjection>,
}

/// Small Service-side projection of one persisted plug-in chain slot.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginBusEffectProjection {
    /// Stable plug-in instance identifier.
    pub instance_id: InstanceId,
    /// Backend and provider identifier used for a friendly UI label.
    pub plugin_id: float_core::PluginId,
}

impl PluginBusLayoutSnapshot {
    /// Returns the projected track chains that own the plug-in instances.
    pub fn tracks(&self) -> &[PluginBusTrackProjection] {
        &self.tracks
    }

    /// Returns the revision paired with the project and live descriptors.
    pub const fn revision(&self) -> ProjectRevision {
        self.revision
    }

    /// Returns descriptors captured from the live published graph.
    pub const fn descriptors(
        &self,
    ) -> &std::collections::HashMap<InstanceId, crate::PluginBusDescriptor> {
        &self.descriptors
    }

    /// Builds a layout snapshot from small project and live-graph projections.
    pub fn from_parts(
        tracks: Vec<PluginBusTrackProjection>,
        revision: ProjectRevision,
        descriptors: std::collections::HashMap<InstanceId, crate::PluginBusDescriptor>,
    ) -> Self {
        Self {
            tracks,
            revision,
            descriptors,
        }
    }
}

impl EngineSnapshot {
    /// Generation of the live graph paired with this snapshot.
    pub const fn graph_generation(&self) -> u64 {
        self.graph_generation
    }

    /// Returns the current immutable project snapshot.
    pub const fn project(&self) -> &Project {
        &self.project
    }

    /// Returns the current committed project revision.
    pub const fn revision(&self) -> ProjectRevision {
        self.revision
    }

    /// Returns committed history entries in oldest-first order.
    pub fn history(&self) -> &[HistoryEntry] {
        &self.history[..self.history_cursor]
    }

    /// Returns whether one applied history entry can be undone.
    pub const fn can_undo(&self) -> bool {
        self.history_cursor > 0
    }

    /// Returns whether one retained history entry can be redone.
    pub fn can_redo(&self) -> bool {
        self.history_cursor < self.history.len()
    }

    /// Returns current runtime plug-in health keyed by effect instance.
    pub fn plugin_health(&self) -> &[PluginHealthSnapshot] {
        &self.plugin_health
    }

    /// Returns dynamic plugin parameters keyed by instance.
    pub const fn plugin_parameters(
        &self,
    ) -> &std::collections::HashMap<InstanceId, Vec<float_plugin_sandbox::SandboxParameterInfo>>
    {
        &self.plugin_parameters
    }
}

/// v3 §2 control/Service-side owner of project state and graph publication.
///
/// The type is intended to live on the Audio Service thread. The CPAL callback owns
/// only the detached `RtProcessor`.
pub struct EngineService {
    bus: CommandBus,
    compiler: GraphCompiler,
    media: PlaybackMedia,
    peaks: std::collections::HashMap<MediaId, float_media::PeakPyramid>,
    runtime: PlaybackRuntime,
    next_generation: u64,
    history_log_dir: Option<PathBuf>,
    history_writer: Option<float_persist::HistoryLogWriter>,
    revision_subscribers: Vec<mpsc::Sender<ProjectRevision>>,
    callback_timing: crate::CallbackTimingSummary,
    export_active: Arc<AtomicBool>,
    export_cancel: Arc<AtomicBool>,
    offline_graph: Arc<Mutex<Option<OfflineGraphCache>>>,
}

struct OfflineGraphCache {
    project: Project,
    media_signature: Vec<(MediaId, usize, usize, u32, u16)>,
    max_block_frames: usize,
    graph: CompiledGraph,
}

fn playback_media_signature(media: &PlaybackMedia) -> Vec<(MediaId, usize, usize, u32, u16)> {
    let mut signature = media
        .iter()
        .map(|(id, buffer)| {
            (
                *id,
                buffer.samples().as_ptr() as usize,
                buffer.samples().len(),
                buffer.sample_rate(),
                buffer.channels(),
            )
        })
        .collect::<Vec<_>>();
    signature.sort_by_key(|entry| entry.0.as_uuid());
    signature
}

fn with_offline_graph<T>(
    cache: &Mutex<Option<OfflineGraphCache>>,
    compiler: &GraphCompiler,
    project: &Project,
    media: &PlaybackMedia,
    generation: u64,
    render: impl FnOnce(&CompiledGraph) -> Result<T, EngineServiceError>,
) -> Result<T, EngineServiceError> {
    let mut cache = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let media_signature = playback_media_signature(media);
    let matches = cache.as_ref().is_some_and(|entry| {
        entry.project == *project
            && entry.media_signature == media_signature
            && entry.max_block_frames == compiler.max_block_frames()
    });
    if !matches {
        let graph = compiler.compile(project, media, generation)?;
        *cache = Some(OfflineGraphCache {
            project: project.clone(),
            media_signature,
            max_block_frames: compiler.max_block_frames(),
            graph,
        });
    }
    let entry = cache.as_mut().expect("offline graph was populated");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let health = entry.graph.plugin_health();
        let Some(pending) = health
            .iter()
            .find(|health| health.health == float_plugin_sandbox::PluginHealth::BypassedUnhealthy)
        else {
            break;
        };
        if Instant::now() >= deadline {
            return Err(EngineServiceError::OfflinePluginNotReady(
                pending.instance_id,
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }
    // Rebuild per-render staging FIFOs while adopting the cached processors.
    // This resets graph-local latency and MIDI queues without respawning healthy
    // native children or retaining prior render output.
    let pool = entry.graph.builtin_processor_pool(project);
    let next_graph = compiler.compile_reusing(project, media, generation, &pool)?;
    entry.graph = next_graph;
    render(&entry.graph)
}

/// Opens the project's background history-log writer, degrading to `None` on failure.
///
/// A missing writer only costs audit lines; `project.json` stays the state of record,
/// so an unwritable log must never prevent the engine from starting.
fn open_history_writer(project_dir: &Path) -> Option<float_persist::HistoryLogWriter> {
    match float_persist::HistoryLogWriter::open(project_dir) {
        Ok(writer) => Some(writer),
        Err(error) => {
            eprintln!("float-engine: history.jsonl writer unavailable: {error}");
            None
        }
    }
}

impl EngineService {
    /// Compiles an initial snapshot and constructs its Service/RT runtime.
    pub fn new(
        bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
    ) -> Result<Self, EngineServiceError> {
        let compiler = GraphCompiler::new();
        let initial = compiler.compile(bus.project(), &media, 0)?;
        let peaks = media
            .iter()
            .map(|(media_id, buffer)| (*media_id, float_media::PeakPyramid::build(buffer)))
            .collect();
        Ok(Self {
            bus,
            compiler,
            media,
            peaks,
            runtime: PlaybackRuntime::new(initial, event_capacity),
            next_generation: 1,
            history_log_dir: None,
            history_writer: None,
            revision_subscribers: Vec::new(),
            callback_timing: crate::CallbackTimingSummary::default(),
            export_active: Arc::new(AtomicBool::new(false)),
            export_cancel: Arc::new(AtomicBool::new(false)),
            offline_graph: Arc::new(Mutex::new(None)),
        })
    }

    /// Constructs the runtime with project-local plug-in state resolution enabled.
    pub fn new_with_project_dir(
        bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
        project_dir: impl Into<PathBuf>,
    ) -> Result<Self, EngineServiceError> {
        Self::new_with_plugin_exclusions(bus, media, event_capacity, project_dir, Vec::new())
    }

    /// Constructs a project runtime without loading app-disabled plugin identifiers.
    pub fn new_with_plugin_exclusions(
        bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
        project_dir: impl Into<PathBuf>,
        disabled_plugins: Vec<String>,
    ) -> Result<Self, EngineServiceError> {
        let project_dir = project_dir.into();
        let compiler = GraphCompiler::with_project_dir(project_dir.clone())
            .with_disabled_plugins(disabled_plugins);
        let initial = compiler.compile(bus.project(), &media, 0)?;
        let peaks = media
            .iter()
            .map(|(media_id, buffer)| (*media_id, float_media::PeakPyramid::build(buffer)))
            .collect();
        Ok(Self {
            bus,
            compiler,
            media,
            peaks,
            runtime: PlaybackRuntime::new(initial, event_capacity),
            next_generation: 1,
            history_writer: open_history_writer(&project_dir),
            history_log_dir: Some(project_dir),
            revision_subscribers: Vec::new(),
            callback_timing: crate::CallbackTimingSummary::default(),
            export_active: Arc::new(AtomicBool::new(false)),
            export_cancel: Arc::new(AtomicBool::new(false)),
            offline_graph: Arc::new(Mutex::new(None)),
        })
    }

    /// v3 §8.1 Phase 1: appends every committed transaction to `history.jsonl`.
    ///
    /// The log is an audit aid, never a required recovery path; append failures are
    /// therefore reported on stderr but do not fail the commit.
    pub fn enable_history_log(&mut self, project_dir: impl Into<PathBuf>) {
        let project_dir = project_dir.into();
        self.history_writer = open_history_writer(&project_dir);
        self.history_log_dir = Some(project_dir);
    }

    /// Blocks until every queued history line reached stable storage.
    ///
    /// Appends are otherwise synced in the background, so call this wherever the
    /// caller already expects to pay for durability: an explicit save or shutdown.
    pub fn flush_history_log(&self) {
        if let Some(writer) = &self.history_writer {
            writer.flush();
        }
    }

    fn log_committed_entry(&self, revision: ProjectRevision) {
        if self.history_log_dir.is_none() {
            return;
        }
        let Some(entry) = self.bus.history().last() else {
            return;
        };
        let actor = match entry.actor() {
            Actor::User => float_persist::HistoryActorLog::User,
            Actor::AI { session_id } => float_persist::HistoryActorLog::Ai {
                session_id: session_id.clone(),
            },
        };
        let record = float_persist::HistoryLogRecord {
            entry_id: entry.id().get(),
            revision: revision.get(),
            actor,
            label: entry.label().to_owned(),
            command_kinds: entry
                .forward_commands()
                .iter()
                .map(|command| kind_to_snake_case(command.kind()))
                .collect(),
            timestamp: entry.timestamp().get(),
        };
        // Queued rather than written here: an `fsync` per committed command used to
        // block this thread for milliseconds, stalling every UI query behind it.
        if let Some(writer) = &self.history_writer {
            writer.append(&record);
        } else if let Some(project_dir) = &self.history_log_dir
            && let Err(error) = float_persist::append_history_record(project_dir, &record)
        {
            eprintln!("float-engine: history.jsonl append failed: {error}");
        }
    }

    fn notify_revision(&mut self) {
        let revision = self.bus.revision();
        self.revision_subscribers
            .retain(|subscriber| subscriber.send(revision).is_ok());
    }

    /// Returns the current immutable project snapshot.
    pub fn project(&self) -> &float_core::Project {
        self.bus.project()
    }

    /// Returns the current committed revision.
    pub const fn revision(&self) -> ProjectRevision {
        self.bus.revision()
    }

    /// Checks one plug-in instance and its project revision without building a full snapshot.
    pub fn plugin_instance_revision(&self, instance: InstanceId) -> PluginInstanceRevision {
        PluginInstanceRevision {
            graph_generation: self.runtime.graph_generation(),
            revision: self.bus.revision(),
            exists: self
                .bus
                .project()
                .tracks()
                .iter()
                .any(|track| track.chain().iter().any(|effect| effect.id() == instance)),
        }
    }

    /// Copies the structurally shared project and retained history for Tool API reads.
    pub fn snapshot(&self) -> EngineSnapshot {
        EngineSnapshot {
            graph_generation: self.runtime.graph_generation(),
            project: self.bus.project().clone(),
            revision: self.bus.revision(),
            history: self.bus.history().to_vec(),
            history_cursor: self.bus.history_cursor(),
            plugin_health: self.runtime.plugin_health(),
            plugin_parameters: self.runtime.plugin_parameters(),
        }
    }

    /// Captures the project chain and live graph bus metadata on the Service thread.
    pub fn plugin_bus_layout_snapshot(&self) -> PluginBusLayoutSnapshot {
        let tracks = self
            .bus
            .project()
            .tracks()
            .iter()
            .map(|track| PluginBusTrackProjection {
                track_id: track.id(),
                effects: track
                    .chain()
                    .iter()
                    .map(|effect| PluginBusEffectProjection {
                        instance_id: effect.id(),
                        plugin_id: effect.plugin_id().clone(),
                    })
                    .collect(),
            })
            .collect();
        PluginBusLayoutSnapshot {
            tracks,
            revision: self.bus.revision(),
            descriptors: self.runtime.plugin_bus_descriptors(),
        }
    }

    /// Phase 3.5: directly records a preference event to an intent's log.
    pub fn record_preference(
        &mut self,
        intent_id: float_core::CreativeIntentId,
        action: float_core::PreferenceAction,
        timestamp_ms: i64,
    ) {
        if self.bus.record_preference(intent_id, action, timestamp_ms) {
            let revision = self.bus.revision();
            for subscriber in &self.revision_subscribers {
                let _ = subscriber.send(revision);
            }
        }
    }

    /// Kills one sandbox child process for crash-containment regression tests.
    #[doc(hidden)]
    pub fn kill_sandbox_child_for_test(&self, instance_id: float_core::InstanceId) -> bool {
        self.runtime.kill_sandbox_child_for_test(instance_id)
    }

    /// Returns runtime-only transport control.
    pub fn transport(&self) -> TransportControl {
        self.runtime.transport()
    }

    /// Returns the master output tap handle for capture-based verification.
    pub fn output_tap(&self) -> crate::OutputTap {
        self.runtime.output_tap()
    }

    /// Returns the Service-side preallocated event producer.
    pub fn event_sender(&mut self) -> &mut RtEventSender {
        self.runtime.event_sender()
    }

    /// Detaches the one RT processor that an output backend callback owns.
    pub fn take_rt_processor(&mut self) -> Option<RtProcessor> {
        self.runtime.take_rt_processor()
    }

    /// Detaches the one RT processor with an opt-in deadline-aware worker pool.
    pub fn take_rt_processor_with_worker_pool(
        &mut self,
        config: WorkerPoolConfig,
    ) -> Option<RtProcessor> {
        self.runtime.take_rt_processor_with_worker_pool(config)
    }

    /// Returns Service-side master loudness and true-peak analysis.
    pub fn master_meter(&self) -> crate::MasterMeterSnapshot {
        self.runtime.master_meter()
    }

    /// Returns the latest Service-side master spectrum.
    pub fn master_spectrum(&self) -> crate::MasterSpectrumSnapshot {
        self.runtime.master_spectrum()
    }

    /// Drains accumulated built-in dynamics gain reduction.
    pub fn take_gain_reduction_meters(&self) -> Vec<crate::GainReductionSnapshot> {
        self.runtime.take_gain_reduction_meters()
    }

    /// Reads one built-in instance's editor meters; `None` when it has no live tap.
    pub fn instance_meters(&self, instance: InstanceId) -> Option<crate::InstanceMeterSnapshot> {
        self.runtime.instance_meters(instance)
    }

    /// Auditions a built-in effect parameter without CommandBus, revision or history.
    ///
    /// The value must lie inside the parameter's catalog range. Latency-changing and
    /// automated parameters are refused. Callers finish every gesture by committing
    /// through CommandBus or by previewing the committed value again.
    pub fn preview_effect_parameter(
        &self,
        instance: InstanceId,
        parameter: &str,
        value: f64,
    ) -> bool {
        let Some(effect) = self
            .bus
            .project()
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .find(|effect| effect.id() == instance)
        else {
            return false;
        };
        if effect.plugin_id().backend != PluginBackendKind::BuiltIn || !value.is_finite() {
            return false;
        }
        let in_range = float_core::builtin_effect_parameters(&effect.plugin_id().id)
            .and_then(|catalog| catalog.iter().find(|metadata| metadata.id == parameter))
            .is_some_and(|metadata| (metadata.min..=metadata.max).contains(&value));
        in_range
            && self
                .runtime
                .preview_effect_parameter(instance, parameter, value)
    }

    /// Plays one note on a built-in or sandboxed instrument for audition, off the timeline.
    ///
    /// A velocity of zero releases the note. Nothing is written to the project,
    /// so auditioning a pad costs no revision, history entry or publish.
    pub fn trigger_instrument_note(&self, instance: InstanceId, note: u8, velocity: u8) -> bool {
        if note > 127 || velocity > 127 {
            return false;
        }
        let Some(effect) = self
            .bus
            .project()
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .find(|effect| effect.id() == instance)
        else {
            return false;
        };
        self.runtime
            .trigger_instrument_note(effect.id(), note, velocity)
    }

    /// Prevalidates a transaction against a playable draft, then commits and publishes it.
    pub fn apply_batch(
        &mut self,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceError> {
        self.apply_batch_inner(batch, context, false)
    }

    fn apply_captured_live_plugin_states(
        &mut self,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceError> {
        debug_assert!(
            batch
                .commands
                .iter()
                .all(|command| matches!(command, Command::LoadPluginPreset(_)))
        );
        self.apply_batch_inner(batch, context, true)
    }

    fn apply_batch_inner(
        &mut self,
        batch: Batch,
        context: ApplyContext,
        processors_already_match: bool,
    ) -> Result<CommitResult, EngineServiceError> {
        if context.mode() != ApplyMode::Execute {
            return Err(EngineServiceError::ExecuteContextRequired);
        }
        let proposal_context = ApplyContext::propose(
            context.actor().clone(),
            context.timestamp(),
            context.policy().clone(),
        )
        .with_confirmation(context.confirmed());
        let parameter_only = batch.commands.iter().all(|command| {
            !command.kind().is_structural()
                && matches!(
                    command,
                    Command::SetTrackParam(_)
                        | Command::SetClipGain(_)
                        | Command::SetEffectParam(_)
                        | Command::SetEffectEnabled(_)
                        | Command::RenameTrack(_)
                        | Command::SetCreativeIntent(_)
                        | Command::SetCreativeIntentVector(_)
                )
        });
        let effect_updates = batch
            .commands
            .iter()
            .map(|command| match command {
                Command::SetEffectParam(update) => {
                    Some((update.instance, update.param_id.clone(), update.value))
                }
                _ => None,
            })
            .collect::<Option<Vec<_>>>();
        let effect_enabled_updates = batch
            .commands
            .iter()
            .map(|command| match command {
                Command::SetEffectEnabled(update) => Some((update.instance, update.enabled)),
                _ => None,
            })
            .collect::<Option<Vec<_>>>();
        let ApplyBatchResult::Proposed(draft) = self.bus.apply_batch(batch, proposal_context)?
        else {
            unreachable!("propose context must return a draft");
        };
        let graph = if parameter_only || processors_already_match {
            None
        } else {
            Some(self.compiler.compile_reusing(
                draft.project(),
                &self.media,
                self.next_generation,
                &self.runtime.builtin_processor_pool(self.bus.project()),
            )?)
        };
        let result = self.bus.commit_draft(draft, context)?;
        if let Some(graph) = graph {
            self.runtime.publish(graph);
            self.next_generation = self.next_generation.saturating_add(1);
        } else if processors_already_match {
            // Captured plugin blobs describe the processors already running. The
            // commit updates their persisted references, so recompiling here would
            // needlessly restart large sample libraries during save/autosave.
        } else if effect_updates
            .as_ref()
            .is_some_and(|updates| self.apply_effect_updates(updates))
        {
            // The exact live plug-in targets were updated without replaying the whole chain.
        } else if effect_enabled_updates
            .as_ref()
            .is_some_and(|updates| self.runtime.set_effect_enabled(updates))
        {
            // Bypass is RT state, so toggling it keeps the processors and their tails.
        } else if !self.runtime.update_parameters(self.bus.project()) {
            // Past the commit, so the committed project is both what the live
            // processors must reach and what they are allowed to be written to.
            let graph = self.compiler.compile_reusing(
                self.bus.project(),
                &self.media,
                self.next_generation,
                &self.runtime.builtin_processor_pool(self.bus.project()),
            )?;
            self.runtime.publish(graph);
            self.next_generation = self.next_generation.saturating_add(1);
        }
        self.log_committed_entry(result.revision());
        self.notify_revision();
        Ok(result)
    }

    fn apply_effect_updates(&mut self, updates: &[(InstanceId, String, f64)]) -> bool {
        let mut external = Vec::with_capacity(updates.len());
        for (instance, parameter, value) in updates {
            let builtin = self.bus.project().tracks().iter().find_map(|track| {
                track
                    .chain()
                    .iter()
                    .find(|effect| effect.id() == *instance)
                    .map(|effect| effect.plugin_id().backend == PluginBackendKind::BuiltIn)
            });
            match builtin {
                Some(true) => {
                    let Some(parameter) = RtPluginParameter::from_builtin_id(parameter) else {
                        return false;
                    };
                    if self
                        .runtime
                        .event_sender()
                        .send(
                            1,
                            BlockEvent {
                                sample_offset: 0,
                                event: RtEvent::SetPluginParam {
                                    instance: *instance,
                                    parameter,
                                    value: *value,
                                    write: AutomationWrite::Commit,
                                },
                            },
                        )
                        .is_err()
                    {
                        return false;
                    }
                }
                Some(false) => external.push((*instance, parameter.clone(), *value)),
                None => return false,
            }
        }
        self.runtime.update_effect_parameters(&external)
    }

    /// Writes a live compiled-graph target without CommandBus or project-state mutation.
    pub fn preview_track_param(&self, track: TrackId, value: &TrackParam) -> bool {
        self.runtime.preview_track_param(track, value)
    }

    /// Validates and compiles a proposal without committing project state.
    pub fn propose_batch(
        &mut self,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<Draft, EngineServiceError> {
        if context.mode() != ApplyMode::Propose {
            return Err(EngineServiceError::ExecuteContextRequired);
        }
        let ApplyBatchResult::Proposed(draft) = self.bus.apply_batch(batch, context)? else {
            unreachable!("propose context must return a draft");
        };
        let pool = self
            .runtime
            .builtin_processor_pool(self.bus.project())
            .without_builtins();
        self.compiler
            .compile_reusing(draft.project(), &self.media, self.next_generation, &pool)?;
        Ok(draft)
    }

    /// Recompiles and republishes the current project without changing committed state.
    ///
    /// With no instance selected, retries only unavailable or unhealthy processors.
    /// Healthy sandbox processors are adopted into the replacement graph.
    pub fn reinstantiate_plugins(&mut self) -> Result<ProjectRevision, EngineServiceError> {
        self.reinstantiate_plugin(None)
    }

    /// Recreates one selected plug-in, or only unhealthy plug-ins when `instance` is `None`.
    pub fn reinstantiate_plugin(
        &mut self,
        instance: Option<InstanceId>,
    ) -> Result<ProjectRevision, EngineServiceError> {
        let retry_instances = if let Some(instance) = instance {
            vec![instance]
        } else {
            self.runtime
                .plugin_health()
                .into_iter()
                .filter(|health| health.health != float_plugin_sandbox::PluginHealth::Available)
                .map(|health| health.instance_id)
                .collect()
        };
        let pool = self
            .runtime
            .builtin_processor_pool(self.bus.project())
            .without_foreign_instances(retry_instances);
        let graph = self.compiler.compile_reusing(
            self.bus.project(),
            &self.media,
            self.next_generation,
            &pool,
        )?;
        self.runtime.publish(graph);
        self.next_generation = self.next_generation.saturating_add(1);
        *self
            .offline_graph
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        Ok(self.bus.revision())
    }

    /// Resamples the project and updates the compiler/runtime to a new sample rate.
    pub fn update_sample_rate(
        &mut self,
        sample_rate: u32,
    ) -> Result<ProjectRevision, EngineServiceError> {
        let draft_project = self.bus.project().resample(sample_rate)?;
        let mut draft_media = PlaybackMedia::with_capacity(self.media.len());
        for (media_id, buffer) in &self.media {
            let samples = if buffer.sample_rate() == sample_rate {
                buffer.samples().to_vec()
            } else {
                float_media::resample_interleaved(
                    buffer.samples(),
                    buffer.channels(),
                    buffer.sample_rate(),
                    sample_rate,
                )?
            };
            let buffer = float_media::MediaBuffer::new(
                std::sync::Arc::<[f32]>::from(samples),
                buffer.channels(),
                sample_rate,
            )?;
            if let Some(project_dir) = &self.history_log_dir
                && let Some(asset) = draft_project.media_asset(*media_id)
            {
                float_media::write_f32_wave(
                    &project_dir.join(asset.proxy_ref()),
                    buffer.samples(),
                    buffer.channels(),
                    sample_rate,
                )?;
            }
            draft_media.insert(*media_id, buffer);
        }
        let graph = self
            .compiler
            .compile(&draft_project, &draft_media, self.next_generation)?;
        self.bus.resample(sample_rate)?;
        self.media = draft_media;
        self.peaks = self
            .media
            .iter()
            .map(|(media_id, buffer)| (*media_id, float_media::PeakPyramid::build(buffer)))
            .collect();
        self.runtime.publish(graph);
        self.next_generation = self.next_generation.saturating_add(1);
        let revision = self.bus.revision();
        for subscriber in &self.revision_subscribers {
            let _ = subscriber.send(revision);
        }
        Ok(revision)
    }

    /// Renders a project snapshot through the same compiler and graph execution code as RT.
    pub fn render_project(
        &self,
        project: &Project,
        start_sample: u64,
        end_sample: u64,
    ) -> Result<OfflineRender, EngineServiceError> {
        let frames = end_sample.saturating_sub(start_sample);
        let frame_count =
            usize::try_from(frames).map_err(|_| GraphCompileError::InvalidTimelineRange)?;
        let mut samples = vec![0.0; frame_count.saturating_mul(2)];
        with_offline_graph(
            &self.offline_graph,
            &self.compiler,
            project,
            &self.media,
            self.next_generation,
            |graph| {
                let warnings = graph.warnings().to_vec();
                graph.reset_for_offline_render()?;
                graph.start_processing();
                for (block_index, block) in samples.chunks_mut(128 * 2).enumerate() {
                    let block_start = start_sample.saturating_add((block_index * 128) as u64);
                    graph.render_offline_block(block_start, block);
                }
                graph.stop_processing();
                Ok(OfflineRender {
                    start_sample,
                    sample_rate: project.meta().sample_rate(),
                    samples,
                    warnings,
                })
            },
        )
    }

    /// Renders the current committed state.
    pub fn render_current(
        &self,
        start_sample: u64,
        end_sample: u64,
    ) -> Result<OfflineRender, EngineServiceError> {
        self.render_project(self.bus.project(), start_sample, end_sample)
    }
    /// Runs mixed-down or stemmed audio export as an asynchronous background thread job.
    pub fn export_audio(
        &mut self,
        config: ExportConfig,
        progress_callback: Box<dyn Fn(ExportProgress) + Send + 'static>,
    ) -> Result<(), EngineServiceError> {
        self.runtime.transport().stop();

        let project = self.bus.project().clone();
        let media = self.media.clone();
        let compiler = self.compiler.clone();
        let next_generation = self.next_generation;
        let export_active = Arc::clone(&self.export_active);
        let export_cancel = Arc::clone(&self.export_cancel);
        let offline_graph = Arc::clone(&self.offline_graph);

        let start_sample;
        let mut end_sample;

        if config.range_kind == "loop" {
            start_sample = self.runtime.transport().loop_start();
            end_sample = self.runtime.transport().loop_end();
            if end_sample <= start_sample {
                return Err(GraphCompileError::InvalidTimelineRange.into());
            }
        } else {
            let mut max_end_sample = 0;
            for track in project.tracks() {
                for clip in track.clips() {
                    let start = clip
                        .placement
                        .resolve_to_sample(project.meta().tempo_map())
                        .get();
                    let len = crate::graph::resolve_extent_samples(
                        clip.placement,
                        clip.extent,
                        project.meta().tempo_map(),
                    )? as i64;
                    let end = start.saturating_add(len);
                    if end > max_end_sample {
                        max_end_sample = end;
                    }
                }
            }
            start_sample = 0;
            end_sample = if max_end_sample > 0 {
                max_end_sample as u64
            } else {
                480_000
            };
        }
        let tail_frames = (f64::from(config.tail_seconds.clamp(0.0, 120.0))
            * f64::from(project.meta().sample_rate()))
        .round() as u64;
        end_sample = end_sample.saturating_add(tail_frames);

        let history_log_dir = self.history_log_dir.clone();
        let revision = self.bus.revision();
        let entry_id = self
            .bus
            .history()
            .last()
            .map(|e| e.id().get() + 1)
            .unwrap_or(0);

        self.export_active
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| EngineServiceError::ExportAlreadyActive)?;
        self.export_cancel.store(false, Ordering::Release);

        thread::spawn(move || {
            let result = (|| -> Result<(), EngineServiceError> {
                let mut export_warnings = Vec::new();
                if config.is_stem {
                    let tracks_to_export = project
                        .tracks()
                        .iter()
                        .filter(|t| {
                            matches!(
                                t.kind(),
                                float_core::TrackKind::Audio
                                    | float_core::TrackKind::Midi
                                    | float_core::TrackKind::Bus
                            )
                        })
                        .collect::<Vec<_>>();

                    let total_tracks = tracks_to_export.len();
                    for (track_idx, track) in tracks_to_export.iter().enumerate() {
                        let track_name = track.name();
                        let track_id = track.id();

                        let mut solo_project = project.clone();
                        for t in solo_project.tracks_mut() {
                            t.set_solo(t.id() == track_id);
                        }

                        let sanitized_track = track_name
                            .chars()
                            .map(|c| {
                                if c.is_alphanumeric() || c == '_' || c == '-' {
                                    c
                                } else {
                                    '_'
                                }
                            })
                            .collect::<String>();

                        let project_name = config
                            .output_path
                            .parent()
                            .and_then(|p| p.file_name())
                            .and_then(|n| n.to_str())
                            .unwrap_or("project");

                        let filename =
                            format!("{}_{}_{}.wav", project_name, sanitized_track, track_idx);
                        let track_output_path = config.output_path.with_file_name(filename);

                        export_warnings.extend(render_export_graph(
                            &offline_graph,
                            &compiler,
                            &solo_project,
                            &media,
                            next_generation,
                            start_sample,
                            end_sample,
                            &config,
                            &track_output_path,
                            track_idx as f32 / total_tracks as f32,
                            1.0 / total_tracks as f32,
                            Some(track_name),
                            &*progress_callback,
                            &export_cancel,
                        )?);
                    }
                } else {
                    export_warnings.extend(render_export_graph(
                        &offline_graph,
                        &compiler,
                        &project,
                        &media,
                        next_generation,
                        start_sample,
                        end_sample,
                        &config,
                        &config.output_path,
                        0.0,
                        1.0,
                        None,
                        &*progress_callback,
                        &export_cancel,
                    )?);
                }

                if let Some(project_dir) = &history_log_dir {
                    let record = float_persist::HistoryLogRecord {
                        entry_id,
                        revision: revision.get(),
                        actor: float_persist::HistoryActorLog::User,
                        label: if config.is_stem {
                            "Stem Export".to_owned()
                        } else {
                            "Audio Export".to_owned()
                        },
                        command_kinds: vec!["audio_export".to_owned()],
                        timestamp: float_core::Timestamp::new(
                            SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .unwrap()
                                .as_millis() as i64,
                        )
                        .get(),
                    };
                    if let Err(error) = float_persist::append_history_record(project_dir, &record) {
                        eprintln!(
                            "float-engine: history.jsonl append failed for export event: {error}"
                        );
                    }
                }

                export_warnings.sort();
                export_warnings.dedup();
                progress_callback(ExportProgress {
                    progress: 1.0,
                    current_track: None,
                    error: None,
                    done: true,
                    degraded: !export_warnings.is_empty(),
                    warnings: export_warnings,
                });
                Ok(())
            })();

            match result {
                Ok(_) => {}
                Err(error) => {
                    progress_callback(ExportProgress {
                        progress: 1.0,
                        current_track: None,
                        error: Some(error.to_string()),
                        done: true,
                        warnings: Vec::new(),
                        degraded: false,
                    });
                }
            }
            export_active.store(false, Ordering::Release);
        });

        Ok(())
    }

    /// Requests cancellation of the single active streaming export.
    pub fn cancel_export(&self) -> bool {
        if !self.export_active.load(Ordering::Acquire) {
            return false;
        }
        self.export_cancel.store(true, Ordering::Release);
        true
    }

    /// Dry-runs a batch and renders its immutable draft without committing it.
    pub fn render_draft(
        &mut self,
        batch: Batch,
        context: ApplyContext,
        start_sample: u64,
        end_sample: u64,
    ) -> Result<(Draft, OfflineRender), EngineServiceError> {
        let draft = self.propose_batch(batch, context)?;
        let render = self.render_project(draft.project(), start_sample, end_sample)?;
        Ok((draft, render))
    }

    /// Applies a batch only while the Service-owned revision matches a draft base.
    pub fn apply_batch_at_revision(
        &mut self,
        batch: Batch,
        expected_revision: ProjectRevision,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceError> {
        if self.bus.revision() != expected_revision {
            return Err(CommandError::StaleDraft {
                base: expected_revision.get(),
                current: self.bus.revision().get(),
            }
            .into());
        }
        self.apply_batch(batch, context)
    }

    /// Imports a WAV, registers its `MediaAsset` through CommandBus, and retains its proxy.
    pub fn import_wav(
        &mut self,
        importer: &MediaImportService,
        source: impl AsRef<Path>,
        media_id: MediaId,
        context: ApplyContext,
    ) -> Result<ImportedMedia, EngineServiceError> {
        let imported = importer.import_wav(source, media_id)?;
        let pyramid = if let Some(peaks) = imported.peaks() {
            peaks.clone()
        } else {
            float_media::PeakPyramid::build_with_base(imported.buffer(), 65536)
        };
        self.media.insert(media_id, imported.buffer().clone());
        self.peaks.insert(media_id, pyramid);
        let result = self.apply_batch(
            Batch::new(
                "Import WAV",
                vec![Command::AddMediaAsset(AddMediaAsset {
                    asset: imported.asset().clone(),
                })],
            ),
            context,
        );
        if let Err(error) = result {
            self.media.remove(&media_id);
            self.peaks.remove(&media_id);
            return Err(error);
        }
        Ok(imported)
    }

    /// Registers imported playback media and commits its caller-built project batch atomically.
    pub fn apply_imported_media(
        &mut self,
        imported: ImportedMedia,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceError> {
        let media_id = imported.asset().id();
        let pyramid = if let Some(peaks) = imported.peaks() {
            peaks.clone()
        } else {
            float_media::PeakPyramid::build_with_base(imported.buffer(), 65536)
        };
        self.media.insert(media_id, imported.buffer().clone());
        self.peaks.insert(media_id, pyramid);
        match self.apply_batch(batch, context) {
            Ok(result) => Ok(result),
            Err(error) => {
                self.media.remove(&media_id);
                self.peaks.remove(&media_id);
                Err(error)
            }
        }
    }

    /// Registers several imported media and commits one caller-built batch atomically.
    ///
    /// Loading a whole kit is one edit to the user, so it has to be one commit:
    /// importing each file separately would leave a half-loaded kit behind an
    /// undo. If the batch is rejected, every buffer registered here is dropped.
    pub fn apply_imported_media_many(
        &mut self,
        imported: Vec<ImportedMedia>,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceError> {
        let media_ids: Vec<MediaId> = imported.iter().map(|media| media.asset().id()).collect();
        for media in &imported {
            let media_id = media.asset().id();
            let pyramid = if let Some(peaks) = media.peaks() {
                peaks.clone()
            } else {
                float_media::PeakPyramid::build_with_base(media.buffer(), 65536)
            };
            self.media.insert(media_id, media.buffer().clone());
            self.peaks.insert(media_id, pyramid);
        }
        match self.apply_batch(batch, context) {
            Ok(result) => Ok(result),
            Err(error) => {
                for media_id in media_ids {
                    self.media.remove(&media_id);
                    self.peaks.remove(&media_id);
                }
                Err(error)
            }
        }
    }

    /// Installs a peak pyramid only if it still describes the live media for `media_id`.
    ///
    /// Peak generation runs in the background and finishes long after the import that started
    /// it. By then the user may have undone the import, closed the project, or replaced the
    /// asset. Installing unconditionally publishes waveform data for media the project no
    /// longer has and fires a revision notification for a change that did not happen, so every
    /// precondition is rechecked here against current state:
    ///
    /// - the asset is still registered in the committed project,
    /// - a playback buffer is still loaded for it,
    /// - the pyramid's frame count and channel layout match that buffer.
    ///
    /// Returns `true` when the peaks were installed and `false` when the work was stale.
    pub fn install_peaks(&mut self, media_id: MediaId, peaks: float_media::PeakPyramid) -> bool {
        if self.bus.project().media_asset(media_id).is_none() {
            return false;
        }
        let Some(buffer) = self.media.get(&media_id) else {
            return false;
        };
        if !peaks.matches_buffer(buffer) {
            return false;
        }
        self.peaks.insert(media_id, peaks);
        self.notify_revision();
        true
    }

    /// Matches sandboxed plug-in transport blocks to the audio device buffer.
    ///
    /// A sandbox returns each call's audio on the next call, so a render longer
    /// than the graph's block reaches a child that has not had a callback period
    /// to process its first part. Call this whenever the device buffer size is
    /// known or changes. Live sandbox instances are adopted, so native editor
    /// state is kept; only the graph's latency FIFOs are rebuilt. Returns whether
    /// a new graph was published.
    pub fn set_plugin_block_frames(&mut self, frames: usize) -> Result<bool, EngineServiceError> {
        let compiler = self.compiler.clone().with_max_block_frames(frames);
        if compiler.max_block_frames() == self.compiler.max_block_frames() {
            return Ok(false);
        }
        let graph = compiler.compile_reusing(
            self.bus.project(),
            &self.media,
            self.next_generation,
            &self.runtime.builtin_processor_pool(self.bus.project()),
        )?;
        self.compiler = compiler;
        self.runtime.publish(graph);
        self.next_generation = self.next_generation.saturating_add(1);
        Ok(true)
    }

    /// Applies one snapshot undo only after the candidate graph compiles.
    pub fn undo(
        &mut self,
        policy: &CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, EngineServiceError> {
        let mut candidate = self.bus.clone();
        let result = candidate.undo(policy, confirmed)?;
        let graph = self.compiler.compile_reusing(
            candidate.project(),
            &self.media,
            self.next_generation,
            &self.runtime.builtin_processor_pool(self.bus.project()),
        )?;
        self.bus = candidate;
        self.runtime.publish(graph);
        self.next_generation = self.next_generation.saturating_add(1);
        self.notify_revision();
        Ok(result)
    }

    /// Applies one snapshot redo only after the candidate graph compiles.
    pub fn redo(
        &mut self,
        policy: &CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, EngineServiceError> {
        let mut candidate = self.bus.clone();
        let result = candidate.redo(policy, confirmed)?;
        let graph = self.compiler.compile_reusing(
            candidate.project(),
            &self.media,
            self.next_generation,
            &self.runtime.builtin_processor_pool(self.bus.project()),
        )?;
        self.bus = candidate;
        self.runtime.publish(graph);
        self.next_generation = self.next_generation.saturating_add(1);
        self.notify_revision();
        Ok(result)
    }

    /// Adds or replaces one already loaded project-rate proxy before recompilation.
    pub fn register_playback_media(&mut self, media_id: MediaId, buffer: float_media::MediaBuffer) {
        self.peaks
            .insert(media_id, float_media::PeakPyramid::build(&buffer));
        self.media.insert(media_id, buffer);
    }

    /// Registers media together with an externally loaded peak pyramid (cache hit).
    pub fn register_playback_media_with_peaks(
        &mut self,
        media_id: MediaId,
        buffer: float_media::MediaBuffer,
        pyramid: float_media::PeakPyramid,
    ) {
        let pyramid = if pyramid.matches_buffer(&buffer) {
            pyramid
        } else {
            float_media::PeakPyramid::build(&buffer)
        };
        self.peaks.insert(media_id, pyramid);
        self.media.insert(media_id, buffer);
    }

    /// Replaces one in-memory pyramid only when it matches the registered buffer.
    pub fn install_peak_pyramid(&mut self, media_id: MediaId, pyramid: float_media::PeakPyramid) {
        if let Some(buffer) = self.media.get(&media_id) {
            self.peaks.insert(
                media_id,
                if pyramid.matches_buffer(buffer) {
                    pyramid
                } else {
                    float_media::PeakPyramid::build(buffer)
                },
            );
        }
    }

    /// Returns the in-memory peak pyramid for one media, when present.
    pub fn peak_pyramid(&self, media_id: MediaId) -> Option<&float_media::PeakPyramid> {
        self.peaks.get(&media_id)
    }

    /// Runs deferred graph reclamation from the Service thread.
    pub fn collect_retired(&mut self) {
        self.runtime.collect_retired();
    }

    /// Returns current graph publication/reclamation counters.
    pub fn runtime_metrics(&self) -> RuntimeMetrics {
        let mut metrics = self.runtime.metrics();
        let processing_timing = self.runtime.callback_timing();
        let backend_timing_present = self.callback_timing.sample_count > 0;
        let timing = if backend_timing_present {
            self.callback_timing
        } else {
            processing_timing
        };
        metrics.xrun_count = self
            .media
            .values()
            .map(float_media::MediaBuffer::underruns)
            .sum::<u64>()
            .saturating_add(self.runtime.worker_xrun_count())
            .saturating_add(timing.xrun_count)
            .saturating_add(if backend_timing_present {
                processing_timing.xrun_count
            } else {
                0
            });
        metrics.callback_median_ns = timing.median_ns;
        metrics.callback_p99_ns = timing.p99_ns;
        metrics.callback_worst_ns = timing.max_ns;
        metrics.callback_timing_kind = timing.kind;
        metrics
    }

    /// Merges one backend-native callback timing snapshot into Service metrics.
    pub fn record_callback_timing(&mut self, timing: crate::CallbackTimingSummary) {
        self.callback_timing = timing;
    }

    /// Saves the current CommandBus snapshot and revision through float-persist.
    pub fn save_project(
        &mut self,
        project_dir: impl AsRef<Path>,
        app_version: &str,
    ) -> Result<float_persist::SaveResult, EngineServiceError> {
        // Capturing opaque native state may take seconds and must never pause
        // a live transport. The already persisted state_ref remains valid;
        // an explicit save after stopping captures the newest plug-in UI state.
        if !self.runtime.transport().is_playing() {
            self.persist_live_plugin_states(project_dir.as_ref())?;
        }
        // An explicit save is the point where the caller already expects durability,
        // so settle the background history log against the same project state.
        self.flush_history_log();
        Ok(float_persist::save_project(
            project_dir,
            self.bus.project(),
            self.bus.revision(),
            app_version,
        )?)
    }

    /// v3 §8 Phase 1: writes one rotating autosave generation (never the commit point).
    pub fn autosave_project(
        &mut self,
        project_dir: impl AsRef<Path>,
        app_version: &str,
        sequence: u64,
        max_generations: usize,
    ) -> Result<PathBuf, EngineServiceError> {
        // Capturing native plug-in state is a blocking control-plane operation.
        // During playback, save the latest committed project and retain each
        // plug-in's last persisted state reference instead of stopping transport.
        if !self.runtime.transport().is_playing() {
            self.persist_live_plugin_states(project_dir.as_ref())?;
        }
        Ok(float_persist::write_autosave(
            project_dir,
            self.bus.project(),
            self.bus.revision(),
            app_version,
            sequence,
            max_generations,
        )?)
    }

    fn persist_live_plugin_states(&mut self, project_dir: &Path) -> Result<(), EngineServiceError> {
        let was_playing = self.runtime.transport().is_playing();
        self.runtime.transport().stop();
        let result = (|| {
            let captured = self.runtime.capture_external_plugin_states()?;
            let mut commands = Vec::new();
            for (instance, bytes) in captured {
                let state_ref = float_persist::store_plugin_state(project_dir, &bytes)?;
                let current_hash = self
                    .bus
                    .project()
                    .tracks()
                    .iter()
                    .flat_map(|track| track.chain())
                    .find(|effect| effect.id() == instance)
                    .and_then(|effect| effect.state_ref())
                    .map(|state_ref| state_ref.hash.as_str());
                if current_hash == Some(state_ref.hash.as_str()) {
                    continue;
                }
                commands.push(Command::LoadPluginPreset(LoadPluginPreset {
                    instance,
                    preset_ref: state_ref.hash,
                }));
            }
            if commands.is_empty() {
                return Ok(());
            }
            let timestamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                .min(i64::MAX as u128) as i64;
            let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, commands.len());
            let context = ApplyContext::execute(Actor::User, Timestamp::new(timestamp), policy)
                .with_source(ActionSource::Ui)
                .with_action_id(ActionId::new("persistence.capture_plugin_state"));
            self.apply_captured_live_plugin_states(
                Batch::new("Capture live plug-in state", commands),
                context,
            )?;
            Ok(())
        })();
        if was_playing {
            self.runtime.transport().play();
        }
        result
    }

    /// Returns decimated min/max peak pairs as raw f32 bytes for the given media and range.
    ///
    /// Phase 1: coarse zoom levels are served from the precomputed peak pyramid;
    /// zoomed-in queries below the pyramid base bin fall back to raw decimation.
    pub fn query_peaks(
        &self,
        media_id: MediaId,
        channel: u16,
        start_frame: u64,
        end_frame: u64,
        bins: u32,
    ) -> Option<Vec<u8>> {
        self.query_peaks_with_coverage(media_id, channel, start_frame, end_frame, bins)
            .map(|result| result.data)
    }

    /// Returns peaks together with the exact media interval represented by the bins.
    pub fn query_peaks_with_coverage(
        &self,
        media_id: MediaId,
        channel: u16,
        start_frame: u64,
        end_frame: u64,
        bins: u32,
    ) -> Option<PeakQueryResult> {
        let buffer = self.media.get(&media_id)?;
        let covered_start = start_frame.min(buffer.frames() as u64);
        let covered_end = end_frame.min(buffer.frames() as u64).max(covered_start);
        let clamped = covered_start != start_frame || covered_end != end_frame;
        if let Some(pyramid) = self.peaks.get(&media_id)
            && pyramid.can_serve(covered_start, covered_end, bins)
            && let Some(pairs) = pyramid.query(channel, covered_start, covered_end, bins)
        {
            let mut result = Vec::with_capacity(pairs.len() * 4);
            for value in pairs {
                result.extend_from_slice(&value.to_le_bytes());
            }
            return Some(PeakQueryResult {
                data: result,
                start_frame: covered_start,
                end_frame: covered_end,
                clamped,
            });
        }
        let channels = usize::from(buffer.channels());
        let ch = usize::from(channel);
        if ch >= channels {
            return None;
        }
        let start = covered_start as usize;
        let end = covered_end as usize;
        let bins = bins as usize;
        if bins == 0 {
            return Some(PeakQueryResult {
                data: Vec::new(),
                start_frame: covered_start,
                end_frame: covered_end,
                clamped,
            });
        }
        if start >= end {
            let zeros = vec![0u8; bins * 8];
            return Some(PeakQueryResult {
                data: zeros,
                start_frame: covered_start,
                end_frame: covered_end,
                clamped,
            });
        }
        let frame_count = end - start;
        let samples = buffer.samples();
        let mut result = Vec::with_capacity(bins * 8);
        for bin in 0..bins {
            let bin_start = start + bin * frame_count / bins;
            let bin_end = (start + (bin + 1) * frame_count / bins)
                .max(bin_start + 1)
                .min(end);
            let mut min_val = f32::INFINITY;
            let mut max_val = f32::NEG_INFINITY;
            for frame in bin_start..bin_end {
                let s = samples[frame * channels + ch];
                if s < min_val {
                    min_val = s;
                }
                if s > max_val {
                    max_val = s;
                }
            }
            if min_val == f32::INFINITY {
                min_val = 0.0;
                max_val = 0.0;
            }
            result.extend_from_slice(&min_val.to_le_bytes());
            result.extend_from_slice(&max_val.to_le_bytes());
        }
        Some(PeakQueryResult {
            data: result,
            start_frame: covered_start,
            end_frame: covered_end,
            clamped,
        })
    }

    /// Performs ordered final graph retirement after the detached RT processor is dropped.
    pub fn shutdown(self) -> Result<RuntimeMetrics, EngineServiceError> {
        self.flush_history_log();
        let processing_timing = self.runtime.callback_timing();
        let backend_timing_present = self.callback_timing.sample_count > 0;
        let timing = if backend_timing_present {
            self.callback_timing
        } else {
            processing_timing
        };
        let xrun_count = self
            .media
            .values()
            .map(float_media::MediaBuffer::underruns)
            .sum::<u64>()
            .saturating_add(self.runtime.worker_xrun_count())
            .saturating_add(timing.xrun_count)
            .saturating_add(if backend_timing_present {
                processing_timing.xrun_count
            } else {
                0
            });
        let mut metrics = self.runtime.shutdown()?;
        metrics.xrun_count = xrun_count;
        metrics.callback_median_ns = timing.median_ns;
        metrics.callback_p99_ns = timing.p99_ns;
        metrics.callback_worst_ns = timing.max_ns;
        metrics.callback_timing_kind = timing.kind;
        Ok(metrics)
    }
}

/// Renders one stable command kind in its serialized snake_case form without serde.
fn kind_to_snake_case(kind: float_core::CommandKind) -> String {
    let debug = format!("{kind:?}");
    let mut snake = String::with_capacity(debug.len() + 4);
    for (index, character) in debug.chars().enumerate() {
        if character.is_ascii_uppercase() {
            if index > 0 {
                snake.push('_');
            }
            snake.push(character.to_ascii_lowercase());
        } else {
            snake.push(character);
        }
    }
    snake
}

/// Convenience constructor for a user-originated execute context.
pub fn service_user_context(timestamp: i64, policy: CommandPolicy) -> ApplyContext {
    ApplyContext::execute(Actor::User, Timestamp::new(timestamp), policy)
}

#[cfg(test)]
mod offline_graph_cache_tests {
    use super::*;

    fn empty_project() -> Project {
        let sample_rate = 48_000;
        let meta = float_core::ProjectMeta::new(
            1,
            float_core::ProjectId::from_uuid(uuid::Uuid::from_u128(9_094)),
            sample_rate,
            float_core::TempoMap::constant(sample_rate, 120.0).unwrap(),
            float_core::TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        Project::new(
            meta,
            Vec::new(),
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap()
    }

    #[test]
    fn matching_offline_project_reuses_graph_and_compiler_change_rebuilds_it() {
        let project = empty_project();
        let media = PlaybackMedia::new();
        let compiler = GraphCompiler::new();
        let cache = Mutex::new(None);

        let first = with_offline_graph(&cache, &compiler, &project, &media, 3, |graph| {
            Ok(graph.generation())
        })
        .unwrap();
        let same = with_offline_graph(&cache, &compiler, &project, &media, 4, |graph| {
            Ok(graph.generation())
        })
        .unwrap();
        let changed = with_offline_graph(
            &cache,
            &compiler.clone().with_max_block_frames(256),
            &project,
            &media,
            5,
            |graph| Ok(graph.generation()),
        )
        .unwrap();

        assert_eq!(first, 3);
        assert_eq!(
            same, 4,
            "matching project reuses processors in a fresh graph"
        );
        assert_eq!(changed, 5);
    }
}

#[cfg(test)]
mod proposal_reuse_tests {
    use super::*;
    use float_core::{
        AddTrack, EffectInstance, MixerState, PluginId, ProjectId, ProjectMeta, TimeSignature,
        Track, TrackKind, TrackMixState,
    };

    fn context() -> ApplyContext {
        ApplyContext::propose(
            Actor::User,
            Timestamp::new(10),
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 16),
        )
    }

    #[test]
    fn proposal_reuses_exact_foreign_instance_without_committing_builtin_changes() {
        let foreign_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0x901));
        let builtin_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0x902));
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0x903));
        let track = Track::from_parts(
            track_id,
            TrackKind::Audio,
            "Plugin track",
            Vec::new(),
            vec![
                EffectInstance::new(
                    foreign_id,
                    PluginId {
                        backend: PluginBackendKind::Vst3,
                        id: "dev.floatdaw.sandbox-gain-test".into(),
                    },
                    "Foreign test processor",
                    0,
                ),
                EffectInstance::new(
                    builtin_id,
                    PluginId {
                        backend: PluginBackendKind::BuiltIn,
                        id: "float.reverb".into(),
                    },
                    "Built-in reverb",
                    1,
                ),
            ],
            Vec::new(),
            TrackMixState::default(),
        );
        let sample_rate = 48_000;
        let project = Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(uuid::Uuid::from_u128(0x904)),
                sample_rate,
                float_core::TempoMap::constant(sample_rate, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![track],
            MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let mut service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        let foreign_before = service
            .runtime
            .native_plugin_editor(foreign_id)
            .expect("foreign processor starts in the initial graph");
        let builtins_before = service.runtime.builtin_processor_pool(service.project());
        assert!(builtins_before.offers_builtin(builtin_id));

        let draft = service
            .propose_batch(
                Batch::new(
                    "validate unrelated structural edit",
                    vec![Command::AddTrack(AddTrack {
                        id: TrackId::from_uuid(uuid::Uuid::from_u128(0x905)),
                        kind: TrackKind::Audio,
                        name: "Draft track".into(),
                    })],
                ),
                context(),
            )
            .unwrap();

        let foreign_after = service
            .runtime
            .native_plugin_editor(foreign_id)
            .expect("live foreign processor remains published");
        assert!(foreign_before.same_processor(&foreign_after));
        assert!(
            service
                .runtime
                .builtin_processor_pool(service.project())
                .offers_builtin(builtin_id)
        );
        assert_eq!(service.project().tracks().len(), 1);
        assert_eq!(draft.project().tracks().len(), 2);
    }

    #[test]
    fn narrow_plugin_instance_query_pairs_existence_with_current_revision() {
        let project = Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(uuid::Uuid::from_u128(0x906)),
                48_000,
                float_core::TempoMap::constant(48_000, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            Vec::new(),
            MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0x907));
        let service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        let (thread, rt) = EngineServiceThread::spawn(service).unwrap();
        let result = thread.query_plugin_instance_revision(instance).unwrap();
        assert_eq!(result.revision, ProjectRevision::default());
        assert!(!result.exists);
        drop(rt);
        thread.shutdown().unwrap();
    }
}

/// Failures in the dedicated v3 §2 Audio Service thread façade.
#[derive(Debug, Error)]
pub enum EngineServiceThreadError {
    /// The service's single RT processor had already been detached.
    #[error("EngineService RT processor was already detached")]
    RtAlreadyDetached,
    /// The Service request or response channel disconnected.
    #[error("Audio Service thread disconnected")]
    Disconnected,
    /// The Service thread panicked during shutdown.
    #[error("Audio Service thread panicked")]
    Panicked,
    /// The underlying Service operation failed.
    #[error(transparent)]
    Service(#[from] EngineServiceError),
}

enum ServiceRequest {
    Snapshot {
        response: mpsc::SyncSender<EngineSnapshot>,
    },
    QueryPluginBusLayouts {
        response: mpsc::SyncSender<PluginBusLayoutSnapshot>,
    },
    QueryPluginHealth {
        response: mpsc::SyncSender<Vec<PluginHealthSnapshot>>,
    },
    QueryPluginInstanceRevision {
        instance: InstanceId,
        response: mpsc::SyncSender<PluginInstanceRevision>,
    },
    SetPluginBlockFrames {
        frames: usize,
        response: mpsc::SyncSender<Result<bool, EngineServiceError>>,
    },
    QueryMasterMeter {
        response: mpsc::SyncSender<crate::MasterMeterSnapshot>,
    },
    QueryMasterSpectrum {
        response: mpsc::SyncSender<crate::MasterSpectrumSnapshot>,
    },
    QueryGainReductionMeters {
        response: mpsc::SyncSender<Vec<crate::GainReductionSnapshot>>,
    },
    Propose {
        batch: Batch,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<Draft, EngineServiceError>>,
    },
    Apply {
        batch: Batch,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<CommitResult, EngineServiceError>>,
    },
    PreviewTrackParam {
        track: TrackId,
        value: TrackParam,
        response: mpsc::SyncSender<bool>,
    },
    PreviewEffectParameter {
        instance: InstanceId,
        parameter: String,
        value: f64,
        response: mpsc::SyncSender<bool>,
    },
    TriggerInstrumentNote {
        instance: InstanceId,
        note: u8,
        velocity: u8,
        response: mpsc::SyncSender<bool>,
    },
    QueryInstanceMeters {
        instance: InstanceId,
        response: mpsc::SyncSender<Option<crate::InstanceMeterSnapshot>>,
    },
    ApplyAtRevision {
        batch: Batch,
        expected_revision: ProjectRevision,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<CommitResult, EngineServiceError>>,
    },
    Import {
        importer: MediaImportService,
        source: PathBuf,
        media_id: MediaId,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<ImportedMedia, EngineServiceError>>,
    },
    ApplyImported {
        // Boxed: an ImportedMedia is far larger than any other request payload,
        // and every message in the channel would otherwise be sized for it.
        imported: Box<ImportedMedia>,
        batch: Batch,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<CommitResult, EngineServiceError>>,
    },
    ApplyImportedMany {
        imported: Vec<ImportedMedia>,
        batch: Batch,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<CommitResult, EngineServiceError>>,
    },
    RegisterPeaks {
        media_id: MediaId,
        peaks: float_media::PeakPyramid,
        /// `true` when installed, `false` when rejected as stale.
        response: mpsc::SyncSender<bool>,
    },
    Undo {
        policy: CommandPolicy,
        confirmed: bool,
        response: mpsc::SyncSender<Result<HistoryMoveResult, EngineServiceError>>,
    },
    Redo {
        policy: CommandPolicy,
        confirmed: bool,
        response: mpsc::SyncSender<Result<HistoryMoveResult, EngineServiceError>>,
    },
    SendEvent {
        block_frames: u32,
        event: BlockEvent,
        response: mpsc::SyncSender<Result<(), EventQueueError>>,
    },
    Save {
        project_dir: PathBuf,
        app_version: String,
        response: mpsc::SyncSender<Result<float_persist::SaveResult, EngineServiceError>>,
    },
    Autosave {
        project_dir: PathBuf,
        app_version: String,
        sequence: u64,
        max_generations: usize,
        response: mpsc::SyncSender<Result<PathBuf, EngineServiceError>>,
    },
    QueryPeaks {
        media_id: MediaId,
        channel: u16,
        start_frame: u64,
        end_frame: u64,
        bins: u32,
        response: mpsc::SyncSender<Option<PeakQueryResult>>,
    },
    QueryTrackMeters {
        response: mpsc::SyncSender<Vec<(float_core::TrackId, f32, f32)>>,
    },
    SubscribeRevision {
        subscriber: mpsc::Sender<ProjectRevision>,
    },
    RenderCurrent {
        start_sample: u64,
        end_sample: u64,
        response: mpsc::SyncSender<Result<OfflineRender, EngineServiceError>>,
    },
    RenderProject {
        project: Project,
        start_sample: u64,
        end_sample: u64,
        response: mpsc::SyncSender<Result<OfflineRender, EngineServiceError>>,
    },
    RenderDraft {
        batch: Batch,
        context: ApplyContext,
        start_sample: u64,
        end_sample: u64,
        response: mpsc::SyncSender<Result<(Draft, OfflineRender), EngineServiceError>>,
    },
    RecordCallbackTiming {
        timing: crate::CallbackTimingSummary,
        response: mpsc::SyncSender<()>,
    },
    NativePluginEditor {
        instance: InstanceId,
        response: mpsc::SyncSender<Option<crate::NativePluginEditor>>,
    },
    ReinstantiatePlugins {
        instance: Option<InstanceId>,
        response: mpsc::SyncSender<Result<ProjectRevision, EngineServiceError>>,
    },
    UpdateSampleRate {
        sample_rate: u32,
        response: mpsc::SyncSender<Result<ProjectRevision, EngineServiceError>>,
    },
    Collect,
    RuntimeMetrics {
        response: mpsc::SyncSender<RuntimeMetrics>,
    },
    RecordPreference {
        intent_id: float_core::CreativeIntentId,
        action: float_core::PreferenceAction,
        timestamp_ms: i64,
        response: mpsc::SyncSender<Result<(), EngineServiceError>>,
    },
    Shutdown {
        response: mpsc::SyncSender<Result<RuntimeMetrics, EngineServiceError>>,
    },
    ExportAudio {
        config: ExportConfig,
        progress_callback: Box<dyn Fn(ExportProgress) + Send + 'static>,
        response: mpsc::SyncSender<Result<(), EngineServiceError>>,
    },
    CancelExport {
        response: mpsc::SyncSender<bool>,
    },
}

/// Dedicated v3 §2 Audio Service thread façade.
///
/// `spawn` detaches the single `RtProcessor` before moving `EngineService` to its
/// control thread. Call `shutdown` only after the backend stream owning that processor
/// has been dropped, preserving the v3.2 §2 retire sequence.
pub struct EngineServiceThread {
    requests: mpsc::Sender<ServiceRequest>,
    join: std::sync::Mutex<Option<JoinHandle<()>>>,
    shutdown_failed: AtomicBool,
    transport: TransportControl,
    output_tap: crate::OutputTap,
}

impl EngineServiceThread {
    /// Starts a dedicated Service thread and returns its detached RT processor.
    pub fn spawn(
        mut service: EngineService,
    ) -> Result<(Self, RtProcessor), EngineServiceThreadError> {
        let rt = service
            .take_rt_processor()
            .ok_or(EngineServiceThreadError::RtAlreadyDetached)?;
        let transport = service.transport();
        let output_tap = service.output_tap();
        let (requests, receiver) = mpsc::channel();
        let join = thread::Builder::new()
            .name("float-audio-service".to_owned())
            .spawn(move || service_thread_loop(service, receiver))
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok((
            Self {
                requests,
                join: std::sync::Mutex::new(Some(join)),
                shutdown_failed: AtomicBool::new(false),
                transport,
                output_tap,
            },
            rt,
        ))
    }

    /// Returns runtime-only transport control shared with RT.
    pub fn transport(&self) -> TransportControl {
        self.transport.clone()
    }

    /// Returns the master output tap handle shared with the RT processor.
    pub fn output_tap(&self) -> crate::OutputTap {
        self.output_tap.clone()
    }

    /// Returns a structurally shared project/history snapshot from the Service thread.
    pub fn snapshot(&self) -> Result<EngineSnapshot, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Snapshot { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Returns one atomic project/live-graph plug-in bus layout snapshot.
    pub fn query_plugin_bus_layouts(
        &self,
    ) -> Result<PluginBusLayoutSnapshot, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryPluginBusLayouts { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Returns only the live plug-in health projection without cloning project history or
    /// dynamic parameter metadata. This is suitable for low-frequency UI health polling.
    pub fn query_plugin_health(
        &self,
    ) -> Result<Vec<PluginHealthSnapshot>, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryPluginHealth { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Checks whether one plug-in remains committed and returns the matching revision.
    ///
    /// This narrow query avoids cloning all plug-in parameters and polling health when
    /// the UI only needs to validate an editor handle after asynchronous work.
    pub fn query_plugin_instance_revision(
        &self,
        instance: InstanceId,
    ) -> Result<PluginInstanceRevision, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryPluginInstanceRevision { instance, response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Matches sandboxed plug-in transport blocks to the audio device buffer.
    ///
    /// See [`EngineService::set_plugin_block_frames`].
    pub fn set_plugin_block_frames(
        &self,
        frames: usize,
    ) -> Result<Result<bool, EngineServiceError>, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::SetPluginBlockFrames { frames, response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Starts mixed-down or stemmed audio export on the Service thread.
    pub fn export_audio(
        &self,
        config: ExportConfig,
        progress_callback: Box<dyn Fn(ExportProgress) + Send + 'static>,
    ) -> Result<(), EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::ExportAudio {
                config,
                progress_callback,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        let inner = result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(inner?)
    }

    /// Cancels the active export at the next fixed render-block boundary.
    pub fn cancel_export(&self) -> Result<bool, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::CancelExport { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Phase 3.5: directly records a preference event to an intent's log on the Service thread.
    pub fn record_preference(
        &self,
        intent_id: float_core::CreativeIntentId,
        action: float_core::PreferenceAction,
        timestamp_ms: i64,
    ) -> Result<(), EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::RecordPreference {
                intent_id,
                action,
                timestamp_ms,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)?
            .map_err(EngineServiceThreadError::Service)
    }

    /// Produces a compiled, uncommitted draft on the Service thread.
    pub fn propose_batch(
        &self,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<Draft, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Propose {
                batch,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Commits a batch and waits for graph publication on the Service thread.
    pub fn apply_batch(
        &self,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Apply {
                batch,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Writes a live compiled-graph target without revision, history, draft, or publish work.
    pub fn preview_track_param(
        &self,
        track: TrackId,
        value: TrackParam,
    ) -> Result<bool, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::PreviewTrackParam {
                track,
                value,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Commits only if the Service revision still matches the proposal base revision.
    pub fn apply_batch_at_revision(
        &self,
        batch: Batch,
        expected_revision: ProjectRevision,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::ApplyAtRevision {
                batch,
                expected_revision,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Imports and registers one WAV on the Service thread.
    pub fn import_wav(
        &self,
        importer: MediaImportService,
        source: impl Into<PathBuf>,
        media_id: MediaId,
        context: ApplyContext,
    ) -> Result<ImportedMedia, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Import {
                importer,
                source: source.into(),
                media_id,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Registers imported media and commits one prevalidated project batch.
    pub fn apply_imported_media(
        &self,
        imported: ImportedMedia,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::ApplyImported {
                imported: Box::new(imported),
                batch,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Registers several imported media and commits one prevalidated batch.
    pub fn apply_imported_media_many(
        &self,
        imported: Vec<ImportedMedia>,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::ApplyImportedMany {
                imported,
                batch,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Registers a peak pyramid for a media asset, if it is still current.
    ///
    /// Returns `Ok(true)` when the peaks were installed and `Ok(false)` when they were rejected
    /// as stale — see [`EngineService::install_peaks`]. Callers must treat `Ok(false)` as a
    /// normal outcome for background work, not an error.
    pub fn register_peaks(
        &self,
        media_id: MediaId,
        peaks: float_media::PeakPyramid,
    ) -> Result<bool, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::RegisterPeaks {
                media_id,
                peaks,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Applies one snapshot undo on the Service thread.
    pub fn undo(
        &self,
        policy: CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Undo {
                policy,
                confirmed,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Applies one snapshot redo on the Service thread.
    pub fn redo(
        &self,
        policy: CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Redo {
                policy,
                confirmed,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Enqueues one validated sample-offset event from the Service thread.
    pub fn send_event(
        &self,
        block_frames: u32,
        event: BlockEvent,
    ) -> Result<(), EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::SendEvent {
                block_frames,
                event,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)?
            .map_err(EngineServiceError::from)?;
        Ok(())
    }

    /// Saves the current committed snapshot from the Service thread.
    pub fn save_project(
        &self,
        project_dir: impl Into<PathBuf>,
        app_version: impl Into<String>,
    ) -> Result<float_persist::SaveResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Save {
                project_dir: project_dir.into(),
                app_version: app_version.into(),
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Writes one rotating autosave generation from the Service thread.
    pub fn autosave_project(
        &self,
        project_dir: impl AsRef<Path>,
        app_version: impl Into<String>,
        sequence: u64,
        max_generations: usize,
    ) -> Result<PathBuf, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Autosave {
                project_dir: project_dir.as_ref().to_path_buf(),
                app_version: app_version.into(),
                sequence,
                max_generations,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)?
            .map_err(EngineServiceThreadError::from)
    }

    /// Returns decimated min/max peak bytes for the given media range.
    pub fn query_peaks(
        &self,
        media_id: MediaId,
        channel: u16,
        start_frame: u64,
        end_frame: u64,
        bins: u32,
    ) -> Result<Option<Vec<u8>>, EngineServiceThreadError> {
        Ok(self
            .query_peaks_with_coverage(media_id, channel, start_frame, end_frame, bins)?
            .map(|result| result.data))
    }

    /// Returns peak bytes plus the exact covered source range.
    pub fn query_peaks_with_coverage(
        &self,
        media_id: MediaId,
        channel: u16,
        start_frame: u64,
        end_frame: u64,
        bins: u32,
    ) -> Result<Option<PeakQueryResult>, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryPeaks {
                media_id,
                channel,
                start_frame,
                end_frame,
                bins,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Returns and resets accumulated post-fader track peaks.
    pub fn query_track_meters(
        &self,
    ) -> Result<Vec<(float_core::TrackId, f32, f32)>, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryTrackMeters { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Returns LUFS and true peak computed from the current master output.
    pub fn query_master_meter(
        &self,
    ) -> Result<crate::MasterMeterSnapshot, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryMasterMeter { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Returns the fixed-bin FFT spectrum of the latest master samples.
    pub fn query_master_spectrum(
        &self,
    ) -> Result<crate::MasterSpectrumSnapshot, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryMasterSpectrum { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Reads one built-in instance's editor meters without draining mixer readers.
    pub fn query_instance_meters(
        &self,
        instance: InstanceId,
    ) -> Result<Option<crate::InstanceMeterSnapshot>, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryInstanceMeters { instance, response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Auditions a built-in effect parameter without revision, history, draft, or publish work.
    pub fn preview_effect_parameter(
        &self,
        instance: InstanceId,
        parameter: String,
        value: f64,
    ) -> Result<bool, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::PreviewEffectParameter {
                instance,
                parameter,
                value,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Plays one note on a built-in instrument for audition.
    pub fn trigger_instrument_note(
        &self,
        instance: InstanceId,
        note: u8,
        velocity: u8,
    ) -> Result<bool, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::TriggerInstrumentNote {
                instance,
                note,
                velocity,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Drains peak gain reduction for built-in compressor, limiter, and gate instances.
    pub fn query_gain_reduction_meters(
        &self,
    ) -> Result<Vec<crate::GainReductionSnapshot>, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryGainReductionMeters { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Subscribes to committed revision changes without polling snapshots.
    pub fn subscribe_revision(
        &self,
    ) -> Result<mpsc::Receiver<ProjectRevision>, EngineServiceThreadError> {
        let (subscriber, receiver) = mpsc::channel();
        self.requests
            .send(ServiceRequest::SubscribeRevision { subscriber })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(receiver)
    }

    /// Renders the current state through the shared graph execution path.
    pub fn render_current(
        &self,
        start_sample: u64,
        end_sample: u64,
    ) -> Result<OfflineRender, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::RenderCurrent {
                start_sample,
                end_sample,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Renders a caller-built project snapshot through the resident media registry.
    pub fn render_project(
        &self,
        project: Project,
        start_sample: u64,
        end_sample: u64,
    ) -> Result<OfflineRender, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::RenderProject {
                project,
                start_sample,
                end_sample,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Dry-runs and renders a draft without changing the committed project or RT graph.
    pub fn render_draft(
        &self,
        batch: Batch,
        context: ApplyContext,
        start_sample: u64,
        end_sample: u64,
    ) -> Result<(Draft, OfflineRender), EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::RenderDraft {
                batch,
                context,
                start_sample,
                end_sample,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Forwards one backend-native timing summary to resident Service metrics.
    pub fn record_callback_timing(
        &self,
        timing: crate::CallbackTimingSummary,
    ) -> Result<(), EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::RecordCallbackTiming { timing, response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Gets a native view control handle without creating another processor.
    pub fn native_plugin_editor(
        &self,
        instance: InstanceId,
    ) -> Result<Option<crate::NativePluginEditor>, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::NativePluginEditor { instance, response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Recompiles and republishes the current project without a project edit.
    pub fn reinstantiate_plugins(&self) -> Result<ProjectRevision, EngineServiceThreadError> {
        self.reinstantiate_plugin(None)
    }

    /// Recreates one selected plug-in, or retries only unhealthy ones when omitted.
    pub fn reinstantiate_plugin(
        &self,
        instance: Option<InstanceId>,
    ) -> Result<ProjectRevision, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::ReinstantiatePlugins { instance, response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Resamples the project and updates the compiler/runtime to a new sample rate on the Service thread.
    pub fn update_sample_rate(
        &self,
        sample_rate: u32,
    ) -> Result<ProjectRevision, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::UpdateSampleRate {
                sample_rate,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Asks the Service thread to run deferred collection without blocking for a response.
    pub fn collect_retired(&self) -> Result<(), EngineServiceThreadError> {
        self.requests
            .send(ServiceRequest::Collect)
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Returns the live graph-swap, block, xrun, and callback-timing counters.
    pub fn runtime_metrics(&self) -> Result<RuntimeMetrics, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::RuntimeMetrics { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Stops the Service thread after the backend stream/RT processor has been dropped.
    pub fn shutdown(self) -> Result<RuntimeMetrics, EngineServiceThreadError> {
        self.shutdown_shared()
    }

    /// Stops the Service thread while other runtime handles still share this owner.
    /// The caller must first stop and drop the audio backend that owns the RT processor.
    pub fn shutdown_shared(&self) -> Result<RuntimeMetrics, EngineServiceThreadError> {
        let mut join_slot = self
            .join
            .lock()
            .map_err(|_| EngineServiceThreadError::Panicked)?;
        let Some(join) = join_slot.take() else {
            return if self.shutdown_failed.load(Ordering::Acquire) {
                Err(EngineServiceThreadError::Disconnected)
            } else {
                Ok(RuntimeMetrics::default())
            };
        };
        let shutdown_result = (|| {
            let (response, result) = mpsc::sync_channel(1);
            let sent = self
                .requests
                .send(ServiceRequest::Shutdown { response })
                .is_ok();
            let metrics = if sent { result.recv().ok() } else { None };
            if join.join().is_err() {
                return Err(EngineServiceThreadError::Panicked);
            }
            Ok(metrics.ok_or(EngineServiceThreadError::Disconnected)??)
        })();
        if shutdown_result.is_err() {
            self.shutdown_failed.store(true, Ordering::Release);
        }
        shutdown_result
    }
}

impl Drop for EngineServiceThread {
    fn drop(&mut self) {
        let Some(join) = self.join.get_mut().ok().and_then(Option::take) else {
            return;
        };
        let (response, result) = mpsc::sync_channel(1);
        if self
            .requests
            .send(ServiceRequest::Shutdown { response })
            .is_ok()
        {
            let _ = result.recv();
        }
        let _ = join.join();
    }
}

fn service_thread_loop(mut service: EngineService, requests: mpsc::Receiver<ServiceRequest>) {
    loop {
        let request = match requests.recv_timeout(Duration::from_millis(100)) {
            Ok(request) => request,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                service.collect_retired();
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        match request {
            ServiceRequest::Snapshot { response } => {
                let _ = response.send(service.snapshot());
            }
            ServiceRequest::QueryPluginBusLayouts { response } => {
                let _ = response.send(service.plugin_bus_layout_snapshot());
            }
            ServiceRequest::QueryPluginHealth { response } => {
                let _ = response.send(service.runtime.plugin_health());
            }
            ServiceRequest::QueryPluginInstanceRevision { instance, response } => {
                let _ = response.send(service.plugin_instance_revision(instance));
            }
            ServiceRequest::SetPluginBlockFrames { frames, response } => {
                let _ = response.send(service.set_plugin_block_frames(frames));
            }
            ServiceRequest::Propose {
                batch,
                context,
                response,
            } => {
                let _ = response.send(service.propose_batch(batch, context));
            }
            ServiceRequest::Apply {
                batch,
                context,
                response,
            } => {
                let _ = response.send(service.apply_batch(batch, context));
            }
            ServiceRequest::PreviewTrackParam {
                track,
                value,
                response,
            } => {
                let _ = response.send(service.preview_track_param(track, &value));
            }
            ServiceRequest::PreviewEffectParameter {
                instance,
                parameter,
                value,
                response,
            } => {
                let _ =
                    response.send(service.preview_effect_parameter(instance, &parameter, value));
            }
            ServiceRequest::TriggerInstrumentNote {
                instance,
                note,
                velocity,
                response,
            } => {
                let _ = response.send(service.trigger_instrument_note(instance, note, velocity));
            }
            ServiceRequest::QueryInstanceMeters { instance, response } => {
                let _ = response.send(service.instance_meters(instance));
            }
            ServiceRequest::ApplyAtRevision {
                batch,
                expected_revision,
                context,
                response,
            } => {
                let _ = response.send(service.apply_batch_at_revision(
                    batch,
                    expected_revision,
                    context,
                ));
            }
            ServiceRequest::Import {
                importer,
                source,
                media_id,
                context,
                response,
            } => {
                let _ = response.send(service.import_wav(&importer, source, media_id, context));
            }
            ServiceRequest::ApplyImported {
                imported,
                batch,
                context,
                response,
            } => {
                let _ = response.send(service.apply_imported_media(*imported, batch, context));
            }
            ServiceRequest::ApplyImportedMany {
                imported,
                batch,
                context,
                response,
            } => {
                let _ = response.send(service.apply_imported_media_many(imported, batch, context));
            }
            ServiceRequest::RegisterPeaks {
                media_id,
                peaks,
                response,
            } => {
                let installed = service.install_peaks(media_id, peaks);
                let _ = response.send(installed);
            }
            ServiceRequest::Undo {
                policy,
                confirmed,
                response,
            } => {
                let _ = response.send(service.undo(&policy, confirmed));
            }
            ServiceRequest::Redo {
                policy,
                confirmed,
                response,
            } => {
                let _ = response.send(service.redo(&policy, confirmed));
            }
            ServiceRequest::SendEvent {
                block_frames,
                event,
                response,
            } => {
                let _ = response.send(service.event_sender().send(block_frames, event));
            }
            ServiceRequest::Save {
                project_dir,
                app_version,
                response,
            } => {
                let _ = response.send(service.save_project(project_dir, &app_version));
            }
            ServiceRequest::Autosave {
                project_dir,
                app_version,
                sequence,
                max_generations,
                response,
            } => {
                let _ = response.send(service.autosave_project(
                    project_dir,
                    &app_version,
                    sequence,
                    max_generations,
                ));
            }
            ServiceRequest::QueryPeaks {
                media_id,
                channel,
                start_frame,
                end_frame,
                bins,
                response,
            } => {
                let _ = response.send(service.query_peaks_with_coverage(
                    media_id,
                    channel,
                    start_frame,
                    end_frame,
                    bins,
                ));
            }
            ServiceRequest::QueryTrackMeters { response } => {
                let _ = response.send(service.runtime.take_track_meters());
            }
            ServiceRequest::QueryMasterMeter { response } => {
                let _ = response.send(service.master_meter());
            }
            ServiceRequest::QueryMasterSpectrum { response } => {
                let _ = response.send(service.master_spectrum());
            }
            ServiceRequest::QueryGainReductionMeters { response } => {
                let _ = response.send(service.take_gain_reduction_meters());
            }
            ServiceRequest::SubscribeRevision { subscriber } => {
                service.revision_subscribers.push(subscriber);
            }
            ServiceRequest::RenderCurrent {
                start_sample,
                end_sample,
                response,
            } => {
                let _ = response.send(service.render_current(start_sample, end_sample));
            }
            ServiceRequest::RenderProject {
                project,
                start_sample,
                end_sample,
                response,
            } => {
                let _ = response.send(service.render_project(&project, start_sample, end_sample));
            }
            ServiceRequest::RenderDraft {
                batch,
                context,
                start_sample,
                end_sample,
                response,
            } => {
                let _ =
                    response.send(service.render_draft(batch, context, start_sample, end_sample));
            }
            ServiceRequest::RecordCallbackTiming { timing, response } => {
                service.record_callback_timing(timing);
                let _ = response.send(());
            }
            ServiceRequest::NativePluginEditor { instance, response } => {
                let _ = response.send(service.runtime.native_plugin_editor(instance));
            }
            ServiceRequest::ReinstantiatePlugins { instance, response } => {
                let _ = response.send(service.reinstantiate_plugin(instance));
            }
            ServiceRequest::UpdateSampleRate {
                sample_rate,
                response,
            } => {
                let _ = response.send(service.update_sample_rate(sample_rate));
            }
            ServiceRequest::Collect => service.collect_retired(),
            ServiceRequest::RuntimeMetrics { response } => {
                let _ = response.send(service.runtime_metrics());
            }
            ServiceRequest::RecordPreference {
                intent_id,
                action,
                timestamp_ms,
                response,
            } => {
                service.record_preference(intent_id, action, timestamp_ms);
                let _ = response.send(Ok(()));
            }
            ServiceRequest::Shutdown { response } => {
                let _ = response.send(service.shutdown());
                return;
            }
            ServiceRequest::ExportAudio {
                config,
                progress_callback,
                response,
            } => {
                let _ = response.send(service.export_audio(config, progress_callback));
            }
            ServiceRequest::CancelExport { response } => {
                let _ = response.send(service.cancel_export());
            }
        }
        // A graph published by the request may still be held by an in-flight RT
        // callback. Collect again after the request and on the next timer tick so
        // retired sandbox children are closed as soon as the callback releases it.
        service.collect_retired();
    }
    let _ = service.shutdown();
}
